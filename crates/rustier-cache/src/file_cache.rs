pub(crate) mod modified;
mod verified;
pub use verified::{
    ExpectedArtifact, HitPolicy, IntegrityMismatch, IntegritySource, TransferStatus, Verification,
    VerifiedFile, VerifiedFileError,
};

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_ENCODING, CONTENT_LENGTH};
use reqwest::{Client, Method, StatusCode};
use rustier_core::diagnostic_location;
use rustier_core::{Artifact, ArtifactFetch, Authentication, BoxFuture, RepositoryError};
use sha2::{Digest, Sha256};
use tokio::sync::{OnceCell, Semaphore};

use crate::checksum::{
    ChecksumAlgorithm, ExpectedChecksum, default_checksums, digest_hex, parse_checksums_env,
    parse_raw_checksum, persisted_digest,
};
use crate::clock::{Clock, SystemClock, Ttl, parse_duration};
use crate::credentials::{Credentials, DirectCredentials, default_credentials};
use crate::error::ArtifactError;
use crate::http::{
    DETERMINISTIC_USER_AGENT, DownloadParams, HttpRequestConfig, default_user_agent, do_download,
    extract_last_modified, extract_retry_after, file_mtime_millis, held_off_error,
    is_retryable_status, send_with_redirects_and_auth, set_mtime_millis, write_checked_file_async,
};
use crate::locks::{
    InFlightGuard, InFlightOutcome, InFlightRegistry, InFlightWaiter, try_acquire_file_lock_async,
};
use crate::logger::{CacheLogger, NopLogger};
use crate::paths::{
    auxiliary_file, canonicalize_best_effort, clear_auxiliary_files, default_cache_dir,
    default_cache_dir_no_env, error_file, file_url_to_path, length_file, local_file,
    render_directory_html, sorted_directory_entries, temporary_file, ttl_file, write_no_follow,
};
use crate::policy::{CachePolicy, parse_cache_policies};
use crate::throttle::{
    DEFAULT_MAX_HTTP_RETRY_AFTER, HoldOff, HostThrottle, cap_duration, scale_duration,
};
use crate::transport::{CertificateInput, ProxyConfig, TlsConfig, build_http_client};

enum HeadPurpose {
    Update(Option<u64>),
    Evidence,
}

#[derive(Clone, Debug)]
struct RetryConfig {
    count: usize,
    backoff_initial_delay: Duration,
    backoff_multiplier: f64,
    backoff_max_delay: Option<Duration>,
    poll_max_delay: Option<Duration>,
    http_backoff_initial_delay: Duration,
    http_backoff_max_delay: Option<Duration>,
    max_throttle_wait: Option<Duration>,
    max_http_retry_after: Option<Duration>,
}

const CI_MAX_HTTP_RETRY_AFTER: Duration = Duration::from_secs(60);
const DEFAULT_MAX_THROTTLE_WAIT: Duration = Duration::from_secs(60);
const CI_MAX_THROTTLE_WAIT: Duration = Duration::from_secs(300);

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            count: 5,
            backoff_initial_delay: Duration::from_millis(10),
            backoff_multiplier: 2.0,
            backoff_max_delay: Some(Duration::from_secs(20)),
            poll_max_delay: Some(Duration::from_millis(200)),
            http_backoff_initial_delay: Duration::from_secs(1),
            http_backoff_max_delay: Some(Duration::from_secs(600)),
            max_throttle_wait: Some(DEFAULT_MAX_THROTTLE_WAIT),
            max_http_retry_after: Some(DEFAULT_MAX_HTTP_RETRY_AFTER),
        }
    }
}

/// Parses an environment timeout value (`"30s"`, `"0"`, `"inf"`).
///
/// Returns `None` if `raw` cannot be parsed (preserving defaults), `Some(None)` if zero or
/// infinite (disabling the timeout), or `Some(Some(duration))` for a positive finite duration.
#[must_use]
pub(crate) fn parse_timeout_env_value(raw: &str) -> Option<Option<Duration>> {
    match parse_duration(raw).ok()? {
        Ttl::Finite(d) if !d.is_zero() => Some(Some(d)),
        Ttl::Finite(_) | Ttl::Infinite => Some(None),
    }
}

/// Parses a max-wait environment duration (`"5s"`, `"0"`, `"inf"`).
///
/// Returns `None` if `raw` cannot be parsed (preserving defaults), `Some(None)` for `"inf"`
/// (uncapped), or `Some(Some(duration))` for any finite duration (including `0`, meaning do not
/// wait).
#[must_use]
pub(crate) fn parse_max_wait_env_value(raw: &str) -> Option<Option<Duration>> {
    match parse_duration(raw).ok()? {
        Ttl::Finite(d) => Some(Some(d)),
        Ttl::Infinite => Some(None),
    }
}

fn env_duration_finite(var: &str) -> Option<Option<Duration>> {
    let raw = env::var(var).ok()?;
    parse_timeout_env_value(&raw)
}

fn env_max_wait(var: &str) -> Option<Option<Duration>> {
    let raw = env::var(var).ok()?;
    parse_max_wait_env_value(&raw)
}

fn env_ttl() -> Option<Ttl> {
    let raw = env::var("COURSIER_TTL").ok()?;
    parse_duration(&raw).ok()
}

/// Async disk cache and HTTP/`file://` fetcher compatible with Coursier `v1` cache layout.
///
/// # Cloning and reconfiguration
///
/// A clone copies configuration and shares runtime resources. Changing a builder
/// setting replaces only the affected resources on the returned cache.
///
/// - Timeouts, proxy or TLS changes replace the lazily initialized HTTP client.
/// - Credential changes invalidate the lazily resolved credentials.
/// - A concurrency change creates a separate download semaphore.
/// - Changing the clock or maximum HTTP retry delay rebuilds the default throttle.
///   An explicit [`Self::with_host_throttle`] handle keeps its own clock and policy.
///
/// Clones share their clock and logger until replaced. Caches at the same location
/// coordinate in-flight downloads even when constructed separately.
#[derive(Clone)]
pub struct FileCache {
    location: PathBuf,
    cache_policies: Vec<CachePolicy>,
    checksums: Vec<Option<ChecksumAlgorithm>>,
    credentials: Vec<Credentials>,
    resolved_credentials: Arc<std::sync::Mutex<Option<Vec<DirectCredentials>>>>,
    logger: Arc<dyn CacheLogger>,
    ttl: Option<Ttl>,
    local_artifacts_should_be_cached: bool,
    follow_http_to_https_redirections: bool,
    follow_https_to_http_redirections: bool,
    max_redirections: Option<usize>,
    retry: RetryConfig,
    connect_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
    proxy_config: ProxyConfig,
    tls_config: TlsConfig,
    user_agent: Option<String>,
    auth_realm: Option<String>,
    reject_non_authoritative_responses: bool,
    clock: Arc<dyn Clock>,
    host_throttle: Arc<HostThrottle>,
    custom_throttle: bool,
    client: Arc<OnceCell<Result<Arc<Client>, String>>>,
    semaphore: Arc<Semaphore>,
    in_flight: Arc<InFlightRegistry>,
}

impl fmt::Debug for FileCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileCache")
            .field("location", &self.location)
            .field("cache_policies", &self.cache_policies)
            .field("checksums", &self.checksums)
            .field("ttl", &self.ttl)
            .field("proxy_config", &self.proxy_config)
            .field("tls_config", &self.tls_config)
            .finish_non_exhaustive()
    }
}

impl Default for FileCache {
    fn default() -> Self {
        Self::new()
    }
}

impl FileCache {
    /// Creates a [`FileCache`] at the platform's default cache directory with deterministic
    /// settings (ignoring ambient `COURSIER_*` and proxy environment variables).
    ///
    /// Use [`Self::from_env`] to load Coursier and proxy environment settings, or
    /// [`Self::with_location`] to specify an explicit cache directory.
    #[must_use]
    pub fn new() -> Self {
        Self::with_location(default_cache_dir_no_env())
    }

    /// Creates a [`FileCache`] initialized from environment variables (`COURSIER_CACHE`,
    /// `COURSIER_MODE`, `COURSIER_TTL`, `COURSIER_CHECKSUMS`, `COURSIER_CREDENTIALS`, `CI`,
    /// timeouts, and standard `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` proxy settings).
    #[must_use]
    pub fn from_env() -> Self {
        let mut cache = Self::with_location(default_cache_dir());

        if env::var_os("CI").is_some() {
            cache.retry.max_http_retry_after = Some(CI_MAX_HTTP_RETRY_AFTER);
            cache.retry.max_throttle_wait = Some(CI_MAX_THROTTLE_WAIT);
            cache = cache.rebuild_default_throttle();
        }

        if let Ok(mode) = env::var("COURSIER_MODE")
            && !mode.trim().is_empty()
            && let Ok(policies) =
                parse_cache_policies(&mode, Some(&CachePolicy::default_policies()))
            && !policies.is_empty()
        {
            cache.cache_policies = policies;
        }

        if let Ok(sums_raw) = env::var("COURSIER_CHECKSUMS") {
            let parsed = parse_checksums_env(&sums_raw);
            if !parsed.is_empty() {
                cache.checksums = parsed;
            }
        }

        if let Some(ttl) = env_ttl() {
            cache.ttl = Some(ttl);
        }

        if let Some(ct) = env_duration_finite("COURSIER_CONNECT_TIMEOUT") {
            cache.connect_timeout = ct;
        }
        if let Some(rt) = env_duration_finite("COURSIER_READ_TIMEOUT") {
            cache.read_timeout = rt;
        }
        if let Some(max_retry_after) = env_max_wait("COURSIER_MAX_HTTP_RETRY_AFTER") {
            cache.retry.max_http_retry_after = max_retry_after;
            cache = cache.rebuild_default_throttle();
        }
        if let Some(max_throttle_wait) = env_max_wait("COURSIER_MAX_THROTTLE_WAIT") {
            cache.retry.max_throttle_wait = max_throttle_wait;
        }

        cache.proxy_config = ProxyConfig::SystemEnv;
        cache.user_agent = Some(default_user_agent());
        cache.credentials = default_credentials();
        cache.resolved_credentials = Arc::new(std::sync::Mutex::new(None));
        cache
    }

