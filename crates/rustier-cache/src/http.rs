use rustier_core::diagnostic_location;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::write::GzDecoder;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LAST_MODIFIED, LOCATION, RANGE};
use reqwest::header::{RETRY_AFTER, USER_AGENT, WWW_AUTHENTICATE};
use reqwest::{Client, Method, Response, StatusCode};
use rustier_core::Authentication;
use url::Url;

use crate::clock::Clock;
use crate::credentials::DirectCredentials;
use crate::error::ArtifactError;
use crate::locks::{with_structure_lock, with_structure_lock_async};
use crate::logger::CacheLogger;
use crate::paths::{
    auxiliary_file, clear_auxiliary_files, delete_if_symlink, file_url_to_path, length_file,
    render_directory_html, sorted_directory_entries, temporary_file, ttl_file, write_no_follow,
};
use crate::throttle::{HoldOff, HostThrottle};

const CHECKSUM_HEADERS: [(&str, &str); 3] = [
    ("MD5", "X-Checksum-MD5"),
    ("SHA-1", "X-Checksum-SHA1"),
    ("SHA-256", "X-Checksum-SHA256"),
];

pub(crate) const DETERMINISTIC_USER_AGENT: &str = "Coursier/2.1 (+https://github.com/coursier)";
const CI_USER_AGENT: &str = "Coursier/2.1 (+https://github.com/coursier; ci)";

/// Coursier's default `User-Agent` string (with `; ci` when the `CI` env var is set).
#[must_use]
pub fn default_user_agent() -> String {
    if std::env::var_os("CI").is_some() {
        CI_USER_AGENT.to_owned()
    } else {
        DETERMINISTIC_USER_AGENT.to_owned()
    }
}

/// Returns `true` for HTTP status codes Coursier considers transient / retryable.
#[must_use]
pub(crate) const fn is_retryable_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504 | 522 | 524)
}

/// Parses an HTTP `Last-Modified` / `Date` header, normalizing trailing `Z`, `UTC`, or `UT`
/// timezone markers (case-insensitive) to `GMT`. Returns epoch milliseconds if > 0.
#[must_use]
pub(crate) fn parse_http_date(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    let normalized = normalize_utc_suffix(trimmed);
    let parsed = httpdate::parse_http_date(&normalized).ok()?;
    let millis = parsed.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let millis_u64 = u64::try_from(millis).ok()?;
    (millis_u64 > 0).then_some(millis_u64)
}

fn normalize_utc_suffix(s: &str) -> String {
    if let Some((prefix, suffix)) = s.rsplit_once(|c: char| c.is_ascii_whitespace())
        && matches!(suffix.to_ascii_lowercase().as_str(), "z" | "utc" | "ut")
    {
        return format!("{prefix} GMT");
    }
    s.to_owned()
}

/// Parses a `Retry-After` header (non-negative integer seconds or HTTP-date relative to `now_millis`).
#[must_use]
pub(crate) fn parse_retry_after(value: &str, now_millis: u64) -> Option<Duration> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let date_ms = parse_http_date(trimmed)?;
    Some(Duration::from_millis(date_ms.saturating_sub(now_millis)))
}

/// Extracts the `realm` attribute from a `WWW-Authenticate` header value.
#[must_use]
pub(crate) fn parse_www_authenticate_realm(header: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("realm=") {
        let idx = search_from + rel;
        let boundary_ok = idx == 0
            || lower.as_bytes()[idx - 1].is_ascii_whitespace()
            || lower.as_bytes()[idx - 1] == b',';
        if boundary_ok {
            let after_eq = header[idx + "realm=".len()..].trim_start();
            if let Some(quoted) = after_eq.strip_prefix('"') {
                if let Some(end) = quoted.find('"') {
                    return Some(quoted[..end].to_owned());
                }
            } else {
                let end = after_eq.find([',', ' ']).unwrap_or(after_eq.len());
                if end > 0 {
                    return Some(after_eq[..end].to_owned());
                }
            }
        }
        search_from = idx + 6;
    }
    None
}

