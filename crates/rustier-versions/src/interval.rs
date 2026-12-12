use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::parse::ParseVersionError;
use crate::{Version, VersionConstraint};

/// An interval of versions whose bounds are compared with [`Version::compare_semantic`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VersionInterval {
    pub from: Option<Version>,
    pub to: Option<Version>,
    pub from_included: bool,
    pub to_included: bool,
}

impl VersionInterval {
    /// Creates a new [`VersionInterval`].
    #[must_use]
    pub fn new(
        from: Option<Version>,
        to: Option<Version>,
        from_included: bool,
        to_included: bool,
    ) -> Self {
        Self {
            from,
            to,
            from_included,
            to_included,
        }
    }

    /// Parses a single Maven/Ivy version interval such as `[1.0,2.0)` or `[1.2]`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        crate::parse::parse_interval(s)
    }

    /// Unbounded interval `(,)` matching all versions.
    #[must_use]
    pub fn zero() -> Self {
        Self {
            from: None,
            to: None,
            from_included: false,
            to_included: false,
        }
    }

    /// Empty interval `(,0)` (represented as `(,)` with empty-string upper bound).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            from: None,
            to: Some(Version::zero()),
            from_included: false,
            to_included: false,
        }
    }

    /// Whether the bounds are ordered and exist whenever marked included.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let from_to_order = match (&self.from, &self.to) {
            (Some(f), Some(t)) => {
                let cmp = f.compare_semantic(t);
                cmp == Ordering::Less
                    || (cmp == Ordering::Equal && self.from_included && self.to_included)
            }
            _ => true,
        };

        from_to_order
            && (self.from.is_some() || !self.from_included)
            && (self.to.is_some() || !self.to_included)
    }

    /// Whether `version` falls inside this interval under semantic comparison.
    #[must_use]
    pub fn contains(&self, version: &Version) -> bool {
        let from_cond = match &self.from {
            Some(from0) => {
                let cmp = from0.compare_semantic(version);
                cmp == Ordering::Less || (cmp == Ordering::Equal && self.from_included)
            }
            None => true,
        };
        if !from_cond {
            return false;
        }
        match &self.to {
            Some(to0) => {
                let cmp = version.compare_semantic(to0);
                cmp == Ordering::Less || (cmp == Ordering::Equal && self.to_included)
            }
            None => true,
        }
    }

    #[must_use]
    pub fn with_from(mut self, from: Option<Version>) -> Self {
        self.from = from;
        self
    }

    #[must_use]
    pub fn with_to(mut self, to: Option<Version>) -> Self {
        self.to = to;
        self
    }

    #[must_use]
    pub fn with_from_included(mut self, from_included: bool) -> Self {
        self.from_included = from_included;
        self
    }

    #[must_use]
    pub fn with_to_included(mut self, to_included: bool) -> Self {
        self.to_included = to_included;
        self
    }

    /// Returns the intersection of `self` and `other`, or `None` if empty.
    #[must_use]
    pub fn merge(&self, other: &Self) -> Option<Self> {
        let (new_from, new_from_included) = match (&self.from, &other.from) {
            (Some(a), Some(b)) => match a.compare_semantic(b) {
                Ordering::Less => (Some(b.clone()), other.from_included),
                Ordering::Greater => (Some(a.clone()), self.from_included),
                Ordering::Equal => (Some(a.clone()), self.from_included && other.from_included),
            },
            (Some(a), None) => (Some(a.clone()), self.from_included),
            (None, Some(b)) => (Some(b.clone()), other.from_included),
            (None, None) => (None, false),
        };

        let (new_to, new_to_included) = match (&self.to, &other.to) {
            (Some(a), Some(b)) => match a.compare_semantic(b) {
                Ordering::Less => (Some(a.clone()), self.to_included),
                Ordering::Greater => (Some(b.clone()), other.to_included),
                Ordering::Equal => (Some(a.clone()), self.to_included && other.to_included),
            },
            (Some(a), None) => (Some(a.clone()), self.to_included),
            (None, Some(b)) => (Some(b.clone()), other.to_included),
            (None, None) => (None, false),
        };

        let merged = Self {
            from: new_from,
            to: new_to,
            from_included: new_from_included,
            to_included: new_to_included,
        };
        merged.is_valid().then_some(merged)
    }

    /// Replaces an empty-version lower bound with `None`.
    #[must_use]
    pub(crate) fn normalized(&self) -> Self {
        if self.from.as_ref().is_some_and(|v| v.as_str().is_empty()) {
            Self {
                from: None,
                to: self.to.clone(),
                from_included: false,
                to_included: self.to_included,
            }
        } else {
            self.clone()
        }
    }

    /// Converts this interval into a [`VersionConstraint`].
    #[must_use]
    pub fn constraint(&self) -> VersionConstraint {
        let normalized = self.normalized();
        if normalized == Self::zero() {
            VersionConstraint::empty()
        } else {
            match (
                normalized.from.as_ref(),
                normalized.to.as_ref(),
                normalized.from_included,
                normalized.to_included,
            ) {
                (Some(version), None, true, false) => {
                    VersionConstraint::from_preferred(version.as_str(), version.clone())
                }
                _ => VersionConstraint::from_interval(normalized.repr(), normalized),
            }
        }
    }

    /// String representation such as `[1.0,2.0)` or `(,1.5]`.
    #[must_use]
    pub fn repr(&self) -> String {
        let open = if self.from_included { '[' } else { '(' };
        let close = if self.to_included { ']' } else { ')' };
        let from_str = self.from.as_ref().map_or("", Version::as_str);
        let to_str = self.to.as_ref().map_or("", Version::as_str);
        format!("{open}{from_str},{to_str}{close}")
    }
}

impl fmt::Display for VersionInterval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repr())
    }
}

impl FromStr for VersionInterval {
    type Err = ParseVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
            .ok_or_else(|| ParseVersionError::new(format!("invalid version interval: {s}")))
    }
}