    /// Creates a [`FileCache`] rooted at `location` with deterministic default settings
    /// (ignoring ambient environment configuration, including proxy environment variables).
    #[must_use]
    pub fn with_location(location: impl Into<PathBuf>) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let connect_timeout = Some(Duration::from_secs(30));
        let read_timeout = Some(Duration::from_secs(60));
        let retry = RetryConfig::default();
        let host_throttle = Arc::new(HostThrottle::for_cache(
            retry.max_http_retry_after,
            Arc::clone(&clock),
        ));
        let location = location.into();
        let in_flight = InFlightRegistry::for_cache(&location);
        Self {
            location,
            cache_policies: CachePolicy::default_policies(),
            checksums: default_checksums(),
            credentials: Vec::new(),
            resolved_credentials: Arc::new(std::sync::Mutex::new(None)),
            logger: Arc::new(NopLogger),
            ttl: Some(Ttl::default()),
            local_artifacts_should_be_cached: false,
            follow_http_to_https_redirections: true,
            follow_https_to_http_redirections: false,
            max_redirections: Some(20),
            retry,
            connect_timeout,
            read_timeout,
            proxy_config: ProxyConfig::Disabled,
            tls_config: TlsConfig::PlatformDefault,
            user_agent: None,
            auth_realm: None,
            reject_non_authoritative_responses: false,
            clock,
            host_throttle,
            custom_throttle: false,
            client: Arc::new(OnceCell::new()),
            semaphore: Arc::new(Semaphore::new(6)),
            in_flight,
        }
    }

    async fn http_client(&self) -> Result<Arc<Client>, ArtifactError> {
        let connect_timeout = self.connect_timeout;
        let read_timeout = self.read_timeout;
        let proxy_config = self.proxy_config.clone();
        let tls_config = self.tls_config.clone();
        let res = self
            .client
            .get_or_init(|| async move {
                tokio::task::spawn_blocking(move || {
                    build_http_client(connect_timeout, read_timeout, &proxy_config, &tls_config)
                })
                .await
                .unwrap_or_else(|err| Err(format!("HTTP client init task failed: {err}")))
            })
            .await;
        match res {
            Ok(client) => Ok(Arc::clone(client)),
            Err(reason) => Err(ArtifactError::download_error(reason.clone())),
        }
    }

    fn rebuild_default_throttle(mut self) -> Self {
        if !self.custom_throttle {
            self.host_throttle = Arc::new(HostThrottle::for_cache(
                self.retry.max_http_retry_after,
                Arc::clone(&self.clock),
            ));
        }
        self
    }

    #[must_use]
    pub fn location(&self) -> &Path {
        &self.location
    }

    /// Returns the configured sequence of cache policies tried on each fetch.
    #[must_use]
    pub fn cache_policies(&self) -> &[CachePolicy] {
        &self.cache_policies
    }

    #[must_use]
    pub fn checksums(&self) -> &[Option<ChecksumAlgorithm>] {
        &self.checksums
    }

    #[must_use]
    pub fn logger(&self) -> &Arc<dyn CacheLogger> {
        &self.logger
    }

    #[must_use]
    pub fn with_cache_policies(mut self, policies: impl IntoIterator<Item = CachePolicy>) -> Self {
        self.cache_policies = policies.into_iter().collect();
        self
    }

    #[must_use]
    pub fn with_checksums(
        mut self,
        checksums: impl IntoIterator<Item = Option<ChecksumAlgorithm>>,
    ) -> Self {
        self.checksums = checksums.into_iter().collect();
        self
    }

    #[must_use]
    pub fn no_credentials(mut self) -> Self {
        self.credentials.clear();
        self.resolved_credentials = Arc::new(std::sync::Mutex::new(None));
        self
    }

    #[must_use]
    pub fn with_credentials(mut self, credentials: impl IntoIterator<Item = Credentials>) -> Self {
        self.credentials = credentials.into_iter().collect();
        self.resolved_credentials = Arc::new(std::sync::Mutex::new(None));
        self
    }

    #[must_use]
    pub fn add_credentials(mut self, cred: impl Into<Credentials>) -> Self {
        self.credentials.push(cred.into());
        self.resolved_credentials = Arc::new(std::sync::Mutex::new(None));
        self
    }

    #[must_use]
    pub fn with_logger(mut self, logger: impl CacheLogger + 'static) -> Self {
        self.logger = Arc::new(logger);
        self
    }

    #[must_use]
    pub fn with_shared_logger(mut self, logger: Arc<dyn CacheLogger>) -> Self {
        self.logger = logger;
        self
    }

    #[must_use]
    pub fn with_ttl(mut self, ttl: Option<Ttl>) -> Self {
        self.ttl = ttl;
        self
    }

    #[must_use]
    pub fn with_local_artifacts_should_be_cached(mut self, cache_local: bool) -> Self {
        self.local_artifacts_should_be_cached = cache_local;
        self
    }

    #[must_use]
    pub fn with_follow_http_to_https_redirections(mut self, follow: bool) -> Self {
        self.follow_http_to_https_redirections = follow;
        self
    }

    #[must_use]
    pub fn with_follow_https_to_http_redirections(mut self, follow: bool) -> Self {
        self.follow_https_to_http_redirections = follow;
        self
    }

    #[must_use]
    pub fn with_max_redirections(mut self, max: Option<usize>) -> Self {
        self.max_redirections = max;
        self
    }

    #[must_use]
    pub fn with_retry(mut self, retry: usize) -> Self {
        self.retry.count = retry;
        self
    }

    #[must_use]
    pub fn with_retry_backoff_initial_delay(mut self, delay: Duration) -> Self {
        self.retry.backoff_initial_delay = delay;
        self
    }

    #[must_use]
    pub fn with_http_retry_backoff_initial_delay(mut self, delay: Duration) -> Self {
        self.retry.http_backoff_initial_delay = delay;
        self
    }

    #[must_use]
    pub fn with_max_throttle_wait(mut self, max_wait: Option<Duration>) -> Self {
        self.retry.max_throttle_wait = max_wait;
        self
    }

    #[must_use]
    pub fn with_max_http_retry_after(mut self, max_retry_after: Option<Duration>) -> Self {
        self.retry.max_http_retry_after = max_retry_after;
        self.rebuild_default_throttle()
    }

    #[must_use]
    pub fn with_connect_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.connect_timeout = timeout;
        self.client = Arc::new(OnceCell::new());
        self
    }

    #[must_use]
    pub fn with_read_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.read_timeout = timeout;
        self.client = Arc::new(OnceCell::new());
        self
    }

    /// Configures proxy routing for HTTP/HTTPS requests made by this cache.
    #[must_use]
    pub fn with_proxy_config(mut self, proxy_config: ProxyConfig) -> Self {
        self.proxy_config = proxy_config;
        self.client = Arc::new(OnceCell::new());
        self
    }

    /// Configures TLS root trust behavior for HTTPS requests made by this cache.
    #[must_use]
    pub fn with_tls_config(mut self, tls_config: TlsConfig) -> Self {
        self.tls_config = tls_config;
        self.client = Arc::new(OnceCell::new());
        self
    }

    /// Adds PEM-encoded root certificates (single certificate or bundle).
    ///
    /// When the current configuration is [`TlsConfig::PlatformDefault`], switches to
    /// [`TlsConfig::Merge`]; when already [`TlsConfig::Merge`] or [`TlsConfig::Only`], appends
    /// to the configured certificate list while preserving the current trust mode.
    #[must_use]
    pub fn add_root_certificates_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        let input = CertificateInput::pem(pem);
        match &mut self.tls_config {
            TlsConfig::Merge(certs) | TlsConfig::Only(certs) => certs.push(input),
            TlsConfig::PlatformDefault => self.tls_config = TlsConfig::Merge(vec![input]),
        }
        self.client = Arc::new(OnceCell::new());
        self
    }

    /// Adds a DER-encoded root certificate.
    ///
    /// When the current configuration is [`TlsConfig::PlatformDefault`], switches to
    /// [`TlsConfig::Merge`]; when already [`TlsConfig::Merge`] or [`TlsConfig::Only`], appends
    /// to the configured certificate list while preserving the current trust mode.
    #[must_use]
    pub fn add_root_certificates_der(mut self, der: impl Into<Vec<u8>>) -> Self {
        let input = CertificateInput::der(der);
        match &mut self.tls_config {
            TlsConfig::Merge(certs) | TlsConfig::Only(certs) => certs.push(input),
            TlsConfig::PlatformDefault => self.tls_config = TlsConfig::Merge(vec![input]),
        }
        self.client = Arc::new(OnceCell::new());
        self
    }

    /// Configures TLS to trust only the provided PEM-encoded certificates or bundle.
    #[must_use]
    pub fn with_tls_certs_only_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.tls_config = TlsConfig::only_pem(pem);
        self.client = Arc::new(OnceCell::new());
        self
    }

    /// Configures TLS to trust only the provided DER-encoded certificate.
    #[must_use]
    pub fn with_tls_certs_only_der(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.tls_config = TlsConfig::only_der(der);
        self.client = Arc::new(OnceCell::new());
        self
    }

    #[must_use]
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    #[must_use]
    pub fn with_auth_realm(mut self, realm: impl Into<String>) -> Self {
        self.auth_realm = Some(realm.into());
        self
    }

    #[must_use]
    pub fn with_reject_non_authoritative_responses(mut self, reject: bool) -> Self {
        self.reject_non_authoritative_responses = reject;
        self
    }

    #[must_use]
    pub fn with_clock(self, clock: impl Clock + 'static) -> Self {
        self.with_shared_clock(Arc::new(clock))
    }

    #[must_use]
    pub fn with_shared_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self.rebuild_default_throttle()
    }

    /// Shares per-origin rate limiting across independently configured caches.
    ///
    /// The supplied throttle owns the backoff clock and `Retry-After` limit for
    /// HTTP 429 responses. Cloning or reconfiguring this cache preserves the
    /// handle until explicitly replaced. Each request still uses its own cache’s
    /// [wait budget](Self::with_max_throttle_wait).
    ///
    /// ```
    /// use std::sync::Arc;
    /// use rustier_cache::{FileCache, HostThrottle};
    ///
    /// let throttle = Arc::new(HostThrottle::default());
    /// let workspace = FileCache::with_location("workspace-cache")
    ///     .with_host_throttle(Arc::clone(&throttle));
    /// let plugins = FileCache::with_location("plugin-cache")
    ///     .with_host_throttle(throttle)
    ///     .with_concurrent_downloads(2);
    /// ```
    #[must_use]
    pub fn with_host_throttle(mut self, throttle: Arc<HostThrottle>) -> Self {
        self.host_throttle = throttle;
        self.custom_throttle = true;
        self
    }

    #[must_use]
    pub fn with_concurrent_downloads(mut self, count: usize) -> Self {
        self.semaphore = Arc::new(Semaphore::new(count.max(1)));
        self
    }

    /// The cache username available without reading credentials files.
    ///
    /// Explicit artifact authentication takes precedence. Otherwise use the first
    /// matching direct credential. When a file can determine the username,
    /// supply it explicitly on the artifact used for cache-only probes.
    #[must_use]
    pub fn cache_user<'a>(&'a self, artifact: &'a Artifact) -> Option<&'a str> {
        if let Some(auth) = &artifact.authentication {
            return auth.user.as_deref();
        }
        self.credentials
            .iter()
            .find_map(|cred| match cred {
                Credentials::Direct(direct) if direct.auto_matches(&artifact.url, None) => {
                    Some(direct)
                }
                _ => None,
            })
            .and_then(|direct| direct.username.as_deref())
    }

    /// Computes the local filesystem path mapped from `url` under this cache's location.
    pub fn local_file(&self, url: &str, user: Option<&str>) -> Result<PathBuf, ArtifactError> {
        local_file(
            url,
            &self.location,
            user,
            self.local_artifacts_should_be_cached,
        )
    }

    async fn resolve_direct_credentials(&self) -> Result<Vec<DirectCredentials>, ArtifactError> {
        if let Some(cached) = self
            .resolved_credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return Ok(cached.clone());
        }

        let has_file_creds = self
            .credentials
            .iter()
            .any(|c| matches!(c, Credentials::File(_)));
        let resolved = if has_file_creds {
            let creds = self.credentials.clone();
            tokio::task::spawn_blocking(move || {
                let mut out = Vec::new();
                for c in &creds {
                    out.extend(c.resolve()?);
                }
                Ok::<Vec<DirectCredentials>, ArtifactError>(out)
            })
            .await
            .map_err(|err| {
                ArtifactError::download_error(format!(
                    "credentials resolution task panicked or was cancelled: {err}"
                ))
            })??
        } else {
            let mut out = Vec::new();
            for c in &self.credentials {
                out.extend(c.resolve()?);
            }
            out
        };

        *self
            .resolved_credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(resolved.clone());
        Ok(resolved)
    }

    fn with_resolved_artifact_auth(
        &self,
        artifact: &Artifact,
        all_creds: &[DirectCredentials],
    ) -> Artifact {
        if artifact.authentication.is_some() {
            return artifact.clone();
        }
        let auth_opt = all_creds
            .iter()
            .find(|c| c.auto_matches(&artifact.url, None))
            .map(DirectCredentials::to_authentication);
        let mut updated = artifact.clone();
        updated.authentication = auth_opt;
        updated
    }

    fn effective_checksums(&self) -> Vec<Option<String>> {
        if self.checksums.is_empty() {
            vec![None]
        } else {
            self.checksums
                .iter()
                .map(|entry| entry.as_ref().map(|alg| alg.as_str().to_owned()))
                .collect()
        }
    }

    fn actual_checksums(&self) -> Vec<String> {
        let mut out = Vec::new();
        for entry in self.effective_checksums().into_iter().flatten() {
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
        out
    }

    fn effective_user_agent(&self) -> &str {
        self.user_agent
            .as_deref()
            .unwrap_or(DETERMINISTIC_USER_AGENT)
    }

    fn is_in_cache_dir(&self, path: &Path) -> bool {
        let cache_canon = canonicalize_best_effort(&self.location);
        let file_canon = canonicalize_best_effort(path);
        file_canon.starts_with(&cache_canon)
    }

    async fn remove_files_and_aux_async(
        path: PathBuf,
        extra: Option<PathBuf>,
    ) -> Result<(), ArtifactError> {
        tokio::task::spawn_blocking(move || {
            let _ = fs::remove_file(&path);
            if let Some(extra_path) = extra {
                let _ = fs::remove_file(&extra_path);
            }
            let _ = clear_auxiliary_files(&path);
        })
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!("cleanup task panicked or was cancelled: {err}"))
        })
    }

    async fn remove_file_async(path: PathBuf) {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = fs::remove_file(&path);
        })
        .await;
    }

    async fn write_error_file_async(err_path: PathBuf, now_millis: u64) {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = write_no_follow(&err_path, &[]);
            set_mtime_millis(&err_path, now_millis);
        })
        .await;
    }

    /// Ensures `artifact` is present in the cache according to configured policies and checksums.
    pub async fn file(&self, artifact: &Artifact) -> Result<PathBuf, ArtifactError> {
        self.file_with_checks(artifact, None).await
    }

    /// Ensures `artifact` is present in the cache and optionally verifies `expected_checksum`.
    pub async fn file_with_checks(
        &self,
        artifact: &Artifact,
        expected_checksum: Option<&ExpectedChecksum>,
    ) -> Result<PathBuf, ArtifactError> {
        self.logger.check_initialized();

        let all_creds = self.resolve_direct_credentials().await?;
        let artifact0 = self.with_resolved_artifact_auth(artifact, &all_creds);

        let path = self
            .file_policies_download(&artifact0, &all_creds, self.retry.count)
            .await?;

        let Some(exp) = expected_checksum else {
            return Ok(path);
        };

        let norm_alg = exp.algorithm.as_str();
        let got_bytes = self.persisted_digest_async(norm_alg, &path).await?;
        let got_hex = digest_hex(&got_bytes);
        let exp_hex = exp.normalized_value();
        if got_hex == exp_hex {
            return Ok(path);
        }

        if self.is_in_cache_dir(&path) && self.allows_download_for(&artifact0) {
            let err = ArtifactError::UnexpectedChecksum {
                sum_type: norm_alg.to_owned(),
                got: got_hex,
                expected: exp_hex.clone(),
                file: path.display().to_string(),
            };
            Self::remove_files_and_aux_async(path.clone(), None).await?;
            self.logger
                .removed_corrupt_file(&artifact0.url, Some(&err.to_string()));

            let retry_path = self
                .file_per_policy_internal(
                    &artifact0,
                    CachePolicy::ForceDownload,
                    &all_creds,
                    self.retry.count,
                )
                .await?;
            let retry_bytes = self.persisted_digest_async(norm_alg, &retry_path).await?;
            let retry_hex = digest_hex(&retry_bytes);
            if retry_hex == exp_hex {
                return Ok(retry_path);
            }
            return Err(ArtifactError::UnexpectedChecksum {
                sum_type: norm_alg.to_owned(),
                got: retry_hex,
                expected: exp_hex,
                file: retry_path.display().to_string(),
            });
        }

        Err(ArtifactError::UnexpectedChecksum {
            sum_type: norm_alg.to_owned(),
            got: got_hex,
            expected: exp_hex,
            file: path.display().to_string(),
        })
    }

    /// Resolves `artifact` using a single explicit [`CachePolicy`].
    pub async fn file_per_policy(
        &self,
        artifact: &Artifact,
        policy: CachePolicy,
    ) -> Result<PathBuf, ArtifactError> {
        self.logger.check_initialized();
        let all_creds = self.resolve_direct_credentials().await?;
        let artifact0 = self.with_resolved_artifact_auth(artifact, &all_creds);
        self.file_per_policy_internal(&artifact0, policy, &all_creds, self.retry.count)
            .await
    }

    fn allows_download_for(&self, artifact: &Artifact) -> bool {
        self.cache_policies
            .iter()
            .any(|&p| p.allows_download() && (!artifact.changing || p.accepts_changing_artifacts()))
    }

    async fn persisted_digest_async(
        &self,
        sum_type: &str,
        path: &Path,
    ) -> Result<Vec<u8>, ArtifactError> {
        let cache_dir = self.location.clone();
        let sum_type = sum_type.to_owned();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || persisted_digest(&cache_dir, &sum_type, &path))
            .await
            .map_err(|err| {
                ArtifactError::download_error(format!(
                    "checksum digest task panicked or was cancelled: {err}"
                ))
            })?
    }

    async fn file_policies_download(
        &self,
        artifact: &Artifact,
        all_creds: &[DirectCredentials],
        retry: usize,
    ) -> Result<PathBuf, ArtifactError> {
        let mut last_err: Option<ArtifactError> = None;
        for &policy in &self.cache_policies {
            match self
                .file_per_policy_internal(artifact, policy, all_creds, retry)
                .await
            {
                Ok(p) => return Ok(p),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            ArtifactError::download_error(format!(
                "No cache policies configured for {}",
                diagnostic_location(&artifact.url)
            ))
        }))
    }

    async fn file_per_policy_internal(
        &self,
        artifact: &Artifact,
        policy: CachePolicy,
        all_creds: &[DirectCredentials],
        max_checksum_retries: usize,
    ) -> Result<PathBuf, ArtifactError> {
        let mut rem_retries = max_checksum_retries;
        loop {
            match self.file_per_policy_once(artifact, policy, all_creds).await {
                Ok((path, None)) => return Ok(path),
                Ok((path, Some(sum_type))) => {
                    match self.validate_checksum(artifact, &sum_type, &path).await {
                        Ok(()) => return Ok(path),
                        Err(ArtifactError::WrongChecksum {
                            sum_type: st,
                            got,
                            expected,
                            file,
                            sum_file,
                        }) => {
                            let err = ArtifactError::WrongChecksum {
                                sum_type: st,
                                got,
                                expected,
                                file: file.clone(),
                                sum_file: sum_file.clone(),
                            };
                            let sum_path = PathBuf::from(&sum_file);
                            let in_cache =
                                self.is_in_cache_dir(&path) && self.is_in_cache_dir(&sum_path);
                            if rem_retries == 0 || !in_cache || !policy.allows_download() {
                                return Err(err);
                            }
                            Self::remove_files_and_aux_async(path.clone(), Some(sum_path)).await?;
                            self.logger
                                .removed_corrupt_file(&artifact.url, Some(&err.to_string()));
                            rem_retries -= 1;
                        }
                        Err(err @ ArtifactError::ChecksumNotFound { .. }) => {
                            if rem_retries == 0 {
                                return Err(err);
                            }
                            rem_retries -= 1;
                        }
                        Err(other) => return Err(other),
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn file_per_policy_once(
        &self,
        artifact: &Artifact,
        policy: CachePolicy,
        all_creds: &[DirectCredentials],
    ) -> Result<(PathBuf, Option<String>), ArtifactError> {
        let main_file = self
            .download_url(artifact, &artifact.url, policy, true, all_creds)
            .await?;

        let actual_sums = self.actual_checksums();
        let mut sum_results: BTreeMap<String, Result<PathBuf, ArtifactError>> = BTreeMap::new();

        for sum_type in &actual_sums {
            let aux = auxiliary_file(&main_file, sum_type);
            if aux.exists() {
                sum_results.insert(sum_type.clone(), Ok(aux));
            } else if let Some(sum_url) = artifact.checksum_urls.get(sum_type) {
                let res = self
                    .download_url(artifact, sum_url, policy, false, all_creds)
                    .await;
                sum_results.insert(sum_type.clone(), res);
            }
        }

        let effective = self.effective_checksums();
        let mut selected: Option<Option<String>> = None;
        let mut errors = Vec::new();

        for item in &effective {
            match item {
                None => {
                    if selected.is_none() {
                        selected = Some(None);
                    }
                }
                Some(c) => match sum_results.get(c) {
                    Some(Ok(_)) => {
                        if selected.is_none() {
                            selected = Some(Some(c.clone()));
                        }
                    }
                    Some(Err(e)) => {
                        errors.push((c.clone(), e.clone()));
                    }
                    None => {
                        let fallback_url = format!(
                            "{}.{}",
                            diagnostic_location(&artifact.url),
                            c.to_ascii_lowercase().replace('-', "")
                        );
                        errors.push((
                            c.clone(),
                            ArtifactError::ChecksumNotFound {
                                sum_type: c.clone(),
                                file: fallback_url,
                            },
                        ));
                    }
                },
            }
        }

        match selected {
            Some(sum_opt) => Ok((main_file, sum_opt)),
            None => Err(ArtifactError::ChecksumErrors { errors }),
        }
    }

    async fn validate_checksum(
        &self,
        artifact: &Artifact,
        sum_type: &str,
        local_file_path: &Path,
    ) -> Result<(), ArtifactError> {
        let aux = auxiliary_file(local_file_path, sum_type);
        let downloaded_sum = artifact.checksum_urls.get(sum_type).and_then(|url| {
            self.local_file(
                url,
                artifact
                    .authentication
                    .as_ref()
                    .and_then(|a| a.user.as_deref()),
            )
            .ok()
        });

        let cache_dir = self.location.clone();
        let sum_type = sum_type.to_owned();
        let local_file_path = local_file_path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let sum_file = if aux.exists() {
                Some(aux)
            } else {
                downloaded_sum.filter(|p| p.exists())
            };

            let Some(sum_file) = sum_file else {
                return Err(ArtifactError::ChecksumNotFound {
                    sum_type,
                    file: local_file_path.display().to_string(),
                });
            };

            let raw_bytes = fs::read(&sum_file)?;
            let Some(expected_bytes) = parse_raw_checksum(&raw_bytes) else {
                return Err(ArtifactError::ChecksumFormatError {
                    sum_type,
                    file: sum_file.display().to_string(),
                });
            };

            let calculated_bytes = persisted_digest(&cache_dir, &sum_type, &local_file_path)?;
            if expected_bytes == calculated_bytes {
                Ok(())
            } else {
                Err(ArtifactError::WrongChecksum {
                    sum_type,
                    got: digest_hex(&calculated_bytes),
                    expected: digest_hex(&expected_bytes),
                    file: local_file_path.display().to_string(),
                    sum_file: sum_file.display().to_string(),
                })
            }
        })
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!(
                "checksum validation task panicked or was cancelled: {err}"
            ))
        })?
    }

    fn effective_policy(artifact: &Artifact, policy: CachePolicy) -> CachePolicy {
        match policy.accept_changing() {
            CachePolicy::UpdateChanging if !artifact.changing => CachePolicy::FetchMissing,
            CachePolicy::LocalUpdateChanging | CachePolicy::LocalOnlyIfValid
                if !artifact.changing && !artifact.extra.contains_key("check") =>
            {
                CachePolicy::LocalOnly
            }
            other => other,
        }
    }

    fn metadata_reference_file(&self, artifact: &Artifact) -> Option<PathBuf> {
        artifact.extra.get("metadata").and_then(|meta_art| {
            self.local_file(
                &meta_art.url,
                meta_art
                    .authentication
                    .as_ref()
                    .and_then(|a| a.user.as_deref()),
            )
            .ok()
        })
    }

    fn resolve_side_artifact_check(
        &self,
        artifact: &Artifact,
    ) -> Option<(String, Result<PathBuf, ArtifactError>)> {
        artifact.extra.get("check").map(|to_check| {
            let to_check_file = self.local_file(
                &to_check.url,
                to_check
                    .authentication
                    .as_ref()
                    .and_then(|a| a.user.as_deref()),
            );
            (to_check.url.clone(), to_check_file)
        })
    }

    fn should_download_second_check(&self, file: &Path) -> bool {
        !file.exists() || is_ttl_expired_sync(file, self.ttl, self.clock.now_millis())
    }

    async fn check_fetch_missing_local(
        &self,
        artifact: &Artifact,
        file: &Path,
        url: &str,
    ) -> Result<bool, ArtifactError> {
        let file_owned = file.to_path_buf();
        let url_owned = url.to_owned();
        let ref_file = self.metadata_reference_file(artifact);
        let cache_errors = artifact.changing || artifact.extra.contains_key("cache-errors");
        let check_side = self.resolve_side_artifact_check(artifact);
        let ttl = self.ttl;
        let now_millis = self.clock.now_millis();

        tokio::task::spawn_blocking(move || -> Result<bool, ArtifactError> {
            check_side_artifact_sync(&url_owned, check_side)?;
            check_error_file_sync(
                &file_owned,
                &url_owned,
                ref_file.as_deref(),
                cache_errors,
                ttl,
                now_millis,
            )?;
            Ok(file_owned.exists())
        })
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!(
                "local fetch-missing check task panicked or was cancelled: {err}"
            ))
        })?
    }

    async fn should_download(
        &self,
        artifact: &Artifact,
        file: &Path,
        url: &str,
        check_remote: bool,
        all_creds: &[DirectCredentials],
    ) -> Result<bool, ArtifactError> {
        enum LocalCheck {
            Ready(bool),
            NeedRemoteHead { file_last_mod: Option<u64> },
        }

        let file_owned = file.to_path_buf();
        let url_owned = url.to_owned();
        let ref_file = self.metadata_reference_file(artifact);
        let cache_errors = artifact.changing || artifact.extra.contains_key("cache-errors");
        let check_side = self.resolve_side_artifact_check(artifact);
        let ttl = self.ttl;
        let now_millis = self.clock.now_millis();

        let local_check =
            tokio::task::spawn_blocking(move || -> Result<LocalCheck, ArtifactError> {
                check_error_file_sync(
                    &file_owned,
                    &url_owned,
                    ref_file.as_deref(),
                    cache_errors,
                    ttl,
                    now_millis,
                )?;
                check_side_artifact_sync(&url_owned, check_side)?;

                if !file_owned.exists() {
                    return Ok(LocalCheck::Ready(true));
                }
                if !is_ttl_expired_sync(&file_owned, ttl, now_millis) {
                    return Ok(LocalCheck::Ready(false));
                }
                if !check_remote {
                    return Ok(LocalCheck::Ready(true));
                }
                Ok(LocalCheck::NeedRemoteHead {
                    file_last_mod: file_mtime_millis(&file_owned),
                })
            })
            .await
            .map_err(|err| {
                ArtifactError::download_error(format!(
                    "local cache check task panicked or was cancelled: {err}"
                ))
            })??;

        let file_last_mod = match local_check {
            LocalCheck::Ready(b) => return Ok(b),
            LocalCheck::NeedRemoteHead { file_last_mod } => file_last_mod,
        };

        let remote_last_mod = self
            .head_last_modified(artifact, url, HeadPurpose::Update(file_last_mod), all_creds)
            .await?;

        let needs_download = match (file_last_mod, remote_last_mod) {
            (Some(local_ts), Some(remote_ts)) => local_ts < remote_ts,
            _ => true,
        };

        if !needs_download {
            write_checked_file_async(
                file.to_path_buf(),
                url.to_owned(),
                self.clock.now_millis(),
                false,
            )
            .await?;
        }
        Ok(needs_download)
    }

    fn build_http_request_config<'a>(
        &'a self,
        client: &'a Client,
        url: &'a str,
        method: Method,
        artifact: &Artifact,
        all_creds: &'a [DirectCredentials],
        user_agent: &'a str,
    ) -> HttpRequestConfig<'a> {
        HttpRequestConfig {
            client,
            url,
            method,
            initial_auth: artifact.authentication.clone(),
            auto_credentials: all_creds,
            auth_realm: self.auth_realm.as_deref(),
            already_downloaded: 0,
            follow_http_to_https: self.follow_http_to_https_redirections,
            follow_https_to_http: self.follow_https_to_http_redirections,
            max_redirections: self.max_redirections,
            user_agent,
        }
    }

    async fn retry_or_fail(
        &self,
        url: &str,
        err: ArtifactError,
        state: &mut RetryState,
    ) -> Result<(), ArtifactError> {
        match err {
            e @ ArtifactError::RetryableHttpError { .. } => {
                self.wait_for_throttle(
                    url,
                    &mut state.throttle_deadline,
                    &mut state.attempts,
                    &mut state.http_delay,
                    e,
                )
                .await
            }
            e @ (ArtifactError::RequestTimeout { .. }
            | ArtifactError::InternalServerError { .. }) => {
                let retryable = match &e {
                    ArtifactError::RequestTimeout { .. } => true,
                    ArtifactError::InternalServerError { response_code, .. } => {
                        is_retryable_status(*response_code)
                    }
                    _ => false,
                };
                if !retryable || state.attempts >= self.retry.count {
                    return Err(e);
                }
                state.attempts += 1;
                let delay = match &e {
                    ArtifactError::RequestTimeout { retry_after, .. }
                    | ArtifactError::InternalServerError { retry_after, .. } => retry_after
                        .map(|ra| cap_duration(ra, self.retry.max_http_retry_after))
                        .unwrap_or(state.http_delay),
                    _ => state.http_delay,
                };
                self.sleep_within_deadline(&mut state.throttle_deadline, delay, e)
                    .await?;
                state.http_delay = cap_duration(
                    scale_duration(state.http_delay, self.retry.backoff_multiplier),
                    self.retry.http_backoff_max_delay,
                );
                Ok(())
            }
            e @ (ArtifactError::DownloadError {
                retryable: true, ..
            }
            | ArtifactError::Io {
                retryable: true, ..
            }) => {
                if state.attempts >= self.retry.count {
                    return Err(e);
                }
                state.attempts += 1;
                tokio::time::sleep(state.fail_delay).await;
                state.fail_delay = cap_duration(
                    scale_duration(state.fail_delay, self.retry.backoff_multiplier),
                    self.retry.backoff_max_delay,
                );
                Ok(())
            }
            other => Err(other),
        }
    }

    async fn head_last_modified(
        &self,
        artifact: &Artifact,
        url: &str,
        purpose: HeadPurpose,
        all_creds: &[DirectCredentials],
    ) -> Result<Option<u64>, ArtifactError> {
        let current_last_mod = match purpose {
            HeadPurpose::Update(local) => local,
            HeadPurpose::Evidence => None,
        };
        if url.starts_with("file:/") {
            let src = file_url_to_path(url)?;
            return Ok(file_mtime_millis(&src));
        }

        let mut retry_state = RetryState::new(&self.retry);

        loop {
            let outcome: Result<Option<u64>, ArtifactError> = async {
                match self.host_throttle.check(url) {
                    HoldOff::Clear => {}
                    HoldOff::Wait(left) | HoldOff::TooLong(left) => {
                        return Err(held_off_error(url, left));
                    }
                }
                let _permit = self
                    .semaphore
                    .acquire()
                    .await
                    .map_err(|_| ArtifactError::download_error("Cache semaphore closed"))?;

                self.logger.checking_updates(url, current_last_mod);
                let ua = self.effective_user_agent();
                let client = self.http_client().await?;
                let res = send_with_redirects_and_auth(self.build_http_request_config(
                    &client,
                    url,
                    Method::HEAD,
                    artifact,
                    all_creds,
                    ua,
                ))
                .await;

                match res {
                    Ok(prep) => {
                        let status = prep.response.status().as_u16();
                        let retry_after =
                            extract_retry_after(prep.response.headers(), self.clock.now_millis());
                        match status {
                            429 => {
                                if let Some(delay) =
                                    self.host_throttle.record_rate_limit(url, retry_after)
                                {
                                    self.logger.rate_limited(url, delay);
                                }
                                self.logger
                                    .checking_updates_result(url, current_last_mod, None);
                                Err(ArtifactError::RetryableHttpError {
                                    url: diagnostic_location(url),
                                    response_code: 429,
                                    retry_after,
                                })
                            }
                            408 => {
                                self.logger
                                    .checking_updates_result(url, current_last_mod, None);
                                Err(ArtifactError::RequestTimeout {
                                    url: diagnostic_location(url),
                                    retry_after,
                                })
                            }
                            code if (500..600).contains(&code) && is_retryable_status(code) => {
                                self.logger
                                    .checking_updates_result(url, current_last_mod, None);
                                Err(ArtifactError::InternalServerError {
                                    url: diagnostic_location(url),
                                    response_code: code,
                                    retry_after,
                                })
                            }
                            203 if self.reject_non_authoritative_responses => {
                                self.logger
                                    .checking_updates_result(url, current_last_mod, None);
                                Err(ArtifactError::NonAuthoritative {
                                    url: diagnostic_location(url),
                                })
                            }
                            _ if prep.response.status().is_success() => {
                                self.host_throttle.record_success(url);
                                let remote_ts = extract_last_modified(prep.response.headers());
                                self.logger.checking_updates_result(
                                    url,
                                    current_last_mod,
                                    remote_ts,
                                );
                                Ok(remote_ts)
                            }
                            _ => {
                                self.logger
                                    .checking_updates_result(url, current_last_mod, None);
                                // Coursier refresh treats an inconclusive HEAD as a
                                // reason to GET. An explicit probe has no GET fallback.
                                match purpose {
                                    HeadPurpose::Update(_) => Ok(None),
                                    HeadPurpose::Evidence => match status {
                                        405 | 501 => Ok(None),
                                        404 | 410 => Err(ArtifactError::NotFound {
                                            file: diagnostic_location(url),
                                            permanent: Some(true),
                                            http_status: Some(status),
                                        }),
                                        401 => Err(ArtifactError::Unauthorized {
                                            file: diagnostic_location(url),
                                            realm: None,
                                        }),
                                        403 => Err(ArtifactError::Forbidden {
                                            file: diagnostic_location(url),
                                        }),
                                        _ => Err(ArtifactError::HttpError {
                                            url: diagnostic_location(url),
                                            response_code: status,
                                            reason: prep
                                                .response
                                                .status()
                                                .canonical_reason()
                                                .unwrap_or("unexpected HTTP status")
                                                .into(),
                                        }),
                                    },
                                }
                            }
                        }
                    }
                    Err(e) => {
                        self.logger
                            .checking_updates_result(url, current_last_mod, None);
                        Err(e)
                    }
                }
            }
            .await;

            match outcome {
                Ok(v) => return Ok(v),
                Err(e) => self.retry_or_fail(url, e, &mut retry_state).await?,
            }
        }
    }

    async fn wait_for_throttle(
        &self,
        url: &str,
        throttle_deadline: &mut Option<Instant>,
        attempts: &mut usize,
        http_delay: &mut Duration,
        err: ArtifactError,
    ) -> Result<(), ArtifactError> {
        let retry_after = match &err {
            ArtifactError::RetryableHttpError { retry_after, .. } => *retry_after,
            _ => None,
        };

        let delay = match (self.host_throttle.enabled(), self.host_throttle.check(url)) {
            (true, HoldOff::TooLong(_)) => return Err(err),
            (true, HoldOff::Wait(d)) => d,
            (false, _) | (true, HoldOff::Clear) => {
                if *attempts >= self.retry.count {
                    return Err(err);
                }
                *attempts += 1;
                let fallback = retry_after
                    .map(|ra| cap_duration(ra, self.retry.max_http_retry_after))
                    .unwrap_or(*http_delay);
                *http_delay = cap_duration(
                    scale_duration(*http_delay, self.retry.backoff_multiplier),
                    self.retry.http_backoff_max_delay,
                );
                fallback
            }
        };

        self.sleep_within_deadline(throttle_deadline, delay, err)
            .await
    }

    async fn sleep_within_deadline(
        &self,
        throttle_deadline: &mut Option<Instant>,
        delay: Duration,
        err: ArtifactError,
    ) -> Result<(), ArtifactError> {
        let now = Instant::now();
        let budget = self
            .retry
            .max_throttle_wait
            .unwrap_or(Duration::from_secs(3600));
        let deadline = *throttle_deadline.get_or_insert_with(|| {
            now.checked_add(budget)
                .or_else(|| now.checked_add(Duration::from_secs(3600)))
                .unwrap_or(now)
        });
        match now.checked_add(delay) {
            Some(wake_at) if wake_at <= deadline => {
                tokio::time::sleep(delay).await;
                Ok(())
            }
            _ => Err(err),
        }
    }

    async fn head_content_length(
        &self,
        artifact: &Artifact,
        url: &str,
        all_creds: &[DirectCredentials],
    ) -> Option<u64> {
        if !matches!(self.host_throttle.check(url), HoldOff::Clear) {
            return None;
        }
        let _permit = self.semaphore.acquire().await.ok()?;
        let client = self.http_client().await.ok()?;
        self.logger.getting_length(url);
        let ua = self.effective_user_agent();
        let res = send_with_redirects_and_auth(self.build_http_request_config(
            &client,
            url,
            Method::HEAD,
            artifact,
            all_creds,
            ua,
        ))
        .await;

        let len = match res {
            Ok(prep) if prep.response.status() == StatusCode::TOO_MANY_REQUESTS => {
                let ra = extract_retry_after(prep.response.headers(), self.clock.now_millis());
                if let Some(delay) = self.host_throttle.record_rate_limit(url, ra) {
                    self.logger.rate_limited(url, delay);
                }
                None
            }
            Ok(prep) if prep.response.status().is_success() => {
                self.host_throttle.record_success(url);
                let is_gzip = prep
                    .response
                    .headers()
                    .get(CONTENT_ENCODING)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("gzip"));
                if is_gzip {
                    None
                } else {
                    prep.response
                        .headers()
                        .get(CONTENT_LENGTH)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok())
                }
            }
            _ => None,
        };
        self.logger.getting_length_result(url, len);
        len
    }

    async fn download_url(
        &self,
        artifact: &Artifact,
        url: &str,
        policy: CachePolicy,
        keep_header_checksums: bool,
        all_creds: &[DirectCredentials],
    ) -> Result<PathBuf, ArtifactError> {
        if artifact.changing && !policy.accepts_changing_artifacts() {
            return Err(ArtifactError::ForbiddenChangingArtifact {
                url: diagnostic_location(url),
            });
        }

        self.logger.checking_artifact(url, artifact);
        let file = self.local_file(
            url,
            artifact
                .authentication
                .as_ref()
                .and_then(|a| a.user.as_deref()),
        )?;

        if url.starts_with("file:/") && !self.local_artifacts_should_be_cached {
            return if file.exists() {
                self.logger.found_locally(url);
                Ok(file)
            } else {
                Err(ArtifactError::NotFound {
                    file: file.display().to_string(),
                    permanent: None,
                    http_status: None,
                })
            };
        }

        let effective = Self::effective_policy(artifact, policy);
        match effective {
            CachePolicy::LocalOnly => {
                if file.exists() {
                    self.logger.found_locally(url);
                    Ok(file)
                } else {
                    Err(ArtifactError::OfflineMiss {
                        file: diagnostic_location(url),
                    })
                }
            }
            CachePolicy::LocalOnlyIfValid => {
                if !file.exists() {
                    return Err(ArtifactError::OfflineMiss {
                        file: diagnostic_location(url),
                    });
                }
                let needs_update = self
                    .should_download(artifact, &file, url, false, all_creds)
                    .await?;
                if needs_update {
                    Err(ArtifactError::FileTooOldOrNotFound {
                        file: file.display().to_string(),
                    })
                } else {
                    self.logger.found_locally(url);
                    Ok(file)
                }
            }
            CachePolicy::LocalUpdateChanging | CachePolicy::LocalUpdate => {
                if !file.exists() {
                    return Err(ArtifactError::OfflineMiss {
                        file: diagnostic_location(url),
                    });
                }
                let needs_update = self
                    .should_download(artifact, &file, url, true, all_creds)
                    .await?;
                if needs_update {
                    self.remote_keep_errors(
                        artifact,
                        &file,
                        url,
                        keep_header_checksums,
                        all_creds,
                        |p| self.should_download_second_check(p),
                    )
                    .await?;
                } else {
                    self.logger.found_locally(url);
                }
                Ok(file)
            }
            CachePolicy::UpdateChanging | CachePolicy::Update => {
                let needs_update = self
                    .should_download(artifact, &file, url, true, all_creds)
                    .await?;
                if needs_update {
                    self.remote_keep_errors(
                        artifact,
                        &file,
                        url,
                        keep_header_checksums,
                        all_creds,
                        |p| self.should_download_second_check(p),
                    )
                    .await?;
                } else {
                    self.logger.found_locally(url);
                }
                Ok(file)
            }
            CachePolicy::FetchMissing => {
                if self.check_fetch_missing_local(artifact, &file, url).await? {
                    self.logger.found_locally(url);
                } else {
                    self.remote_keep_errors(
                        artifact,
                        &file,
                        url,
                        keep_header_checksums,
                        all_creds,
                        |p| !p.exists(),
                    )
                    .await?;
                }
                Ok(file)
            }
            CachePolicy::ForceDownload => {
                self.remote_keep_errors(
                    artifact,
                    &file,
                    url,
                    keep_header_checksums,
                    all_creds,
                    |_| true,
                )
                .await?;
                Ok(file)
            }
            CachePolicy::NoChangingLocalOnly
            | CachePolicy::NoChangingLocalUpdate
            | CachePolicy::NoChangingFetchMissing
            | CachePolicy::NoChangingForceDownload => {
                unreachable!("effective_policy maps NoChanging* via accept_changing")
            }
        }
    }

    async fn remote_keep_errors(
        &self,
        artifact: &Artifact,
        file: &Path,
        url: &str,
        keep_header_checksums: bool,
        all_creds: &[DirectCredentials],
        proceed: impl Fn(&Path) -> bool,
    ) -> Result<(), ArtifactError> {
        let ref_file = self.metadata_reference_file(artifact);
        let cache_errors0 = artifact.changing
            || artifact.extra.contains_key("cache-errors")
            || ref_file.as_deref().is_some_and(Path::exists);
        let err_path = error_file(file);

        let res = self
            .remote_download(
                artifact,
                file,
                url,
                keep_header_checksums,
                all_creds,
                proceed,
            )
            .await;

        match res {
            Ok(()) => {
                Self::remove_file_async(err_path).await;
                Ok(())
            }
            Err(ArtifactError::NotFound {
                file: nf_file,
                permanent: Some(true),
                http_status,
            }) => {
                if cache_errors0 {
                    Self::write_error_file_async(err_path, self.clock.now_millis()).await;
                }
                Err(ArtifactError::NotFound {
                    file: nf_file,
                    permanent: Some(true),
                    http_status,
                })
            }
            Err(err @ (ArtifactError::DownloadError { .. } | ArtifactError::Io { .. })) => {
                if ref_file.as_deref().is_some_and(Path::exists) && err_path.exists() {
                    Err(ArtifactError::NotFound {
                        file: diagnostic_location(url),
                        permanent: Some(true),
                        http_status: None,
                    })
                } else {
                    Self::remove_file_async(err_path).await;
                    Err(err)
                }
            }
            Err(other) => {
                Self::remove_file_async(err_path).await;
                Err(other)
            }
        }
    }

    fn advance_poll_delay(&self, current: Duration) -> Duration {
        cap_duration(
            scale_duration(current, self.retry.backoff_multiplier),
            self.retry.poll_max_delay,
        )
    }

    async fn record_local_watched_length(
        &self,
        file: &Path,
        url: &str,
        watched_length: &mut Option<Option<u64>>,
    ) {
        if watched_length.is_none() {
            let tmp = temporary_file(file);
            if let Ok(bytes) = tokio::fs::read(length_file(&tmp)).await
                && let Ok(arr) = <[u8; 8]>::try_from(bytes)
            {
                let total = u64::from_be_bytes(arr);
                *watched_length = Some(Some(total));
                let cur = tokio::fs::metadata(&tmp).await.map_or(0, |m| m.len());
                self.logger.download_length(url, total, cur, true);
            }
        }
    }

    fn download_params<'a>(
        &'a self,
        client: &'a Client,
        artifact: &Artifact,
        file: &'a Path,
        url: &'a str,
        keep_header_checksums: bool,
        all_creds: &'a [DirectCredentials],
    ) -> DownloadParams<'a> {
        DownloadParams {
            cache_dir: &self.location,
            file,
            url,
            keep_header_checksums,
            reject_non_authoritative: self.reject_non_authoritative_responses,
            initial_auth: artifact.authentication.clone(),
            auto_credentials: all_creds,
            auth_realm: self.auth_realm.as_deref(),
            follow_http_to_https: self.follow_http_to_https_redirections,
            follow_https_to_http: self.follow_https_to_http_redirections,
            max_redirections: self.max_redirections,
            user_agent: self.effective_user_agent(),
            client,
            clock: &self.clock,
            host_throttle: &self.host_throttle,
            logger: &self.logger,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal owner-download coordinator passing borrowable state"
    )]
    async fn remote_download_as_owner(
        &self,
        artifact: &Artifact,
        file: &Path,
        url: &str,
        keep_header_checksums: bool,
        all_creds: &[DirectCredentials],
        proceed: &impl Fn(&Path) -> bool,
        mut in_flight_guard: InFlightGuard,
    ) -> Option<Result<(), ArtifactError>> {
        if !proceed(file) && file.exists() {
            in_flight_guard.mark_succeeded();
            return Some(Ok(()));
        }
        let lock_guard =
            match try_acquire_file_lock_async(self.location.clone(), file.to_path_buf()).await {
                Ok(Some(guard)) => guard,
                Ok(None) => return None,
                Err(e) => return Some(Err(e)),
            };
        if !proceed(file) && file.exists() {
            in_flight_guard.mark_succeeded();
            lock_guard.release().await;
            return Some(Ok(()));
        }

        let dl_res = async {
            let permit = self
                .semaphore
                .acquire()
                .await
                .map_err(|_| ArtifactError::download_error("Cache semaphore closed"))?;
            let client = self.http_client().await?;
            let dl = do_download(self.download_params(
                &client,
                artifact,
                file,
                url,
                keep_header_checksums,
                all_creds,
            ))
            .await;
            drop(permit);
            dl
        }
        .await;

        match &dl_res {
            Ok(()) => in_flight_guard.mark_succeeded(),
            Err(err) if is_permanent_download_failure(err) => {
                in_flight_guard.mark_failed(err.clone());
            }
            Err(_) => {}
        }
        lock_guard.release().await;
        drop(in_flight_guard);
        Some(dl_res)
    }

    async fn wait_for_in_flight(
        &self,
        waiter: Arc<InFlightWaiter>,
        file: &Path,
        url: &str,
        watched_length: &mut Option<Option<u64>>,
        poll_delay: &mut Duration,
    ) -> Option<Result<(), ArtifactError>> {
        let outcome = if let Some(existing) = waiter.outcome() {
            existing
        } else {
            self.record_local_watched_length(file, url, watched_length)
                .await;
            loop {
                if let Some(done) = waiter.outcome() {
                    break done;
                }
                tokio::select! {
                    done = waiter.wait_for_outcome() => break done,
                    () = tokio::time::sleep(*poll_delay) => {
                        self.record_local_watched_length(file, url, watched_length).await;
                        let cur = tokio::fs::metadata(temporary_file(file)).await.map_or(0, |m| m.len());
                        self.logger.download_progress(url, cur);
                        *poll_delay = self.advance_poll_delay(*poll_delay);
                    }
                }
            }
        };
        match outcome {
            InFlightOutcome::Succeeded if file.exists() => {
                if let Some(expected_len) = watched_length.flatten() {
                    self.logger.download_progress(url, expected_len);
                }
                Some(Ok(()))
            }
            InFlightOutcome::Failed(Some(err)) => Some(Err(err)),
            InFlightOutcome::LastModified(_)
            | InFlightOutcome::Succeeded
            | InFlightOutcome::Failed(None) => {
                *poll_delay = self.advance_poll_delay(*poll_delay);
                None
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal external-lock watcher helper"
    )]
    async fn wait_for_external_lock(
        &self,
        artifact: &Artifact,
        file: &Path,
        url: &str,
        all_creds: &[DirectCredentials],
        proceed: &impl Fn(&Path) -> bool,
        watched_length: &mut Option<Option<u64>>,
        poll_delay: &mut Duration,
    ) -> Option<Result<(), ArtifactError>> {
        if watched_length.is_none() {
            let len = self.head_content_length(artifact, url, all_creds).await;
            *watched_length = Some(len);
            if let Some(total) = len {
                let cur = tokio::fs::metadata(temporary_file(file))
                    .await
                    .map_or(0, |m| m.len());
                self.logger.download_length(url, total, cur, true);
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let cur = tokio::fs::metadata(temporary_file(file))
            .await
            .map_or(0, |m| m.len());
        self.logger.download_progress(url, cur);
        tokio::time::sleep(*poll_delay).await;

        if !proceed(file) && file.exists() {
            return Some(match watched_length.flatten() {
                Some(expected_len) => {
                    let actual_len = tokio::fs::metadata(file).await.map_or(0, |m| m.len());
                    if actual_len == expected_len {
                        self.logger.download_progress(url, expected_len);
                        Ok(())
                    } else {
                        Err(ArtifactError::WrongLength {
                            got: actual_len,
                            expected: expected_len,
                            file: file.display().to_string(),
                        })
                    }
                }
                None => Ok(()),
            });
        }
        *poll_delay = self.advance_poll_delay(*poll_delay);
        None
    }

    async fn remote_download(
        &self,
        artifact: &Artifact,
        file: &Path,
        url: &str,
        keep_header_checksums: bool,
        all_creds: &[DirectCredentials],
        proceed: impl Fn(&Path) -> bool,
    ) -> Result<(), ArtifactError> {
        self.logger.downloading_artifact(url, artifact);

        let mut retry_state = RetryState::new(&self.retry);
        let mut poll_delay =
            cap_duration(self.retry.backoff_initial_delay, self.retry.poll_max_delay);
        let mut watched_length: Option<Option<u64>> = None;
        let flight_key = self.in_flight_key(file, artifact.authentication.as_ref());

        let res = loop {
            if !proceed(file) && file.exists() {
                break Ok(());
            }

            let dl_result = match self.in_flight.acquire(&flight_key) {
                Err(waiter) => {
                    if let Some(done) = self
                        .wait_for_in_flight(waiter, file, url, &mut watched_length, &mut poll_delay)
                        .await
                    {
                        break done;
                    }
                    continue;
                }
                Ok(in_flight_guard) => {
                    match self
                        .remote_download_as_owner(
                            artifact,
                            file,
                            url,
                            keep_header_checksums,
                            all_creds,
                            &proceed,
                            in_flight_guard,
                        )
                        .await
                    {
                        Some(res) => res,
                        None => {
                            if let Some(done) = self
                                .wait_for_external_lock(
                                    artifact,
                                    file,
                                    url,
                                    all_creds,
                                    &proceed,
                                    &mut watched_length,
                                    &mut poll_delay,
                                )
                                .await
                            {
                                break done;
                            }
                            continue;
                        }
                    }
                }
            };

            match dl_result {
                Ok(()) => break Ok(()),
                Err(e) => {
                    if let Err(err) = self.retry_or_fail(url, e, &mut retry_state).await {
                        break Err(err);
                    }
                }
            }
        };

        self.logger.downloaded_artifact(url, res.is_ok());
        res
    }

    async fn prepare_fetch_text(
        &self,
        artifact: &Artifact,
    ) -> Result<(Artifact, bool, Vec<DirectCredentials>), ArtifactError> {
        self.logger.check_initialized();

        let (artifact0, links) = if let Some(stripped) = artifact.url.strip_suffix(".links")
            && artifact.url.ends_with("/.links")
        {
            let mut copy = artifact.clone();
            copy.url = stripped.to_owned();
            (copy, true)
        } else {
            (artifact.clone(), false)
        };

        let all_creds = self.resolve_direct_credentials().await?;
        let artifact1 = self.with_resolved_artifact_auth(&artifact0, &all_creds);
        Ok((artifact1, links, all_creds))
    }

    /// Fetches textual metadata (POM, `maven-metadata.xml`, or directory listing / `/.links`)
    /// using configured cache policies.
    pub async fn fetch_text(&self, artifact: &Artifact) -> Result<String, ArtifactError> {
        self.fetch_text_with_pass(artifact)
            .await
            .map_err(|(_, error)| *error)
    }

    async fn fetch_text_with_pass(
        &self,
        artifact: &Artifact,
    ) -> Result<String, (Option<usize>, Box<ArtifactError>)> {
        let (artifact1, links, all_creds) = self
            .prepare_fetch_text(artifact)
            .await
            .map_err(|error| (None, Box::new(error)))?;
        let mut last_err = None;
        for (pass, &policy) in self.cache_policies.iter().enumerate() {
            match self
                .fetch_text_per_policy_internal(&artifact1, links, policy, &all_creds)
                .await
            {
                Ok(text) => return Ok(text),
                Err(err) => last_err = Some((Some(pass), err)),
            }
        }
        let (pass, error) = last_err.unwrap_or_else(|| {
            (
                None,
                ArtifactError::download_error(format!(
                    "No cache policies configured for {}",
                    diagnostic_location(&artifact.url)
                )),
            )
        });
        Err((pass, Box::new(error)))
    }

    /// Fetches textual metadata (POM, `maven-metadata.xml`, or directory listing / `/.links`)
    /// using a single explicit [`CachePolicy`], preserving typed [`ArtifactError`]s.
    pub async fn fetch_text_per_policy(
        &self,
        artifact: &Artifact,
        policy: CachePolicy,
    ) -> Result<String, ArtifactError> {
        let (artifact1, links, all_creds) = self.prepare_fetch_text(artifact).await?;
        self.fetch_text_per_policy_internal(&artifact1, links, policy, &all_creds)
            .await
    }

    async fn fetch_text_per_policy_internal(
        &self,
        artifact: &Artifact,
        links: bool,
        policy: CachePolicy,
        all_creds: &[DirectCredentials],
    ) -> Result<String, ArtifactError> {
        let f = self
            .file_per_policy_internal(artifact, policy, all_creds, self.retry.count)
            .await?;

        let url = artifact.url.clone();
        tokio::task::spawn_blocking(move || -> Result<String, ArtifactError> {
            if !f.exists() {
                return Err(ArtifactError::OfflineMiss {
                    file: diagnostic_location(&url),
                });
            }

            if f.is_dir() {
                if url.starts_with("file:") {
                    return read_local_directory(&f, links);
                }
                let dir_file = f.join(".directory");
                if !dir_file.exists() {
                    return Err(ArtifactError::OfflineMiss {
                        file: diagnostic_location(&url),
                    });
                }
                if dir_file.is_dir() {
                    return Err(ArtifactError::download_error(format!(
                        "Woops: {} is a directory",
                        f.display()
                    )));
                }
                return read_cached_text(&dir_file, &url, links);
            }

            read_cached_text(&f, &url, links)
        })
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!(
                "fetch text task panicked or was cancelled: {err}"
            ))
        })?
    }
    fn in_flight_key(&self, file: &Path, auth: Option<&Authentication>) -> String {
        let base = canonicalize_best_effort(file)
            .to_string_lossy()
            .into_owned();
        let mut hasher = Sha256::new();
        hasher.update([
            u8::from(self.follow_http_to_https_redirections),
            u8::from(self.follow_https_to_http_redirections),
            u8::from(self.reject_non_authoritative_responses),
        ]);
        match self.max_redirections {
            Some(m) => {
                hasher.update([1u8]);
                hasher.update((m as u64).to_le_bytes());
            }
            None => hasher.update([0u8]),
        }
        update_hash_opt_str(&mut hasher, self.auth_realm.as_deref());
        match auth {
            Some(auth) => {
                hasher.update([1u8]);
                update_hash_opt_str(&mut hasher, auth.user.as_deref());
                update_hash_opt_str(&mut hasher, auth.password.as_deref());
                update_hash_opt_str(&mut hasher, auth.realm.as_deref());
                hasher.update([
                    u8::from(auth.optional),
                    u8::from(auth.https_only),
                    u8::from(auth.pass_on_redirect),
                ]);
                hasher.update((auth.http_headers.len() as u64).to_le_bytes());
                for (k, v) in &auth.http_headers {
                    update_hash_opt_str(&mut hasher, Some(k));
                    update_hash_opt_str(&mut hasher, Some(v));
                }
            }
            None => hasher.update([0u8]),
        }
        let digest = digest_hex(&hasher.finalize());
        format!("{base}#ctx:{digest}")
    }
}

