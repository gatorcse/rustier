use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::convert::Infallible;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use crate::parse::parse_constraint_data;
use crate::{Latest, Version, VersionInterval};

#[derive(Clone, Debug)]
pub(crate) struct ConstraintData {
    pub(crate) interval: VersionInterval,
    pub(crate) preferred: Option<Version>,
    pub(crate) latest: Option<Latest>,
}

/// Version requirement combining an optional [`VersionInterval`], a preferred
/// [`Version`], and an optional [`Latest`] selector.
///
/// Equality and hashing are defined on `as_str()` (matching upstream Coursier),
/// while [`VersionConstraint::compare`] compares semantic version keys.
#[derive(Clone)]
pub struct VersionConstraint {
    as_string: String,
    data: ConstraintData,
}

impl VersionConstraint {
    /// Parses `version` into a [`VersionConstraint`].
    #[must_use]
    pub fn new(version: impl Into<String>) -> Self {
        let as_string = version.into();
        let data = parse_constraint_data(&as_string);
        Self { as_string, data }
    }

    /// Parses a version string, interval, or `latest.*` selector into a [`VersionConstraint`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        Self::new(s)
    }

    /// Creates an eager [`VersionConstraint`] with normalized `interval` and a
    /// generated canonical string representation.
    #[must_use]
    pub fn from_parts(
        interval: VersionInterval,
        preferred: Option<Version>,
        latest: Option<Latest>,
    ) -> Self {
        let interval0 = interval.normalized();
        let as_string = Self::generate_string_for(&interval0, preferred.as_ref(), latest);
        Self::eager(as_string, interval0, preferred, latest)
    }

    /// Creates an eager [`VersionConstraint`] with an explicit string representation.
    #[must_use]
    pub(crate) fn eager(
        as_string: impl Into<String>,
        interval: VersionInterval,
        preferred: Option<Version>,
        latest: Option<Latest>,
    ) -> Self {
        Self {
            as_string: as_string.into(),
            data: ConstraintData {
                interval,
                preferred,
                latest,
            },
        }
    }

    /// The empty (unconstrained) [`VersionConstraint`].
    #[must_use]
    pub fn empty() -> Self {
        Self::eager("", VersionInterval::empty(), None, None)
    }

    /// Creates a [`VersionConstraint`] from a single preferred [`Version`].
    #[must_use]
    pub fn from_version(version: Version) -> Self {
        if version.as_str().is_empty() {
            Self::empty()
        } else {
            Self::eager(
                version.as_str().to_owned(),
                VersionInterval::zero(),
                Some(version),
                None,
            )
        }
    }

    /// Creates an eager preferred-version constraint.
    #[must_use]
    pub(crate) fn from_preferred(input: impl Into<String>, version: Version) -> Self {
        let input = input.into();
        if input.is_empty() {
            Self::empty()
        } else {
            Self::eager(input, VersionInterval::zero(), Some(version), None)
        }
    }

    /// Creates an eager interval constraint.
    #[must_use]
    pub(crate) fn from_interval(input: impl Into<String>, interval: VersionInterval) -> Self {
        Self::eager(input, interval, None, None)
    }

    fn data(&self) -> &ConstraintData {
        &self.data
    }

    /// Returns the raw/stored string representation of this constraint.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.as_string
    }

    /// Returns the interval component of this constraint.
    #[must_use]
    pub fn interval(&self) -> &VersionInterval {
        &self.data().interval
    }

    /// Returns the preferred version, if any.
    #[must_use]
    pub fn preferred(&self) -> Option<&Version> {
        self.data().preferred.as_ref()
    }

    /// Returns the `latest.*` selector, if any.
    #[must_use]
    pub fn latest(&self) -> Option<Latest> {
        self.data().latest
    }

    /// Generates a canonical string representation from the constraint components.
    #[must_use]
    pub fn generate_string(&self) -> String {
        Self::generate_string_for(self.interval(), self.preferred(), self.latest())
    }

    fn generate_string_for(
        interval: &VersionInterval,
        preferred: Option<&Version>,
        latest: Option<Latest>,
    ) -> String {
        if preferred.is_none() && latest.is_none() {
            if *interval == VersionInterval::empty() {
                String::new()
            } else {
                interval.repr()
            }
        } else {
            let mut parts = Vec::new();
            if let Some(p) = preferred {
                parts.push(p.as_str());
            }
            if let Some(l) = latest {
                parts.push(l.as_str());
            }
            let non_interval_part = parts.join(";");
            if *interval == VersionInterval::zero() {
                non_interval_part
            } else {
                format!("{}&{non_interval_part}", interval.repr())
            }
        }
    }

    fn compare_key(&self) -> Version {
        self.preferred()
            .cloned()
            .or_else(|| self.interval().from.clone())
            .unwrap_or_else(Version::zero)
    }

    /// Compares two constraints semantically by their preferred version or lower bound.
    #[must_use]
    pub fn compare(&self, other: &Self) -> Ordering {
        self.compare_key().compare_semantic(&other.compare_key())
    }

    /// Whether the interval is valid and any preferred version is compatible with it.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let interval = self.interval();
        interval.is_valid()
            && self.preferred().is_none_or(|v| {
                interval.contains(v)
                    || interval.to.as_ref().is_none_or(|to| {
                        let cmp = v.compare_semantic(to);
                        cmp == Ordering::Less || (cmp == Ordering::Equal && interval.to_included)
                    })
            })
    }

    /// Returns a copy of this constraint with `latest` replaced and canonical string regenerated.
    #[must_use]
    pub fn with_latest(&self, latest: Option<Latest>) -> Self {
        let d = self.data();
        Self::from_parts(d.interval.clone(), d.preferred.clone(), latest)
    }

    /// Strict merge of `constraints0`: intersects intervals and keeps the highest
    /// preferred version / `latest` selector, returning `None` if incompatible.
    #[must_use]
    pub fn merge(constraints0: &[Self]) -> Option<Self> {
        let mut seen = HashSet::new();
        let mut constraints = Vec::with_capacity(constraints0.len());
        for c in constraints0 {
            let itv = c.interval();
            let key = (
                c.as_str(),
                itv.from.as_ref().map(Version::as_str),
                itv.to.as_ref().map(Version::as_str),
                itv.from_included,
                itv.to_included,
                c.preferred().map(Version::as_str),
                c.latest(),
            );
            if seen.insert(key) {
                constraints.push(c);
            }
        }

        if constraints.is_empty() {
            Some(Self::empty())
        } else if constraints.len() == 1 {
            let head = constraints[0];
            head.is_valid().then(|| head.clone())
        } else {
            let mut interval_opt = Some(VersionInterval::zero());
            for c in &constraints {
                let itv = c.interval().normalized();
                interval_opt = interval_opt.and_then(|acc| acc.merge(&itv));
            }

            let constraint_opt = interval_opt.map(|interval| {
                let all_preferred = constraints.iter().filter_map(|c| c.preferred().cloned());
                let preferreds: Vec<Version> = match &interval.from {
                    Some(from) => all_preferred
                        .filter(|v| {
                            let cmp = from.compare_semantic(v);
                            cmp == Ordering::Less
                                || (cmp == Ordering::Equal && interval.from_included)
                        })
                        .collect(),
                    None => all_preferred.collect(),
                };
                let max_preferred = preferreds.into_iter().max();
                let max_latest = constraints.iter().filter_map(|c| c.latest()).max();
                Self::from_parts(interval, max_preferred, max_latest)
            });

            constraint_opt.filter(Self::is_valid)
        }
    }

    /// Relaxed merge: sorts constraints descending by semantic compare key, then
    /// merges pairs until conflict, returning the last successful merge.
    #[must_use]
    pub fn relaxed_merge(constraints: &[Self]) -> Self {
        let mut sorted: Vec<Self> = constraints.to_vec();
        sorted.sort_by(Self::compare);
        sorted.reverse();

        let mut iter = sorted.into_iter();
        let Some(head) = iter.next() else {
            return Self::empty();
        };
        let rest: Vec<Self> = iter.collect();
        if rest.is_empty() {
            return head;
        }

        let mut acc = head;
        for next in rest {
            match Self::merge(&[acc.clone(), next]) {
                Some(success) => acc = success,
                None => break,
            }
        }

        let latest_opt = constraints.iter().filter_map(Self::latest).max();
        if acc.latest() == latest_opt {
            acc
        } else {
            acc.with_latest(latest_opt)
        }
    }
}

