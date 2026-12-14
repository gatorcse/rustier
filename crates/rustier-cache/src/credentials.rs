use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::PathBuf;

use rustier_core::Authentication;
use url::Url;

use crate::error::{ArtifactError, CacheParseError};
use crate::paths::default_config_dirs;

/// Direct username/password credentials scoped by host, optional scheme/port, and optional realm.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DirectCredentials {
    pub host: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub realm: Option<String>,
    pub optional: bool,
    pub match_host: bool,
    pub https_only: bool,
    pub pass_on_redirect: bool,
}

impl fmt::Debug for DirectCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectCredentials")
            .field("host", &self.host)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("realm", &self.realm)
            .field("optional", &self.optional)
            .field("match_host", &self.match_host)
            .field("https_only", &self.https_only)
            .field("pass_on_redirect", &self.pass_on_redirect)
            .finish()
    }
}

impl Default for DirectCredentials {
    fn default() -> Self {
        Self {
            host: String::new(),
            username: None,
            password: None,
            realm: None,
            optional: true,
            match_host: true,
            https_only: true,
            pass_on_redirect: false,
        }
    }
}

impl DirectCredentials {
    #[must_use]
    pub fn new(
        host: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            username: Some(username.into()),
            password: Some(password.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_realm(mut self, realm: impl Into<String>) -> Self {
        self.realm = Some(realm.into());
        self
    }

    #[must_use]
    pub fn with_optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    #[must_use]
    pub fn with_match_host(mut self, match_host: bool) -> Self {
        self.match_host = match_host;
        self
    }

    #[must_use]
    pub fn with_https_only(mut self, https_only: bool) -> Self {
        self.https_only = https_only;
        self
    }

    #[must_use]
    pub fn with_pass_on_redirect(mut self, pass_on_redirect: bool) -> Self {
        self.pass_on_redirect = pass_on_redirect;
        self
    }

    fn non_empty(&self) -> bool {
        self.username.is_some() && self.password.is_some()
    }

    /// Checks whether these credentials auto-match `url` and challenged `realm`.
    #[must_use]
    pub fn auto_matches(&self, url: &str, realm: Option<&str>) -> bool {
        if !self.non_empty() || !self.match_host {
            return false;
        }
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        self.url_matches(&parsed)
            && self
                .realm
                .as_deref()
                .is_none_or(|expected| realm == Some(expected))
    }

    /// Checks whether these credentials match `url` and explicit `user`.
    #[must_use]
    pub fn matches(&self, url: &str, user: &str) -> bool {
        if !self.non_empty() {
            return false;
        }
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return false;
        }
        self.url_matches(&parsed) && self.username.as_deref() == Some(user)
    }

    /// Checks whether `parsed` satisfies this credential's `[scheme://]host[:port]` constraint.
    #[must_use]
    pub(crate) fn url_matches(&self, parsed: &Url) -> bool {
        let (host_scheme_opt, host_name, host_port_opt) = parse_host(&self.host);
        let scheme = parsed.scheme().to_ascii_lowercase();

        let scheme_matches = match host_scheme_opt {
            Some(ref s) => scheme == *s,
            None => scheme == "https" || (scheme == "http" && !self.https_only),
        };
        if !scheme_matches {
            return false;
        }

        if !parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(&host_name))
        {
            return false;
        }

        let actual_port = parsed.port_or_known_default();
        let expected_port =
            host_port_opt.or_else(|| host_scheme_opt.as_deref().and_then(default_port_for_scheme));
        match expected_port {
            Some(exp) => actual_port == Some(exp),
            None => true,
        }
    }

    /// Converts these credentials into a `rustier_core::Authentication`.
    #[must_use]
    pub fn to_authentication(&self) -> Authentication {
        let is_explicit_http = parse_host(&self.host).0.as_deref() == Some("http");
        Authentication {
            user: Some(self.username.clone().unwrap_or_default()),
            password: self.password.clone(),
            http_headers: Vec::new(),
            optional: self.optional,
            realm: self.realm.clone(),
            https_only: self.https_only && !is_explicit_http,
            pass_on_redirect: self.pass_on_redirect,
        }
    }
}