impl ArtifactFetch for FileCache {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            self.fetch_text_with_pass(&artifact)
                .await
                .map_err(|(pass, source)| RepositoryError::Transfer { pass, source })
        })
    }

    fn fetch_passes(&self) -> usize {
        self.cache_policies.len()
    }

    fn fetch_pass<'a>(
        &'a self,
        pass: usize,
        artifact: Artifact,
    ) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            let Some(&policy) = self.cache_policies.get(pass) else {
                return Err(RepositoryError::Other(format!(
                    "Invalid cache policy pass {pass} (configured policies: {}) for {}",
                    self.cache_policies.len(),
                    diagnostic_location(&artifact.url)
                )));
            };
            self.fetch_text_per_policy(&artifact, policy)
                .await
                .map_err(|error| RepositoryError::Transfer {
                    pass: Some(pass),
                    source: Box::new(error),
                })
        })
    }
}

fn map_io_read_error(path: &Path, label: &str, err: std::io::Error) -> ArtifactError {
    let contextual = std::io::Error::new(
        err.kind(),
        format!("Could not read {label}(file:{}): {err}", path.display()),
    );
    ArtifactError::from(contextual)
}

fn read_cached_text(file: &Path, url: &str, links: bool) -> Result<String, ArtifactError> {
    if links {
        let link_file = auxiliary_file(file, "links");
        if file.file_name().and_then(|n| n.to_str()) == Some(".directory") && link_file.is_file() {
            return fs::read_to_string(&link_file)
                .map_err(|e| map_io_read_error(&link_file, "", e));
        }
        let html = fs::read_to_string(file).map_err(|e| map_io_read_error(file, "", e))?;
        Ok(rustier_core::maven::list_web_page_elements(url, &html).join("\n"))
    } else {
        fs::read_to_string(file).map_err(|e| map_io_read_error(file, "", e))
    }
}

