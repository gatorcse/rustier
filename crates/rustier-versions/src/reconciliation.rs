use std::fmt;
use std::str::FromStr;

use crate::parse::ParseVersionError;
use crate::{VersionCompatibility, VersionConstraint};

/// Strategy for reconciling multiple [`VersionConstraint`]s during resolution.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConstraintReconciliation {
    /// Intersects intervals and retains the highest preferred version, failing on disjoint intervals.
    #[default]
    Default,
    /// Falls back to [`VersionConstraint::relaxed_merge`] when intervals do not overlap.
    Relaxed,
    /// Uses default constraint reconciliation (strict conflict rules are enforced at the resolver level).
    Strict,
    /// Uses default constraint reconciliation (SemVer conflict rules are enforced at the resolver level).
    SemVer,
}

impl ConstraintReconciliation {
    /// Canonical strategy identifier (`"default"`, `"relaxed"`, `"strict"`, `"semver"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Relaxed => "relaxed",
            Self::Strict => "strict",
            Self::SemVer => "semver",
        }
    }

    /// Reconciles `versions` according to this strategy.
    #[must_use]
    pub fn reconcile(self, versions: &[VersionConstraint]) -> Option<VersionConstraint> {
        match self {
            Self::Default | Self::Strict | Self::SemVer => VersionConstraint::merge(versions),
            Self::Relaxed => Some(
                VersionConstraint::merge(versions)
                    .unwrap_or_else(|| VersionConstraint::relaxed_merge(versions)),
            ),
        }
    }

    /// Maps a [`VersionCompatibility`] to its corresponding [`ConstraintReconciliation`].
    #[must_use]
    pub const fn from_compatibility(compatibility: VersionCompatibility) -> Self {
        match compatibility {
            VersionCompatibility::Always => Self::Relaxed,
            _ => Self::Default,
        }
    }

    /// Parses a reconciliation strategy name (`"default"`, `"relaxed"`, `"strict"`, `"semver"`).
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        match input {
            "default" => Some(Self::Default),
            "relaxed" => Some(Self::Relaxed),
            "strict" => Some(Self::Strict),
            "semver" => Some(Self::SemVer),
            _ => None,
        }
    }
}

impl fmt::Display for ConstraintReconciliation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ConstraintReconciliation {
    type Err = ParseVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            ParseVersionError::new(format!("unknown constraint reconciliation strategy: {s}"))
        })
    }
}