/// Splits `[scheme://]host[:port][/]` into `(scheme_lower, host, port)`.
#[must_use]
pub(crate) fn parse_host(raw: &str) -> (Option<String>, String, Option<u16>) {
    let trimmed = raw.strip_suffix('/').unwrap_or(raw);
    let (scheme_opt, rest) = if let Some((scheme, after)) = trimmed.split_once("://") {
        if !scheme.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        {
            (Some(scheme.to_ascii_lowercase()), after)
        } else {
            return (None, raw.to_owned(), None);
        }
    } else {
        (None, trimmed)
    };

    if rest.starts_with('[') {
        if let Some(close) = rest.find(']') {
            let host = &rest[..=close];
            let after_bracket = &rest[close + 1..];
            if let Some(port_str) = after_bracket.strip_prefix(':')
                && let Ok(port) = port_str.parse::<u16>()
            {
                return (scheme_opt, host.to_owned(), Some(port));
            }
            if after_bracket.is_empty() {
                return (scheme_opt, host.to_owned(), None);
            }
        }
        return (None, raw.to_owned(), None);
    }

    if let Some((host, port_str)) = rest.rsplit_once(':')
        && !host.contains(':')
        && !port_str.is_empty()
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (scheme_opt, host.to_owned(), Some(port));
    }

    if rest.contains(':') || rest.contains('/') {
        return (None, raw.to_owned(), None);
    }

    (scheme_opt, rest.to_owned(), None)
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    }
}

/// Credentials backed by a `.properties` file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileCredentials {
    pub path: PathBuf,
    pub optional: bool,
}

impl FileCredentials {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, optional: bool) -> Self {
        Self {
            path: path.into(),
            optional,
        }
    }

    /// Reads and parses credentials from disk.
    pub fn get(&self) -> Result<Vec<DirectCredentials>, ArtifactError> {
        if self.path.is_file() {
            let content = fs::read_to_string(&self.path)?;
            Self::parse(&content, &self.path.display().to_string())
        } else if self.optional {
            Ok(Vec::new())
        } else {
            Err(ArtifactError::NotFound {
                file: self.path.display().to_string(),
                permanent: Some(true),
                http_status: None,
            })
        }
    }

    /// Parses Coursier `.properties` credentials format (`<prefix>.username`, `.password`, `.host`, ...).
    pub fn parse(content: &str, origin: &str) -> Result<Vec<DirectCredentials>, ArtifactError> {
        let props = parse_java_properties(content, origin)?;

        let prefixes: Vec<String> = props
            .keys()
            .filter_map(|k| k.strip_suffix(".username").map(ToOwned::to_owned))
            .collect();

        let mut out = Vec::with_capacity(prefixes.len());
        for prefix in prefixes {
            let user = props[&format!("{prefix}.username")].clone();
            let password = props
                .get(&format!("{prefix}.password"))
                .cloned()
                .ok_or_else(|| {
                    ArtifactError::download_error(format!(
                        "Property {prefix}.password not found in {origin}"
                    ))
                })?;
            let host = props
                .get(&format!("{prefix}.host"))
                .cloned()
                .ok_or_else(|| {
                    ArtifactError::download_error(format!(
                        "Property {prefix}.host not found in {origin}"
                    ))
                })?;
            let realm = props.get(&format!("{prefix}.realm")).cloned();
            let match_host = props
                .get(&format!("{prefix}.auto"))
                .and_then(|v| v.parse::<bool>().ok())
                .unwrap_or(true);
            let https_only = props
                .get(&format!("{prefix}.https-only"))
                .and_then(|v| v.parse::<bool>().ok())
                .unwrap_or(true);
            let pass_on_redirect = props
                .get(&format!("{prefix}.pass-on-redirect"))
                .and_then(|v| v.parse::<bool>().ok())
                .unwrap_or(false);

            out.push(DirectCredentials {
                host,
                username: Some(user),
                password: Some(password),
                realm,
                optional: true,
                match_host,
                https_only,
                pass_on_redirect,
            });
        }
        Ok(out)
    }
}

/// Unified credential source (inline [`DirectCredentials`] or `.properties` [`FileCredentials`]).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Credentials {
    Direct(DirectCredentials),
    File(FileCredentials),
}

impl From<DirectCredentials> for Credentials {
    fn from(value: DirectCredentials) -> Self {
        Self::Direct(value)
    }
}

impl From<FileCredentials> for Credentials {
    fn from(value: FileCredentials) -> Self {
        Self::File(value)
    }
}

impl Credentials {
    /// Materializes this credential source into concrete [`DirectCredentials`].
    pub fn resolve(&self) -> Result<Vec<DirectCredentials>, ArtifactError> {
        match self {
            Self::Direct(d) => Ok(vec![d.clone()]),
            Self::File(f) => f.get(),
        }
    }
}

