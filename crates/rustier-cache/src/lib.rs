//! Async Coursier `v1`-compatible disk cache and HTTP/`file://` artifact fetcher.
//!
//! Implements Coursier's on-disk `v1` layout, sidecar TTL/error/checksum files,
//! cross-process file locks, in-flight request coalescing, [`CachePolicy`] evaluation,
//! credentials, proxy configuration, and custom TLS trust roots.
//!
//! Use [`FileCache::with_location`] for deterministic, environment-isolated cache
//! construction, or [`FileCache::from_env`] to load standard Coursier and proxy
//! environment settings.
//!
//! # Examples
//!
//! ```
//! use std::path::PathBuf;
//! use std::time::Duration;
//! use rustier_cache::{CachePolicy, FileCache, Ttl, escape_path, parse_cache_policy, parse_duration};
//!
//! let policy = parse_cache_policy("update-changing").unwrap();
//! assert_eq!(policy, CachePolicy::UpdateChanging);
//!
//! let ttl = parse_duration("24h").unwrap();
//! assert_eq!(ttl, Ttl::Finite(Duration::from_secs(24 * 60 * 60)));
//!
//! assert_eq!(
//!     escape_path("https/repo1.maven.org/maven2/foo+bar.jar"),
//!     "https/repo1.maven.org/maven2/foo%2Bbar.jar"
//! );
//!
//! let cache = FileCache::with_location(PathBuf::from("/tmp/rustier-cache"))
//!     .with_cache_policies(vec![policy])
//!     .with_ttl(Some(ttl));
//! assert_eq!(cache.cache_policies(), &[CachePolicy::UpdateChanging]);
//! ```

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