fn update_hash_opt_str(hasher: &mut Sha256, val: Option<&str>) {
    match val {
        Some(s) => {
            hasher.update([1u8]);
            hasher.update((s.len() as u64).to_le_bytes());
            hasher.update(s.as_bytes());
        }
        None => hasher.update([0u8]),
    }
}

struct RetryState {
    attempts: usize,
    fail_delay: Duration,
    http_delay: Duration,
    throttle_deadline: Option<Instant>,
}

impl RetryState {
    fn new(cfg: &RetryConfig) -> Self {
        Self {
            attempts: 0,
            fail_delay: cap_duration(cfg.backoff_initial_delay, cfg.backoff_max_delay),
            http_delay: cap_duration(cfg.http_backoff_initial_delay, cfg.http_backoff_max_delay),
            throttle_deadline: None,
        }
    }
}

fn check_side_artifact_sync(
    main_url: &str,
    check_side: Option<(String, Result<PathBuf, ArtifactError>)>,
) -> Result<(), ArtifactError> {
    let Some((other_url, res)) = check_side else {
        return Ok(());
    };
    let to_check_file = res?;
    let to_check_err = error_file(&to_check_file);
    if to_check_file.exists() || to_check_err.exists() {
        Ok(())
    } else {
        Err(ArtifactError::MissingOtherArtifactCheck {
            main_url: diagnostic_location(main_url),
            other_url: diagnostic_location(&other_url),
        })
    }
}