/// Parses a single `COURSIER_CREDENTIALS` line (`host[(realm)] user:password`).
pub fn parse_credentials(s: &str) -> Result<DirectCredentials, CacheParseError> {
    let malformed = |reason: &str| CacheParseError::MalformedCredentials {
        reason: reason.to_owned(),
    };
    // Do not right-trim: passwords may contain trailing spaces.
    let s = s.trim_start_matches(|c: char| c.is_whitespace());
    let Some(host_end) = s.find([' ', '(']) else {
        return Err(malformed("missing separator between host and credentials"));
    };
    let host = &s[..host_end];
    if let (_, parsed_host, _) = parse_host(host)
        && parsed_host != host
        && !host.contains("://")
        && !host
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        return Err(malformed("invalid host"));
    }

    let rest = &s[host_end..];
    let (realm, after_spaces) = if let Some(inner_and_tail) = rest.strip_prefix('(') {
        let mut matched: Option<(String, &str)> = None;
        for (close_rel, _) in inner_and_tail.rmatch_indices(')') {
            let after_close = &inner_and_tail[close_rel + 1..];
            if !after_close.starts_with(' ') {
                continue;
            }
            let after_spaces = after_close.trim_start_matches(' ');
            if let Some((user, _)) = after_spaces.split_once(':')
                && !user.is_empty()
                && !user.contains(' ')
            {
                matched = Some((inner_and_tail[..close_rel].to_owned(), after_spaces));
                break;
            }
        }
        let Some((r, after)) = matched else {
            return Err(malformed("invalid or unclosed realm"));
        };
        (Some(r), after)
    } else {
        (None, rest.trim_start_matches(' '))
    };

    let Some((user, password)) = after_spaces.split_once(':') else {
        return Err(malformed("missing ':' in user:password"));
    };
    if user.is_empty() || user.contains(' ') {
        return Err(malformed("empty or whitespace username"));
    }

    Ok(DirectCredentials {
        host: host.to_owned(),
        username: Some(user.to_owned()),
        password: Some(password.to_owned()),
        realm,
        ..DirectCredentials::default()
    })
}

/// Parses multi-line `COURSIER_CREDENTIALS` input into a sequence of [`DirectCredentials`].
pub fn parse_credentials_seq(input: &str) -> Result<Vec<DirectCredentials>, CacheParseError> {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for line in input.lines() {
        let trimmed_left = line.trim_start();
        if trimmed_left.is_empty() {
            continue;
        }
        match parse_credentials(trimmed_left) {
            Ok(cred) => out.push(cred),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return Err(CacheParseError::from_errors(errors));
    }
    Ok(out)
}

/// Discovers credentials from `COURSIER_CREDENTIALS` or default Coursier config directories.
#[must_use]
pub fn default_credentials() -> Vec<Credentials> {
    if let Ok(raw) = std::env::var("COURSIER_CREDENTIALS") {
        let trimmed = raw.trim_start();
        if !trimmed.is_empty() {
            if trimmed.starts_with('/') {
                return vec![Credentials::File(FileCredentials::new(trimmed, true))];
            }
            if let Some(rest) = trimmed.strip_prefix("file:") {
                if let Ok(parsed) = Url::parse(trimmed)
                    && let Ok(path) = parsed.to_file_path()
                {
                    return vec![Credentials::File(FileCredentials::new(path, true))];
                }
                return vec![Credentials::File(FileCredentials::new(
                    rest.trim_start_matches('/'),
                    true,
                ))];
            }
            if let Ok(list) = parse_credentials_seq(trimmed) {
                return list.into_iter().map(Credentials::Direct).collect();
            }
        }
    }

    let mut out = Vec::new();
    for dir in default_config_dirs() {
        out.push(Credentials::File(FileCredentials::new(
            dir.join("credentials.properties"),
            true,
        )));
        let creds_dir = dir.join("credentials");
        if let Ok(entries) = fs::read_dir(&creds_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !name_str.starts_with('.') && name_str.ends_with(".properties") {
                    out.push(Credentials::File(FileCredentials::new(entry.path(), true)));
                }
            }
        }
    }
    out
}

const fn is_prop_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0C')
}

fn parse_java_properties(
    content: &str,
    origin: &str,
) -> Result<BTreeMap<String, String>, ArtifactError> {
    let mut props = BTreeMap::new();
    for line in read_logical_lines(content) {
        let (raw_key, raw_val) = split_property_key_value(&line);
        let key = unescape_java_property(raw_key, origin)?;
        let val = unescape_java_property(raw_val, origin)?;
        props.insert(key, val);
    }
    Ok(props)
}