#[derive(Clone, Debug)]
pub(crate) struct HttpRequestConfig<'a> {
    pub(crate) client: &'a Client,
    pub(crate) url: &'a str,
    pub(crate) method: Method,
    pub(crate) initial_auth: Option<Authentication>,
    pub(crate) auto_credentials: &'a [DirectCredentials],
    pub(crate) auth_realm: Option<&'a str>,
    pub(crate) already_downloaded: u64,
    pub(crate) follow_http_to_https: bool,
    pub(crate) follow_https_to_http: bool,
    pub(crate) max_redirections: Option<usize>,
    pub(crate) user_agent: &'a str,
}

#[derive(Debug)]
pub(crate) struct PreparedResponse {
    pub(crate) final_url: String,
    pub(crate) response: Response,
    pub(crate) partial_download: bool,
}

fn redirect_allowed(
    current: &str,
    target: &str,
    follow_http_to_https: bool,
    follow_https_to_http: bool,
) -> bool {
    let is_http = current.starts_with("http://");
    let is_https = current.starts_with("https://");
    let to_http = target.starts_with("http://");
    let to_https = target.starts_with("https://");

    (is_http && to_http)
        || (is_https && to_https)
        || (follow_http_to_https && is_http && to_https)
        || (follow_https_to_http && is_https && to_http)
}

fn apply_auth_headers(headers: &mut HeaderMap, auth: &Authentication) {
    if auth.user.is_some() || auth.password.is_some() {
        let user = auth.user.as_deref().unwrap_or("");
        let pass = auth.password.as_deref().unwrap_or("");
        let token = BASE64.encode(format!("{user}:{pass}").as_bytes());
        if let Ok(val) = HeaderValue::from_str(&format!("Basic {token}")) {
            headers.insert(AUTHORIZATION, val);
        }
    }
    for (k, v) in &auth.http_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
}

fn is_expected_range(resp: &Response, already_downloaded: u64) -> bool {
    resp.headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| {
            s.trim()
                .starts_with(&format!("bytes {already_downloaded}-"))
        })
}

pub(crate) fn is_gzip_encoded(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("gzip"))
}

pub(crate) fn extract_last_modified(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_http_date)
}

pub(crate) fn extract_retry_after(headers: &HeaderMap, now_millis: u64) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| parse_retry_after(v, now_millis))
}

