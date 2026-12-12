use std::cmp::Ordering;
use std::fmt;

use rustier_versions::{Latest, Version, VersionInterval};

/// Timestamp parsed from Maven `maven-metadata.xml` (`YYYYMMDDHHMMSS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DateTime {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

impl Ord for DateTime {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
        )
            .cmp(&(
                other.year,
                other.month,
                other.day,
                other.hour,
                other.minute,
                other.second,
            ))
    }
}

impl PartialOrd for DateTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}{:02}{:02}{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

/// Available versions parsed from `maven-metadata.xml`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Versions {
    pub latest: Version,
    pub release: Version,
    pub available: Vec<Version>,
    pub last_updated: Option<DateTime>,
}

/// Result of querying available versions from a [`Repository`](crate::Repository).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FetchedVersions {
    pub versions: Versions,
    pub url: String,
}

impl Versions {
    /// Empty [`Versions`].
    #[must_use]
    pub fn empty() -> Self {
        Self {
            latest: Version::zero(),
            release: Version::zero(),
            available: Vec::new(),
            last_updated: None,
        }
    }

    fn latest_integration_candidates(&self) -> Vec<Version> {
        let latest_opt = (!self.latest.as_str().is_empty()).then_some(&self.latest);
        let release_opt = (!self.release.as_str().is_empty()).then_some(&self.release);

        let mut from_available: Vec<Version> = self
            .available
            .iter()
            .filter(|v| latest_opt != Some(*v) && release_opt != Some(*v))
            .cloned()
            .collect();
        from_available.sort();
        from_available.dedup();
        from_available.reverse();

        let mut out = Vec::new();
        if let Some(l) = latest_opt {
            out.push(l.clone());
        }
        if let Some(r) = release_opt {
            out.push(r.clone());
        }
        out.extend(from_available);
        out
    }

    fn latest_release_candidates(&self) -> Vec<Version> {
        let latest_opt = (!self.latest.as_str().is_empty()
            && !self.latest.as_str().ends_with("SNAPSHOT"))
        .then_some(&self.latest);
        let release_opt = (!self.release.as_str().is_empty()).then_some(&self.release);

        let mut from_available: Vec<Version> = self
            .available
            .iter()
            .filter(|v| !v.as_str().ends_with("SNAPSHOT"))
            .filter(|v| release_opt != Some(*v) && latest_opt != Some(*v))
            .cloned()
            .collect();
        from_available.sort();
        from_available.dedup();
        from_available.reverse();

        let mut out = Vec::new();
        if let Some(r) = release_opt {
            out.push(r.clone());
        }
        if let Some(l) = latest_opt {
            out.push(l.clone());
        }
        out.extend(from_available);
        out
    }

    fn latest_stable_candidates(&self) -> Vec<Version> {
        let is_stable = |ver: &Version| {
            let s = ver.as_str();
            !s.ends_with("SNAPSHOT")
                && !s.chars().any(char::is_alphabetic)
                && s.split(['.', '-']).all(|seg| seg.chars().count() <= 5)
        };

        let latest_opt =
            (!self.latest.as_str().is_empty() && is_stable(&self.latest)).then_some(&self.latest);
        let release_opt = (!self.release.as_str().is_empty() && is_stable(&self.release))
            .then_some(&self.release);

        let mut from_available: Vec<Version> = self
            .available
            .iter()
            .filter(|v| is_stable(v))
            .filter(|v| release_opt != Some(*v) && latest_opt != Some(*v))
            .cloned()
            .collect();
        from_available.sort();
        from_available.dedup();
        from_available.reverse();

        let mut out = Vec::new();
        if let Some(r) = release_opt {
            out.push(r.clone());
        }
        if let Some(l) = latest_opt {
            out.push(l.clone());
        }
        out.extend(from_available);
        out
    }

    /// Ordered candidate versions matching `kind` (`Integration`, `Release`, `Stable`).
    #[must_use]
    pub fn candidates(&self, kind: Latest) -> Vec<Version> {
        match kind {
            Latest::Integration => self.latest_integration_candidates(),
            Latest::Release => self.latest_release_candidates(),
            Latest::Stable => self.latest_stable_candidates(),
        }
    }

    /// Highest-priority candidate version matching `kind`.
    #[must_use]
    pub fn latest_for(&self, kind: Latest) -> Option<Version> {
        self.candidates(kind).into_iter().next()
    }

    /// Ordered candidate versions contained in `itv` (preferring `release`, then descending `available`).
    #[must_use]
    pub fn candidates_in_interval(&self, itv: &VersionInterval) -> Vec<Version> {
        let from_release = itv.contains(&self.release).then_some(&self.release);

        let mut from_available: Vec<Version> = self
            .available
            .iter()
            .filter(|v| itv.contains(v) && from_release != Some(*v))
            .cloned()
            .collect();
        from_available.sort();
        from_available.dedup();
        from_available.reverse();

        let mut out = Vec::new();
        if let Some(r) = from_release {
            out.push(r.clone());
        }
        out.extend(from_available);
        out
    }

    /// Best candidate version contained in `itv`.
    #[must_use]
    pub fn in_interval(&self, itv: &VersionInterval) -> Option<Version> {
        self.candidates_in_interval(itv).into_iter().next()
    }
}