fn check_error_file_sync(
    file: &Path,
    url: &str,
    ref_file: Option<&Path>,
    cache_errors: bool,
    ttl: Option<Ttl>,
    now_millis: u64,
) -> Result<(), ArtifactError> {
    let err_path = error_file(file);
    if !err_path.exists() {
        return Ok(());
    }
    let has_ref = ref_file.is_some_and(Path::exists);
    if !cache_errors && !has_ref {
        return Ok(());
    }
    let valid = if let Some(ts) = file_mtime_millis(&err_path) {
        match ttl {
            None => false,
            Some(Ttl::Infinite) => true,
            Some(Ttl::Finite(d)) => {
                let ttl_ms = u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
                now_millis < ts.saturating_add(ttl_ms)
            }
        }
    } else {
        false
    };
    if valid {
        if has_ref {
            Err(ArtifactError::NotFound {
                file: diagnostic_location(url),
                permanent: Some(true),
                http_status: None,
            })
        } else {
            Err(ArtifactError::NotFound {
                file: diagnostic_location(url),
                permanent: None,
                http_status: None,
            })
        }
    } else {
        Ok(())
    }
}

fn is_ttl_expired_sync(file: &Path, ttl: Option<Ttl>, now_millis: u64) -> bool {
    let Some(ttl) = ttl else {
        return true;
    };
    let Some(ttl_ms) = ttl.finite_millis() else {
        return false;
    };
    let checked = ttl_file(file);
    let Some(checked_ms) = file_mtime_millis(&checked) else {
        return true;
    };
    now_millis > checked_ms.saturating_add(ttl_ms)
}