/// Sends an HTTP request with Coursier-compatible manual redirects, HTTPS/HTTP checks,
/// optional `Range` resume validation, and `401`/4xx realm challenge handling.
pub(crate) async fn send_with_redirects_and_auth(
    cfg: HttpRequestConfig<'_>,
) -> Result<PreparedResponse, ArtifactError> {
    let mut url = cfg.url.to_owned();
    let mut auth = cfg.initial_auth;
    let mut auth_realm = cfg.auth_realm.map(ToOwned::to_owned);
    let mut already_downloaded = cfg.already_downloaded;
    let mut redirection_count = 0usize;

    loop {
        let mut headers = HeaderMap::new();
        if let Ok(ua) = HeaderValue::from_str(cfg.user_agent) {
            headers.insert(USER_AGENT, ua);
        }
        headers.insert(ACCEPT, HeaderValue::from_static("*/*"));

        if let Some(a) = &auth
            && !a.optional
            && (!a.https_only || url.starts_with("https://"))
            && a.realm
                .as_deref()
                .is_none_or(|r| auth_realm.as_deref() == Some(r))
        {
            apply_auth_headers(&mut headers, a);
        }

        if cfg.method == Method::GET && already_downloaded > 0 {
            let range_val = format!("bytes={already_downloaded}-");
            if let Ok(hv) = HeaderValue::from_str(&range_val) {
                headers.insert(RANGE, hv);
            }
        }

        let resp = cfg
            .client
            .request(cfg.method.clone(), &url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| {
                ArtifactError::transient_download_error(format!(
                    "Caught {} while fetching {}",
                    e.without_url(),
                    diagnostic_location(&url)
                ))
            })?;

        let status = resp.status();

        if cfg.method == Method::GET
            && already_downloaded > 0
            && (status == StatusCode::RANGE_NOT_SATISFIABLE
                || (status == StatusCode::PARTIAL_CONTENT
                    && !is_expected_range(&resp, already_downloaded)))
        {
            already_downloaded = 0;
            continue;
        }

        let partial_download = cfg.method == Method::GET
            && already_downloaded > 0
            && status == StatusCode::PARTIAL_CONTENT;

        if matches!(status.as_u16(), 301 | 302 | 303 | 304 | 307 | 308)
            && let Some(loc_hdr) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
        {
            let target_url = Url::parse(&url)
                .and_then(|base| base.join(loc_hdr))
                .map_err(|e| {
                    ArtifactError::download_error(format!(
                        "Invalid redirect target from {}: {e}",
                        diagnostic_location(&url)
                    ))
                })?
                .to_string();

            if !redirect_allowed(
                &url,
                &target_url,
                cfg.follow_http_to_https,
                cfg.follow_https_to_http,
            ) {
                return Err(ArtifactError::HttpError {
                    url: diagnostic_location(&url),
                    response_code: status.as_u16(),
                    reason: format!(
                        "redirect to {} refused by policy",
                        diagnostic_location(&target_url)
                    ),
                });
            }

            if cfg
                .max_redirections
                .is_some_and(|max| redirection_count >= max)
            {
                return Err(ArtifactError::download_error(format!(
                    "Too many redirections for {} (more than {redirection_count} redirections)",
                    diagnostic_location(cfg.url)
                )));
            }

            auth = auth
                .filter(|a| {
                    a.pass_on_redirect
                        && (target_url.starts_with("https://")
                            || (target_url.starts_with("http://") && !a.https_only))
                })
                .or_else(|| {
                    cfg.auto_credentials
                        .iter()
                        .find(|c| c.auto_matches(&target_url, None))
                        .map(DirectCredentials::to_authentication)
                });
            auth_realm = None;
            url = target_url;
            redirection_count += 1;
            continue;
        }

        let code = status.as_u16();
        if (400..500).contains(&code) && !is_retryable_status(code) {
            let realm_opt = resp
                .headers()
                .get(WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_www_authenticate_realm);

            let next_auth = auth
                .as_ref()
                .filter(|a| !a.https_only || url.starts_with("https://"))
                .map(|a| {
                    let mut c = a.clone();
                    c.optional = false;
                    c
                })
                .or_else(|| {
                    cfg.auto_credentials
                        .iter()
                        .find(|c| c.auto_matches(&url, realm_opt.as_deref()))
                        .map(|c| {
                            let mut a = c.to_authentication();
                            a.optional = false;
                            a
                        })
                        .filter(|a| !a.https_only || url.starts_with("https://"))
                });

            let nothing_left_to_try = next_auth.is_none()
                || (next_auth == auth
                    && realm_opt
                        .as_deref()
                        .is_none_or(|r| auth_realm.as_deref() == Some(r)));

            if !nothing_left_to_try {
                if cfg
                    .max_redirections
                    .is_some_and(|max| redirection_count >= max)
                {
                    return Err(ArtifactError::download_error(format!(
                        "Too many redirections for {} (more than {redirection_count} redirections)",
                        diagnostic_location(cfg.url)
                    )));
                }
                auth = next_auth;
                auth_realm = realm_opt;
                redirection_count += 1;
                continue;
            }
        }

        return Ok(PreparedResponse {
            final_url: url,
            response: resp,
            partial_download,
        });
    }
}

pub(crate) fn write_checked_file(
    file: &Path,
    url: &str,
    now_millis: u64,
    update_links: bool,
) -> Result<(), ArtifactError> {
    let checked = ttl_file(file);
    write_no_follow(&checked, &[])?;
    set_mtime_millis(&checked, now_millis);

    if update_links && file.file_name().and_then(|n| n.to_str()) == Some(".directory") {
        let links_path = auxiliary_file(file, "links");
        if let Ok(listing) = fs::read_to_string(file) {
            let links = rustier_core::maven::list_web_page_elements(url, &listing).join("\n");
            let _ = write_no_follow(&links_path, links.as_bytes());
        } else {
            let _ = fs::remove_file(&links_path);
        }
    }
    Ok(())
}

