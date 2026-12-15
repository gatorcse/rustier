#![deny(unnameable_types, unreachable_pub)]

//! Async Coursier `v1`-compatible disk cache and HTTP/`file://` artifact fetcher.
//!
//! Implements Coursier's on-disk `v1` layout, sidecar TTL/error/checksum files,
//! cross-process file locks, in-flight request coalescing, [`CachePolicy`] evaluation,
//! credentials, proxy configuration, and custom TLS trust roots.
//!
//! Use [`FileCache::new`] or [`FileCache::with_location`] for deterministic,
//! environment-isolated cache construction, or [`FileCache::from_env`] to load
//! standard Coursier and proxy environment settings.
//!
//! # Examples
//!
//! ```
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
//! let cache = FileCache::with_location("/tmp/rustier-cache")
//!     .with_cache_policies(vec![policy])
//!     .with_ttl(Some(ttl));
//! assert_eq!(cache.cache_policies(), &[CachePolicy::UpdateChanging]);
//! ```

mod checksum;
mod clock;
mod credentials;
mod error;
mod file_cache;
mod http;
mod locks;
mod logger;
mod paths;
mod policy;
mod throttle;
mod transport;

pub use checksum::{
    ChecksumAlgorithm, ExpectedChecksum, compute_digest, default_checksums, digest_hex,
    parse_checksum, parse_checksums_env, parse_raw_checksum, persisted_digest,
};
#[cfg(any(test, feature = "test-util"))]
pub use clock::FixedClock;
pub use clock::{Clock, SystemClock, Ttl, parse_duration};
pub use credentials::{
    Credentials, DirectCredentials, FileCredentials, default_credentials, parse_credentials,
    parse_credentials_seq,
};
pub use error::{ArtifactError, CacheParseError};
pub use file_cache::{
    ExpectedArtifact, FileCache, HitPolicy, IntegrityMismatch, IntegritySource, TransferStatus,
    Verification, VerifiedFile, VerifiedFileError,
};
pub use http::default_user_agent;
pub use logger::{CacheLogger, NopLogger};
pub use paths::{default_cache_dir, default_config_dirs, escape_path, local_file};
pub use policy::{CachePolicy, parse_cache_policies, parse_cache_policy};
pub use throttle::HostThrottle;
pub use transport::{CertificateInput, ProxyConfig, ProxyResolverFn, TlsConfig};

/// Test-only utilities gated behind the `test-util` feature.
#[cfg(any(test, feature = "test-util"))]
pub mod test_util {
    use std::path::{Path, PathBuf};

    use crate::error::ArtifactError;

    pub use crate::locks::{FileLockGuard, with_structure_lock_async};
    pub use crate::throttle::{HoldOff, HostThrottle};

    #[must_use]
    pub fn temporary_file(file: &Path) -> PathBuf {
        crate::paths::temporary_file(file)
    }

    #[must_use]
    pub fn auxiliary_file(file: &Path, key: &str) -> PathBuf {
        crate::paths::auxiliary_file(file, key)
    }

    #[must_use]
    pub fn ttl_file(file: &Path) -> PathBuf {
        crate::paths::ttl_file(file)
    }

    pub fn try_acquire_file_lock(
        cache_dir: &Path,
        target_file: &Path,
    ) -> Result<Option<FileLockGuard>, ArtifactError> {
        crate::locks::try_acquire_file_lock(cache_dir, target_file)
    }
}
