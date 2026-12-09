//! Async Coursier `v1`-compatible disk cache and HTTP/`file://` artifact fetcher.

pub mod checksum;
pub mod clock;
pub mod credentials;
pub mod error;
pub mod file_cache;
pub mod http;
pub mod locks;
pub mod logger;
pub mod paths;
pub mod policy;
pub mod throttle;
pub mod transport;

pub use checksum::{
    ExpectedChecksum, compute_digest, default_checksums, digest_hex, parse_checksum,
    parse_checksums_env, parse_raw_checksum, persisted_digest,
};
pub use clock::{Clock, FixedClock, SystemClock, Ttl, parse_duration};
pub use credentials::{
    Credentials, DirectCredentials, FileCredentials, default_credentials, parse_credentials,
    parse_credentials_seq, parse_host,
};
pub use error::{ArtifactError, CacheParseError};
pub use file_cache::{FileCache, parse_max_wait_env_value, parse_timeout_env_value};
pub use http::{
    default_user_agent, is_retryable_status, parse_http_date, parse_retry_after,
    parse_www_authenticate_realm,
};
pub use logger::{CacheLogger, NopLogger};
pub use paths::{
    auxiliary_file, clear_auxiliary_files, default_cache_dir, default_config_dirs, error_file,
    escape_path, length_file, local_file, lock_file, structure_lock_file, temporary_file, ttl_file,
    write_no_follow,
};
pub use policy::{CachePolicy, parse_cache_policies, parse_cache_policy};
pub use throttle::{HoldOff, HostThrottle};
pub use transport::{CertificateInput, ProxyConfig, ProxyResolverFn, TlsConfig};