pub(crate) async fn write_checked_file_async(
    file: PathBuf,
    url: String,
    now_millis: u64,
    update_links: bool,
) -> Result<(), ArtifactError> {
    tokio::task::spawn_blocking(move || write_checked_file(&file, &url, now_millis, update_links))
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!(
                "write_checked_file task panicked or was cancelled: {err}"
            ))
        })?
}

pub(crate) fn set_mtime_millis(path: &Path, millis: u64) {
    let time = UNIX_EPOCH + Duration::from_millis(millis);
    if let Ok(file) = OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(time);
    }
}

pub(crate) fn file_mtime_millis(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let ms = u64::try_from(dur.as_millis()).ok()?;
    (ms > 0).then_some(ms)
}

pub(crate) fn held_off_error(url: &str, left: Duration) -> ArtifactError {
    ArtifactError::RetryableHttpError {
        url: diagnostic_location(url),
        response_code: 429,
        retry_after: Some(left),
    }
}

pub(crate) struct DownloadParams<'a> {
    pub(crate) cache_dir: &'a Path,
    pub(crate) file: &'a Path,
    pub(crate) url: &'a str,
    pub(crate) keep_header_checksums: bool,
    pub(crate) reject_non_authoritative: bool,
    pub(crate) initial_auth: Option<Authentication>,
    pub(crate) auto_credentials: &'a [DirectCredentials],
    pub(crate) auth_realm: Option<&'a str>,
    pub(crate) follow_http_to_https: bool,
    pub(crate) follow_https_to_http: bool,
    pub(crate) max_redirections: Option<usize>,
    pub(crate) user_agent: &'a str,
    pub(crate) client: &'a Client,
    pub(crate) clock: &'a Arc<dyn Clock>,
    pub(crate) host_throttle: &'a HostThrottle,
    pub(crate) logger: &'a Arc<dyn CacheLogger>,
}

/// Shared HTTP status, throttling, authentication and redirect behavior.
pub(crate) async fn download_response(
    params: &DownloadParams<'_>,
    already_downloaded: u64,
) -> Result<(PreparedResponse, u64), ArtifactError> {
    match params.host_throttle.check(params.url) {
        HoldOff::Clear => {}
        HoldOff::Wait(left) | HoldOff::TooLong(left) => {
            return Err(held_off_error(params.url, left));
        }
    }

    let prep = send_with_redirects_and_auth(HttpRequestConfig {
        client: params.client,
        url: params.url,
        method: Method::GET,
        initial_auth: params.initial_auth.clone(),
        auto_credentials: params.auto_credentials,
        auth_realm: params.auth_realm,
        already_downloaded,
        follow_http_to_https: params.follow_http_to_https,
        follow_https_to_http: params.follow_https_to_http,
        max_redirections: params.max_redirections,
        user_agent: params.user_agent,
    })
    .await?;

    let status = prep.response.status().as_u16();
    let now_millis = params.clock.now_millis();
    let retry_after = extract_retry_after(prep.response.headers(), now_millis);

    if status == 429 {
        if let Some(delay) = params
            .host_throttle
            .record_rate_limit(params.url, retry_after)
        {
            params.logger.rate_limited(params.url, delay);
        }
        return Err(ArtifactError::RetryableHttpError {
            url: diagnostic_location(params.url),
            response_code: 429,
            retry_after,
        });
    }

    check_response_status(
        &prep,
        params.url,
        params.reject_non_authoritative,
        retry_after,
    )?;
    params.host_throttle.record_success(params.url);

    Ok((prep, now_millis))
}

