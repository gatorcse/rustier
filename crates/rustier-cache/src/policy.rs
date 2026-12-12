use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use crate::error::CacheParseError;

/// Artifact resolution and cache update policy (port of `coursier.cache.CachePolicy`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CachePolicy {
    /// Only pick local files, possibly from cache; never download.
    LocalOnly,
    /// Only pick local files from cache if within TTL; never download.
    LocalOnlyIfValid,
    /// Only pick local files; check remote updates only for already-cached changing artifacts.
    LocalUpdateChanging,
    /// Only pick local files; check remote updates for all already-cached artifacts.
    LocalUpdate,
    /// Pick local files, download missing, check remote updates for changing artifacts.
    UpdateChanging,
    /// Pick local files, download missing, check remote updates for all artifacts.
    Update,
    /// Pick local files, download missing; do not check updates for cached files.
    FetchMissing,
    /// Re-download all artifacts unconditionally.
    ForceDownload,
    /// Like `LocalOnly`, rejecting changing artifacts.
    NoChangingLocalOnly,
    /// Like `LocalUpdate`, rejecting changing artifacts.
    NoChangingLocalUpdate,
    /// Like `FetchMissing`, rejecting changing artifacts.
    NoChangingFetchMissing,
    /// Like `ForceDownload`, rejecting changing artifacts.
    NoChangingForceDownload,
}

impl fmt::Display for CachePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for CachePolicy {
    type Err = CacheParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_cache_policy(s)
    }
}

impl CachePolicy {
    /// Default policy sequence (`[LocalUpdateChanging, FetchMissing]`).
    #[must_use]
    pub fn default_policies() -> Vec<Self> {
        vec![Self::LocalUpdateChanging, Self::FetchMissing]
    }

    /// Converts any `NoChanging*` policy into its changing-accepting counterpart.
    #[must_use]
    pub const fn accept_changing(self) -> Self {
        match self {
            Self::NoChangingLocalOnly => Self::LocalOnly,
            Self::NoChangingLocalUpdate => Self::LocalUpdate,
            Self::NoChangingFetchMissing => Self::FetchMissing,
            Self::NoChangingForceDownload => Self::ForceDownload,
            other => other,
        }
    }

    /// Converts this policy into its corresponding non-changing policy.
    #[must_use]
    pub const fn reject_changing(self) -> Self {
        match self {
            Self::LocalOnly
            | Self::LocalOnlyIfValid
            | Self::LocalUpdateChanging
            | Self::NoChangingLocalOnly => Self::NoChangingLocalOnly,
            Self::LocalUpdate | Self::NoChangingLocalUpdate => Self::NoChangingLocalUpdate,
            Self::UpdateChanging
            | Self::Update
            | Self::FetchMissing
            | Self::NoChangingFetchMissing => Self::NoChangingFetchMissing,
            Self::ForceDownload | Self::NoChangingForceDownload => Self::NoChangingForceDownload,
        }
    }

    /// Returns `true` if changing artifacts are permitted under this policy.
    #[must_use]
    pub const fn accepts_changing_artifacts(self) -> bool {
        !matches!(
            self,
            Self::NoChangingLocalOnly
                | Self::NoChangingLocalUpdate
                | Self::NoChangingFetchMissing
                | Self::NoChangingForceDownload
        )
    }

    /// Returns `true` if this policy permits downloading artifacts from remote sources.
    #[must_use]
    pub const fn allows_download(self) -> bool {
        matches!(
            self,
            Self::UpdateChanging
                | Self::Update
                | Self::FetchMissing
                | Self::ForceDownload
                | Self::NoChangingFetchMissing
                | Self::NoChangingForceDownload
        )
    }

    /// Canonical CLI/mode string name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LocalOnly => "offline",
            Self::LocalOnlyIfValid => "local",
            Self::LocalUpdateChanging => "update-local-changing",
            Self::LocalUpdate => "update-local",
            Self::UpdateChanging => "update-changing",
            Self::Update => "update",
            Self::FetchMissing => "missing",
            Self::ForceDownload => "force",
            Self::NoChangingLocalOnly => "offline-no-changing",
            Self::NoChangingLocalUpdate => "update-local-no-changing",
            Self::NoChangingFetchMissing => "missing-no-changing",
            Self::NoChangingForceDownload => "force-no-changing",
        }
    }
}

/// Parses a single `COURSIER_MODE` / `--mode` cache policy name.
pub fn parse_cache_policy(input: &str) -> Result<CachePolicy, CacheParseError> {
    match input.trim() {
        "offline" => Ok(CachePolicy::LocalOnly),
        "offline-no-changing" => Ok(CachePolicy::NoChangingLocalOnly),
        "local" => Ok(CachePolicy::LocalOnlyIfValid),
        "update-local-changing" => Ok(CachePolicy::LocalUpdateChanging),
        "update-local" => Ok(CachePolicy::LocalUpdate),
        "update-local-no-changing" => Ok(CachePolicy::NoChangingLocalUpdate),
        "update-changing" => Ok(CachePolicy::UpdateChanging),
        "update" => Ok(CachePolicy::Update),
        "missing" => Ok(CachePolicy::FetchMissing),
        "missing-no-changing" => Ok(CachePolicy::NoChangingFetchMissing),
        "force" => Ok(CachePolicy::ForceDownload),
        "force-no-changing" => Ok(CachePolicy::NoChangingForceDownload),
        other => Err(CacheParseError::InvalidCachePolicy {
            value: other.to_owned(),
        }),
    }
}

/// Parses a comma-separated cache policy list (expanding `"default"`, `"pure"`, `"no-changing"`
/// using `default` when provided).
pub fn parse_cache_policies(
    input: &str,
    default: Option<&[CachePolicy]>,
) -> Result<Vec<CachePolicy>, CacheParseError> {
    let mut out = Vec::new();
    let mut errors = Vec::new();

    for raw in input.split(',') {
        let part = raw.trim();
        match part {
            "default" if default.is_some() => {
                out.extend_from_slice(default.unwrap_or(&[]));
            }
            "pure" | "no-changing" if default.is_some() => {
                let mut seen = HashSet::new();
                for p in default.unwrap_or(&[]) {
                    let nc = p.reject_changing();
                    if seen.insert(nc) {
                        out.push(nc);
                    }
                }
            }
            other => match parse_cache_policy(other) {
                Ok(p) => out.push(p),
                Err(e) => errors.push(e),
            },
        }
    }

    if !errors.is_empty() {
        return Err(CacheParseError::from_errors(errors));
    }
    Ok(out)
}
