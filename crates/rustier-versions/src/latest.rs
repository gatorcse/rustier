use std::fmt;
use std::str::FromStr;

use crate::parse::ParseVersionError;

/// Dynamic version selector (`latest.stable`, `latest.release`, `latest.integration`).
///
/// Ordered `Stable < Release < Integration`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Latest {
    Stable,
    Release,
    Integration,
}

impl Latest {
    /// Short selector name (`"stable"`, `"release"`, `"integration"`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Release => "release",
            Self::Integration => "integration",
        }
    }

    /// Canonical Coursier selector string (`"latest.stable"`, `"latest.release"`,
    /// `"latest.integration"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "latest.stable",
            Self::Release => "latest.release",
            Self::Integration => "latest.integration",
        }
    }

    /// Parses a `latest.*` selector or Maven 2 meta-version (`RELEASE`, `LATEST`).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "latest.integration" => Some(Self::Integration),
            "latest.release" => Some(Self::Release),
            "latest.stable" => Some(Self::Stable),
            _ => Self::maven_meta_version(s),
        }
    }

    /// Parses a Maven 2 meta-version (`"RELEASE"` -> [`Latest::Release`],
    /// `"LATEST"` -> [`Latest::Integration`]).
    #[must_use]
    pub fn maven_meta_version(s: &str) -> Option<Self> {
        match s {
            "RELEASE" => Some(Self::Release),
            "LATEST" => Some(Self::Integration),
            _ => None,
        }
    }
}

impl fmt::Display for Latest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Latest {
    type Err = ParseVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
            .ok_or_else(|| ParseVersionError::new(format!("invalid latest selector: {s}")))
    }
}