/// Map a response after rate limiting and any method-specific statuses.
pub(crate) fn check_response_status(
    prep: &PreparedResponse,
    url: &str,
    reject_non_authoritative: bool,
    retry_after: Option<Duration>,
) -> Result<(), ArtifactError> {
    let status = prep.response.status().as_u16();
    match status {
        404 => {
            return Err(ArtifactError::NotFound {
                file: diagnostic_location(url),
                permanent: Some(true),
                http_status: Some(status),
            });
        }
        403 => {
            return Err(ArtifactError::Forbidden {
                file: diagnostic_location(url),
            });
        }
        401 => {
            let realm = prep
                .response
                .headers()
                .get(WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_www_authenticate_realm);
            return Err(ArtifactError::Unauthorized {
                file: diagnostic_location(url),
                realm,
            });
        }
        203 if reject_non_authoritative => {
            return Err(ArtifactError::NonAuthoritative {
                url: diagnostic_location(url),
            });
        }
        408 => {
            return Err(ArtifactError::RequestTimeout {
                url: diagnostic_location(url),
                retry_after,
            });
        }
        code if (500..600).contains(&code) => {
            return Err(ArtifactError::InternalServerError {
                url: diagnostic_location(url),
                response_code: code,
                retry_after,
            });
        }
        _ if !prep.response.status().is_success() => {
            return Err(ArtifactError::HttpError {
                url: diagnostic_location(&prep.final_url),
                response_code: status,
                reason: prep
                    .response
                    .status()
                    .canonical_reason()
                    .unwrap_or("unexpected HTTP status")
                    .to_owned(),
            });
        }
        _ => {}
    }

    Ok(())
}

/// Performs a single download attempt (local `file:` copy or HTTP `GET`) for `url` into `tmp`
/// and atomically commits to `file`.
pub(crate) async fn do_download(params: DownloadParams<'_>) -> Result<(), ArtifactError> {
    if params.url.starts_with("file:/") {
        return do_download_local_file(params).await;
    }

    let tmp = temporary_file(params.file);
    let mut force_restart = false;

    loop {
        delete_if_symlink(&tmp)?;
        let already_downloaded = if force_restart {
            let _ = fs::remove_file(&tmp);
            0
        } else {
            fs::metadata(&tmp).map_or(0, |m| m.len())
        };

        let (prep, now_millis) = download_response(&params, already_downloaded).await?;
        let gzip = is_gzip_encoded(prep.response.headers());
        if prep.partial_download && gzip {
            // Range applies to the encoded bytes while `.part` stores decoded bytes; restart clean.
            force_restart = true;
            continue;
        }

        let len_opt = if gzip {
            None
        } else {
            prep.response
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
        };

        let prev = if prep.partial_download {
            already_downloaded
        } else {
            0
        };
        let total_len_opt = len_opt.map(|len0| len0.saturating_add(prev));
        if let Some(total_len) = total_len_opt {
            params
                .logger
                .download_length(params.url, total_len, prev, false);
        }

        let mut header_checksums: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        if params.keep_header_checksums {
            for (sum_key, hdr_name) in CHECKSUM_HEADERS {
                if let Some(val) = prep
                    .response
                    .headers()
                    .get(hdr_name)
                    .and_then(|v| v.to_str().ok())
                {
                    header_checksums.insert(sum_key.to_owned(), val.as_bytes().to_vec());
                }
            }
        }

        let last_modified = extract_last_modified(prep.response.headers());

        let len_path = length_file(&tmp);
        let cache_dir_owned = params.cache_dir.to_path_buf();
        let tmp_parent = tmp.parent().map(Path::to_path_buf);
        let len_path_owned = len_path.clone();
        with_structure_lock_async(cache_dir_owned, move || {
            if let Some(parent) = &tmp_parent {
                fs::create_dir_all(parent)?;
            }
            if let Some(total_len) = total_len_opt {
                let len_bytes = total_len.to_be_bytes();
                write_no_follow(&len_path_owned, &len_bytes)?;
            }
            Ok(())
        })
        .await?;

        let cache_dir_owned = params.cache_dir.to_path_buf();
        let tmp_owned = tmp.clone();
        let partial_download = prep.partial_download;
        let open_res = with_structure_lock_async(cache_dir_owned, move || {
            if let Some(parent) = tmp_owned.parent() {
                fs::create_dir_all(parent)?;
            }
            delete_if_symlink(&tmp_owned)?;
            let mut opts = OpenOptions::new();
            opts.create(true).write(true);
            if partial_download {
                opts.append(true);
            } else {
                opts.truncate(true);
            }
            opts.open(&tmp_owned).map_err(ArtifactError::from)
        })
        .await;

        let tmp_file: File = match open_res {
            Ok(f) => f,
            Err(e) => {
                if total_len_opt.is_some() {
                    let _ = fs::remove_file(&len_path);
                }
                return Err(e);
            }
        };

        let stream_res = stream_response_to_file(
            prep.response,
            tmp_file,
            gzip,
            if prep.partial_download {
                already_downloaded
            } else {
                0
            },
            params.url,
            params.logger,
        )
        .await;

        if total_len_opt.is_some() {
            let _ = fs::remove_file(&len_path);
        }

        stream_res?;

        let cache_dir_owned = params.cache_dir.to_path_buf();
        let tmp_owned = tmp.clone();
        let file_owned = params.file.to_path_buf();
        let url_owned = params.url.to_owned();
        with_structure_lock_async(cache_dir_owned, move || {
            if let Some(parent) = file_owned.parent() {
                fs::create_dir_all(parent)?;
            }
            delete_if_symlink(&file_owned)?;
            fs::rename(&tmp_owned, &file_owned)?;
            if let Some(lm) = last_modified {
                set_mtime_millis(&file_owned, lm);
            }
            let _ = clear_auxiliary_files(&file_owned);
            if url_owned.ends_with(".pom")
                && let Some(time) = last_modified
            {
                // A local file mtime alone cannot prove a server sent this header.
                crate::file_cache::modified::store(&file_owned, now_millis, time);
            }
            for (sum_key, data) in header_checksums {
                let dest = auxiliary_file(&file_owned, &sum_key);
                write_no_follow(&dest, &data)?;
                if let Some(lm) = last_modified {
                    set_mtime_millis(&dest, lm);
                }
            }
            write_checked_file(&file_owned, &url_owned, now_millis, true)?;
            Ok(())
        })
        .await?;

        return Ok(());
    }
}

