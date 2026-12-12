use crate::{VersionCompatibility, VersionConstraint};

/// Strategy for reconciling multiple [`VersionConstraint`]s during resolution.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConstraintReconciliation {
    /// Intersects intervals and retains the highest preferred version, failing on disjoint intervals.
    Default,
    /// Falls back to [`VersionConstraint::relaxed_merge`] when intervals do not overlap.
    Relaxed,
    /// Uses default constraint reconciliation (strict conflict rules are enforced at the resolver level).
    Strict,
    /// Uses default constraint reconciliation (SemVer conflict rules are enforced at the resolver level).
    SemVer,
}

impl ConstraintReconciliation {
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