impl PartialEq for VersionConstraint {
    fn eq(&self, other: &Self) -> bool {
        self.as_string == other.as_string
    }
}

impl Eq for VersionConstraint {}

impl Hash for VersionConstraint {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_string.hash(state);
    }
}

impl fmt::Debug for VersionConstraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VersionConstraint")
            .field("as_string", &self.as_string)
            .field("interval", &self.data.interval)
            .field("preferred", &self.data.preferred)
            .field("latest", &self.data.latest)
            .finish()
    }
}

impl fmt::Display for VersionConstraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string)
    }
}

impl Default for VersionConstraint {
    fn default() -> Self {
        Self::empty()
    }
}

impl AsRef<str> for VersionConstraint {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for VersionConstraint {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for VersionConstraint {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::new(s))
    }
}

impl From<&str> for VersionConstraint {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for VersionConstraint {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

/// Internal constructor helper used by `parse`.
pub(crate) fn make_constraint_data(
    interval: VersionInterval,
    preferred: Option<Version>,
    latest: Option<Latest>,
) -> ConstraintData {
    ConstraintData {
        interval,
        preferred,
        latest,
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use crate::{Version, VersionConstraint, VersionInterval};

    #[test]
    fn merge_same_string_different_interval() {
        let below = Version::new("alpha");
        assert_eq!(below.compare_semantic(&Version::zero()), Ordering::Less);
        let bounded = VersionConstraint::eager(
            "(alpha,)",
            VersionInterval::new(Some(below.clone()), Some(Version::zero()), false, false),
            None,
            None,
        );
        let unbounded = VersionConstraint::from_parts(
            VersionInterval::new(Some(below.clone()), None, false, false),
            None,
            None,
        );
        assert_eq!(bounded, unbounded);
        let expected = VersionInterval::new(Some(below), Some(Version::zero()), false, false);
        assert_eq!(
            VersionConstraint::merge(&[bounded.clone(), unbounded.clone()])
                .map(|c| c.interval().clone()),
            Some(expected.clone())
        );
        assert_eq!(
            VersionConstraint::merge(&[unbounded, bounded]).map(|c| c.interval().clone()),
            Some(expected)
        );
    }
}