async fn do_download_local_file(params: DownloadParams<'_>) -> Result<(), ArtifactError> {
    let cache_dir = params.cache_dir.to_path_buf();
    let file = params.file.to_path_buf();
    let url = params.url.to_owned();
    let clock = Arc::clone(params.clock);
    let logger = Arc::clone(params.logger);
    tokio::task::spawn_blocking(move || {
        do_download_local_file_sync(&cache_dir, &file, &url, &clock, &logger)
    })
    .await
    .map_err(|err| {
        ArtifactError::download_error(format!(
            "local file copy task panicked or was cancelled: {err}"
        ))
    })?
}

fn do_download_local_file_sync(
    cache_dir: &Path,
    file: &Path,
    url: &str,
    clock: &Arc<dyn Clock>,
    logger: &Arc<dyn CacheLogger>,
) -> Result<(), ArtifactError> {
    let src_path = file_url_to_path(url)?;
    if !src_path.exists() {
        return Err(ArtifactError::NotFound {
            file: url.to_owned(),
            permanent: Some(true),
            http_status: None,
        });
    }

    let tmp = temporary_file(file);
    let last_modified = file_mtime_millis(&src_path);

    if src_path.is_dir() {
        let names = sorted_directory_entries(&src_path)?;
        let data = render_directory_html(&names).into_bytes();
        logger.download_length(url, data.len() as u64, 0, false);

        with_structure_lock(cache_dir, || {
            if let Some(parent) = tmp.parent() {
                fs::create_dir_all(parent)?;
            }
            delete_if_symlink(&tmp)?;
            fs::write(&tmp, &data)?;
            Ok(())
        })?;

        logger.download_progress(url, data.len() as u64);
    } else {
        let len = fs::metadata(&src_path)?.len();
        logger.download_length(url, len, 0, false);

        with_structure_lock(cache_dir, || {
            if let Some(parent) = tmp.parent() {
                fs::create_dir_all(parent)?;
            }
            delete_if_symlink(&tmp)?;
            Ok(())
        })?;

        let copied = fs::copy(&src_path, &tmp)?;
        logger.download_progress(url, copied);
    }

    with_structure_lock(cache_dir, || {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        delete_if_symlink(file)?;
        fs::rename(&tmp, file)?;
        if let Some(lm) = last_modified {
            set_mtime_millis(file, lm);
        }
        let _ = clear_auxiliary_files(file);
        Ok(())
    })?;

    write_checked_file(file, url, clock.now_millis(), true)?;
    Ok(())
}