fn is_permanent_download_failure(err: &ArtifactError) -> bool {
    match err {
        ArtifactError::NotFound { .. }
        | ArtifactError::Forbidden { .. }
        | ArtifactError::Unauthorized { .. }
        | ArtifactError::NonAuthoritative { .. }
        | ArtifactError::HttpError { .. }
        | ArtifactError::DownloadError {
            retryable: false, ..
        }
        | ArtifactError::Io {
            retryable: false, ..
        } => true,
        ArtifactError::InternalServerError { response_code, .. } => {
            !is_retryable_status(*response_code)
        }
        _ => false,
    }
}

fn read_local_directory(dir: &Path, links: bool) -> Result<String, ArtifactError> {
    let names =
        sorted_directory_entries(dir).map_err(|e| map_io_read_error(dir, "directory ", e))?;

    if links {
        Ok(names.join("\n"))
    } else {
        Ok(render_directory_html(&names))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl EnvGuard {
        fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
            let mut saved = Vec::with_capacity(vars.len());
            for &(key, val) in vars {
                saved.push((key, env::var_os(key)));
                unsafe {
                    match val {
                        Some(v) => env::set_var(key, v),
                        None => env::remove_var(key),
                    }
                }
            }
            Self { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, prev) in self.saved.drain(..).rev() {
                unsafe {
                    match prev {
                        Some(v) => env::set_var(key, v),
                        None => env::remove_var(key),
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn clones_detach_only_reconfigured_resources_before_and_after_first_use() {
        let tmp = tempfile::tempdir().unwrap();
        let original_creds = DirectCredentials::new("repo.example", "alice", "first");
        let replacement = DirectCredentials::new("other.example", "bob", "second");
        let cache = FileCache::with_location(tmp.path()).add_credentials(original_creds.clone());
        for initialized in [false, true] {
            let sibling = cache.clone();
            assert_eq!(cache.client.initialized(), initialized);
            assert_eq!(
                cache.resolved_credentials.lock().unwrap().is_some(),
                initialized
            );
            assert!(Arc::ptr_eq(&cache.client, &sibling.client));
            assert!(Arc::ptr_eq(
                &cache.resolved_credentials,
                &sibling.resolved_credentials
            ));
            assert!(Arc::ptr_eq(&cache.host_throttle, &sibling.host_throttle));
            assert!(Arc::ptr_eq(&cache.semaphore, &sibling.semaphore));

            for changed in [
                sibling.clone().with_connect_timeout(None),
                sibling.clone().with_read_timeout(None),
                sibling
                    .clone()
                    .with_proxy_config(ProxyConfig::explicit_http("http://proxy.example")),
                sibling.clone().with_tls_config(TlsConfig::Only(vec![])),
                sibling.clone().add_root_certificates_pem(b"pem"),
                sibling.clone().add_root_certificates_der(b"der"),
                sibling.clone().with_tls_certs_only_pem(b"pem"),
                sibling.clone().with_tls_certs_only_der(b"der"),
            ] {
                assert!(!Arc::ptr_eq(&cache.client, &changed.client));
                assert!(!changed.client.initialized());
                assert!(Arc::ptr_eq(
                    &cache.resolved_credentials,
                    &changed.resolved_credentials
                ));
                assert!(Arc::ptr_eq(&cache.in_flight, &changed.in_flight));
            }

            for (changed, expected) in [
                (sibling.clone().no_credentials(), vec![]),
                (
                    sibling
                        .clone()
                        .with_credentials([replacement.clone().into()]),
                    vec![replacement.clone()],
                ),
                (
                    sibling.clone().add_credentials(replacement.clone()),
                    vec![original_creds.clone(), replacement.clone()],
                ),
            ] {
                assert!(Arc::ptr_eq(&cache.client, &changed.client));
                assert!(!Arc::ptr_eq(
                    &cache.resolved_credentials,
                    &changed.resolved_credentials
                ));
                assert_eq!(
                    changed.resolve_direct_credentials().await.unwrap(),
                    expected
                );
            }

            let limited = sibling.clone().with_concurrent_downloads(1);
            assert_eq!(limited.semaphore.available_permits(), 1);
            assert_eq!(cache.semaphore.available_permits(), 6);
            assert!(Arc::ptr_eq(&cache.host_throttle, &limited.host_throttle));

            let clocked = sibling
                .clone()
                .with_clock(crate::FixedClock::from_epoch_millis(42));
            let uncapped = sibling.clone().with_max_http_retry_after(None);
            assert!(!Arc::ptr_eq(&cache.host_throttle, &clocked.host_throttle));
            assert!(!Arc::ptr_eq(&cache.host_throttle, &uncapped.host_throttle));
            assert!(!Arc::ptr_eq(&cache.clock, &clocked.clock));
            assert_eq!(clocked.clock.now_millis(), 42);
            assert_eq!(
                cache.retry.max_http_retry_after,
                Some(DEFAULT_MAX_HTTP_RETRY_AFTER)
            );

            assert_eq!(cache.client.initialized(), initialized);
            assert_eq!(
                cache.resolved_credentials.lock().unwrap().is_some(),
                initialized
            );
            let client = cache.http_client().await.unwrap();
            assert!(Arc::ptr_eq(&client, &sibling.http_client().await.unwrap()));
            assert_eq!(
                cache.resolve_direct_credentials().await.unwrap(),
                std::slice::from_ref(&original_creds)
            );
        }
    }

    #[test]
    fn with_location_uses_deterministic_non_ci_defaults() {
        let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[
            ("CI", Some("true")),
            ("COURSIER_MODE", Some("offline")),
            ("COURSIER_TTL", Some("0s")),
            ("COURSIER_CHECKSUMS", Some("MD5")),
            ("COURSIER_CREDENTIALS", Some("example.com user:pass")),
            ("COURSIER_CONNECT_TIMEOUT", Some("1s")),
            ("COURSIER_READ_TIMEOUT", Some("1s")),
            ("COURSIER_MAX_HTTP_RETRY_AFTER", Some("inf")),
            ("COURSIER_MAX_THROTTLE_WAIT", Some("300s")),
            ("HTTP_PROXY", Some("http://127.0.0.1:9")),
            ("HTTPS_PROXY", Some("http://127.0.0.1:9")),
        ]);

        let cache = FileCache::with_location(tmp.path().join("cache"));
        assert_eq!(
            cache.retry.max_http_retry_after,
            Some(Duration::from_secs(5))
        );
        assert_eq!(cache.retry.max_throttle_wait, Some(Duration::from_secs(60)));
        assert_eq!(
            cache.effective_user_agent(),
            "Coursier/2.1 (+https://github.com/coursier)"
        );
        assert!(matches!(cache.proxy_config, ProxyConfig::Disabled));
        assert!(cache.credentials.is_empty());
        assert_eq!(cache.cache_policies, CachePolicy::default_policies());
        assert_eq!(cache.checksums, default_checksums());
        assert_eq!(cache.ttl, Some(Ttl::default()));
        assert_eq!(cache.connect_timeout, Some(Duration::from_secs(30)));
        assert_eq!(cache.read_timeout, Some(Duration::from_secs(60)));

        // Host throttle was built with the 5s max_http_retry_after cap, not CI's 60s.
        let url = "https://example.com/artifact.jar";
        cache
            .host_throttle
            .rate_limited(url, Some(Duration::from_secs(6)));
        assert!(matches!(
            cache.host_throttle.hold_off(url),
            HoldOff::TooLong(_)
        ));
    }

    #[test]
    fn new_applies_ci_defaults_rebuilds_throttle_and_respects_overrides() {
        let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        let cache_str = cache_dir.to_str().unwrap();

        {
            let _env = EnvGuard::set(&[
                ("COURSIER_CACHE", Some(cache_str)),
                ("CI", Some("1")),
                ("COURSIER_MAX_HTTP_RETRY_AFTER", None),
                ("COURSIER_MAX_THROTTLE_WAIT", None),
            ]);

            let cache = FileCache::from_env();
            assert_eq!(
                cache.retry.max_http_retry_after,
                Some(Duration::from_secs(60))
            );
            assert_eq!(
                cache.retry.max_throttle_wait,
                Some(Duration::from_secs(300))
            );
            assert_eq!(
                cache.effective_user_agent(),
                "Coursier/2.1 (+https://github.com/coursier; ci)"
            );
            assert!(matches!(cache.proxy_config, ProxyConfig::SystemEnv));

            // Host throttle was rebuilt with CI's 60s cap: 10s waits, 61s is TooLong.
            let url_wait = "https://example.com/wait.jar";
            cache
                .host_throttle
                .rate_limited(url_wait, Some(Duration::from_secs(10)));
            assert!(matches!(
                cache.host_throttle.hold_off(url_wait),
                HoldOff::Wait(_)
            ));

            let url_too_long = "https://example.com/too-long.jar";
            cache
                .host_throttle
                .rate_limited(url_too_long, Some(Duration::from_secs(61)));
            assert!(matches!(
                cache.host_throttle.hold_off(url_too_long),
                HoldOff::TooLong(_)
            ));
        }

        {
            let _env = EnvGuard::set(&[
                ("COURSIER_CACHE", Some(cache_str)),
                ("CI", None),
                ("COURSIER_MAX_HTTP_RETRY_AFTER", None),
                ("COURSIER_MAX_THROTTLE_WAIT", None),
            ]);

            let cache = FileCache::from_env();
            assert_eq!(
                cache.retry.max_http_retry_after,
                Some(Duration::from_secs(5))
            );
            assert_eq!(cache.retry.max_throttle_wait, Some(Duration::from_secs(60)));
            assert_eq!(
                cache.effective_user_agent(),
                "Coursier/2.1 (+https://github.com/coursier)"
            );
        }

        {
            let _env = EnvGuard::set(&[
                ("COURSIER_CACHE", Some(cache_str)),
                ("CI", Some("1")),
                ("COURSIER_MAX_HTTP_RETRY_AFTER", Some("12s")),
                ("COURSIER_MAX_THROTTLE_WAIT", Some("45s")),
            ]);

            let cache = FileCache::from_env();
            assert_eq!(
                cache.retry.max_http_retry_after,
                Some(Duration::from_secs(12))
            );
            assert_eq!(cache.retry.max_throttle_wait, Some(Duration::from_secs(45)));
            let url_ok = "https://example.com/ok.jar";
            cache
                .host_throttle
                .rate_limited(url_ok, Some(Duration::from_secs(10)));
            assert!(matches!(
                cache.host_throttle.hold_off(url_ok),
                HoldOff::Wait(_)
            ));
            let url_over = "https://example.com/over.jar";
            cache
                .host_throttle
                .rate_limited(url_over, Some(Duration::from_secs(13)));
            assert!(matches!(
                cache.host_throttle.hold_off(url_over),
                HoldOff::TooLong(_)
            ));
        }

        {
            let _env = EnvGuard::set(&[
                ("COURSIER_CACHE", Some(cache_str)),
                ("CI", Some("1")),
                ("COURSIER_MAX_HTTP_RETRY_AFTER", Some("12s")),
                ("COURSIER_MAX_THROTTLE_WAIT", Some("45s")),
                ("HTTP_PROXY", Some("http://127.0.0.1:9")),
            ]);
            let det = FileCache::new();
            assert_ne!(det.location(), tmp.path());
            assert!(matches!(det.proxy_config, ProxyConfig::Disabled));
            assert_eq!(
                det.effective_user_agent(),
                "Coursier/2.1 (+https://github.com/coursier)"
            );
        }
    }

    #[test]
    fn timeout_env_parsing_distinguishes_invalid_from_disabled() {
        assert_eq!(super::parse_timeout_env_value("30"), None);
        assert_eq!(super::parse_timeout_env_value("abc"), None);
        assert_eq!(super::parse_timeout_env_value(""), None);
        assert_eq!(super::parse_timeout_env_value("0"), Some(None));
        assert_eq!(super::parse_timeout_env_value("0s"), Some(None));
        assert_eq!(super::parse_timeout_env_value("inf"), Some(None));
        assert_eq!(
            super::parse_timeout_env_value("45s"),
            Some(Some(Duration::from_secs(45)))
        );
        assert_eq!(
            super::parse_timeout_env_value("250ms"),
            Some(Some(Duration::from_millis(250)))
        );

        assert_eq!(super::parse_max_wait_env_value("30"), None);
        assert_eq!(super::parse_max_wait_env_value("abc"), None);
        assert_eq!(super::parse_max_wait_env_value(""), None);
        assert_eq!(
            super::parse_max_wait_env_value("0"),
            Some(Some(Duration::ZERO))
        );
        assert_eq!(
            super::parse_max_wait_env_value("0s"),
            Some(Some(Duration::ZERO))
        );
        assert_eq!(super::parse_max_wait_env_value("inf"), Some(None));
        assert_eq!(
            super::parse_max_wait_env_value("5s"),
            Some(Some(Duration::from_secs(5)))
        );
    }
}