fn read_logical_lines(content: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut chars = content.chars().peekable();
    let mut current = String::new();
    let mut is_new_line = true;
    let mut is_comment_line = false;
    let mut skip_white_space = true;
    let mut appended_line_begin = false;
    let mut preceding_backslash = false;

    while let Some(c) = chars.next() {
        if is_comment_line {
            if matches!(c, '\r' | '\n') {
                is_comment_line = false;
                is_new_line = true;
                skip_white_space = true;
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            continue;
        }

        if skip_white_space {
            if is_prop_ws(c) {
                continue;
            }
            if !appended_line_begin && matches!(c, '\r' | '\n') {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                continue;
            }
            skip_white_space = false;
            appended_line_begin = false;
        }

        if is_new_line {
            is_new_line = false;
            if matches!(c, '#' | '!') {
                is_comment_line = true;
                continue;
            }
        }

        if !matches!(c, '\r' | '\n') {
            current.push(c);
            preceding_backslash = (c == '\\') && !preceding_backslash;
        } else {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if preceding_backslash {
                current.pop();
                skip_white_space = true;
                appended_line_begin = true;
                preceding_backslash = false;
            } else {
                lines.push(std::mem::take(&mut current));
                is_new_line = true;
                skip_white_space = true;
            }
        }
    }

    if !current.is_empty() && !is_comment_line {
        lines.push(current);
    }

    lines
}

fn split_property_key_value(line: &str) -> (&str, &str) {
    let mut preceding_backslash = false;
    let mut key_end = line.len();

    for (idx, c) in line.char_indices() {
        if !preceding_backslash && (matches!(c, '=' | ':') || is_prop_ws(c)) {
            key_end = idx;
            break;
        }
        preceding_backslash = (c == '\\') && !preceding_backslash;
    }

    let raw_key = &line[..key_end];
    let mut rest = line[key_end..].trim_start_matches(is_prop_ws);
    if let Some(after_delim) = rest.strip_prefix(['=', ':']) {
        rest = after_delim.trim_start_matches(is_prop_ws);
    }
    (raw_key, rest)
}

fn read_hex_u16(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    origin: &str,
) -> Result<u16, ArtifactError> {
    let mut value = 0u16;
    for _ in 0..4 {
        let digit = chars.next().and_then(|c| c.to_digit(16)).ok_or_else(|| {
            ArtifactError::download_error(format!("Malformed \\uXXXX escape in {origin}"))
        })?;
        value = (value << 4) | (digit as u16);
    }
    Ok(value)
}

fn unescape_java_property(raw: &str, origin: &str) -> Result<String, ArtifactError> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            None => break,
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\x0C'),
            Some('u') => {
                let code = read_hex_u16(&mut chars, origin)?;
                if (0xD800..=0xDBFF).contains(&code) {
                    if chars.next() != Some('\\') || chars.next() != Some('u') {
                        return Err(ArtifactError::download_error(format!(
                            "Malformed \\uXXXX surrogate escape in {origin}"
                        )));
                    }
                    let low = read_hex_u16(&mut chars, origin)?;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return Err(ArtifactError::download_error(format!(
                            "Malformed \\uXXXX surrogate escape in {origin}"
                        )));
                    }
                    let decoded = char::decode_utf16([code, low])
                        .next()
                        .and_then(Result::ok)
                        .ok_or_else(|| {
                            ArtifactError::download_error(format!(
                                "Malformed \\uXXXX surrogate escape in {origin}"
                            ))
                        })?;
                    out.push(decoded);
                } else if (0xDC00..=0xDFFF).contains(&code) {
                    return Err(ArtifactError::download_error(format!(
                        "Malformed \\uXXXX surrogate escape in {origin}"
                    )));
                } else {
                    let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                        ArtifactError::download_error(format!(
                            "Malformed \\uXXXX escape in {origin}"
                        ))
                    })?;
                    out.push(ch);
                }
            }
            Some(other) => out.push(other),
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::DirectCredentials;

    #[test]
    fn direct_credentials_debug_redacts_password() {
        let creds = DirectCredentials::new("repo.example.com", "alice", "s3cr3t-pw");
        let rendered = format!("{creds:?}");
        assert!(!rendered.contains("s3cr3t-pw"));
        assert!(rendered.contains("alice"));
        assert!(rendered.contains("<redacted>"));
    }
}