async fn stream_response_to_file(
    response: Response,
    file: File,
    gzip: bool,
    initial_count: u64,
    url: &str,
    logger: &Arc<dyn CacheLogger>,
) -> Result<(), ArtifactError> {
    let mut stream = response.bytes_stream();
    let mut count = initial_count;

    enum Sink {
        Plain(BufWriter<File>),
        Gzip(Box<GzDecoder<BufWriter<File>>>),
    }

    impl Sink {
        fn write_chunk(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            match self {
                Self::Plain(w) => w.write_all(bytes),
                Self::Gzip(gz) => gz.write_all(bytes),
            }
        }

        fn finish(self) -> std::io::Result<()> {
            match self {
                Self::Plain(mut w) => {
                    w.flush()?;
                    w.into_inner().map_err(|e| e.into_error())?;
                    Ok(())
                }
                Self::Gzip(gz) => {
                    let mut w = gz.finish()?;
                    w.flush()?;
                    Ok(())
                }
            }
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    let writer_handle = tokio::task::spawn_blocking(move || -> Result<(), ArtifactError> {
        let writer = BufWriter::with_capacity(64 * 1024, file);
        let mut sink = if gzip {
            Sink::Gzip(Box::new(GzDecoder::new(writer)))
        } else {
            Sink::Plain(writer)
        };
        while let Some(bytes) = rx.blocking_recv() {
            sink.write_chunk(&bytes)?;
        }
        sink.finish()?;
        Ok(())
    });

    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(bytes) => bytes,
            Err(e) => {
                drop(tx);
                let _ = writer_handle.await;
                return Err(ArtifactError::transient_download_error(format!(
                    "Stream error while downloading {}: {}",
                    diagnostic_location(url),
                    e.without_url()
                )));
            }
        };
        let chunk_len = chunk.len() as u64;
        if tx.send(chunk.to_vec()).await.is_err() {
            break;
        }
        count = count.saturating_add(chunk_len);
        logger.download_progress(url, count);
    }

    drop(tx);
    writer_handle.await.map_err(|err| {
        ArtifactError::download_error(format!(
            "stream writer task panicked or was cancelled: {err}"
        ))
    })??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        is_retryable_status, parse_http_date, parse_retry_after, parse_www_authenticate_realm,
    };

    #[test]
    fn http_date_retry_after_and_realm_helpers() {
        let ts1 = parse_http_date("Wed, 09 Jan 2019 18:50:09 GMT").unwrap();
        let ts2 = parse_http_date("Wed, 09 Jan 2019 18:50:09 Z").unwrap();
        let ts3 = parse_http_date("Wed, 09 Jan 2019 18:50:09 UTC").unwrap();
        assert_eq!(ts1, ts2);
        assert_eq!(ts1, ts3);

        assert_eq!(
            parse_retry_after("7", 1_000_000),
            Some(Duration::from_secs(7))
        );
        assert_eq!(
            parse_www_authenticate_realm(r#"Basic realm="Sonatype Nexus Repository Manager""#),
            Some("Sonatype Nexus Repository Manager".to_owned())
        );
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(503));
        assert!(!is_retryable_status(404));
    }
}
