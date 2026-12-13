use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::{Item, Separator, Version, VersionConstraint, VersionInterval};

/// Error returned by [`VersionCompatibility::parse`] when given `"semver"`, which is
/// ambiguous between [`VersionCompatibility::EarlySemVer`] and [`VersionCompatibility::SemVerSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AmbiguousSemVerError;

impl fmt::Display for AmbiguousSemVerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "'semver' is ambiguous.\n\
             Based on the Semantic Versioning 2.0.0, 0.y.z updates are all initial development and thus\n\
             0.6.0 and 0.6.1 would NOT maintain any compatibility, but in Scala ecosystem it is\n\
             common to start adopting binary compatibility even in 0.y.z releases.\n\
             \n\
             Specify 'early-semver' for the early variant.\n\
             Specify 'semver-spec' for the spec-correct SemVer."
        )
    }
}

impl std::error::Error for AmbiguousSemVerError {}

/// Error returned when parsing a [`VersionCompatibility`] from a string.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ParseCompatibilityError {
    /// `"semver"` is ambiguous between `early-semver` and `semver-spec`.
    AmbiguousSemVer,
    /// Unknown compatibility strategy name.
    Unknown(String),
}

impl fmt::Display for ParseCompatibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AmbiguousSemVer => fmt::Display::fmt(&AmbiguousSemVerError, f),
            Self::Unknown(name) => write!(f, "unknown version compatibility strategy: {name}"),
        }
    }
}

impl std::error::Error for ParseCompatibilityError {}

impl From<AmbiguousSemVerError> for ParseCompatibilityError {
    fn from(_: AmbiguousSemVerError) -> Self {
        Self::AmbiguousSemVer
    }
}

/// Binary/version compatibility strategy used during conflict detection.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VersionCompatibility {
    #[default]
    Default,
    Always,
    Strict,
    EarlySemVer,
    SemVerSpec,
    PackVer,
}

impl VersionCompatibility {
    /// Canonical strategy identifier (`"default"`, `"always"`, `"strict"`, `"early-semver"`,
    /// `"semver-spec"`, `"pvp"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Always => "always",
            Self::Strict => "strict",
            Self::EarlySemVer => "early-semver",
            Self::SemVerSpec => "semver-spec",
            Self::PackVer => "pvp",
        }
    }
    /// Human-readable strategy name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always compatible",
            Self::Strict => "strict",
            Self::SemVerSpec => "strict semantic versioning",
            Self::EarlySemVer => "early semantic versioning",
            Self::Default | Self::PackVer => "package versioning policy",
        }
    }

    /// Parses a strategy name (`"default"`, `"always"`, `"strict"`, `"early-semver"`,
    /// `"semver-spec"`, `"pvp"`), returning `Err(AmbiguousSemVerError)` for `"semver"`.
    pub fn parse(input: &str) -> Result<Option<Self>, AmbiguousSemVerError> {
        match input {
            "default" => Ok(Some(Self::Default)),
            "always" => Ok(Some(Self::Always)),
            "strict" => Ok(Some(Self::Strict)),
            "early-semver" => Ok(Some(Self::EarlySemVer)),
            "semver-spec" => Ok(Some(Self::SemVerSpec)),
            "pvp" => Ok(Some(Self::PackVer)),
            "semver" => Err(AmbiguousSemVerError),
            _ => Ok(None),
        }
    }

    /// Whether `version` satisfies `constraint` under this compatibility strategy.
    #[must_use]
    pub fn is_compatible(self, constraint: &str, version: &str) -> bool {
        match self {
            Self::Default => Self::PackVer.is_compatible(constraint, version),
            Self::Always => true,
            Self::Strict => {
                constraint == version || {
                    let c = VersionConstraint::parse(constraint);
                    let v = Version::new(version);
                    if *c.interval() == VersionInterval::zero() {
                        c.preferred() == Some(&v)
                    } else {
                        c.interval().contains(&v)
                    }
                }
            }
            Self::EarlySemVer => {
                constraint == version || {
                    let c = VersionConstraint::parse(constraint);
                    let v = Version::new(version);
                    if *c.interval() == VersionInterval::zero() {
                        c.preferred().is_some_and(|wanted| {
                            let to_compare = Self::significative_part_length(&v);
                            Self::is_sem_ver_comparable(wanted, to_compare)
                                && Self::same_significant_part(wanted, &v, to_compare)
                                && wanted.compare_semantic(&v) != Ordering::Greater
                        })
                    } else {
                        c.interval().contains(&v)
                    }
                }
            }
            Self::SemVerSpec => {
                constraint == version || {
                    let c = VersionConstraint::parse(constraint);
                    let v = Version::new(version);
                    if *c.interval() == VersionInterval::zero() {
                        c.preferred().is_some_and(|wanted| {
                            Self::is_sem_ver_comparable(wanted, 1)
                                && Self::same_significant_part(wanted, &v, 1)
                                && v.items().first().is_some_and(|i| !i.is_empty())
                                && wanted.compare_semantic(&v) != Ordering::Greater
                        })
                    } else {
                        c.interval().contains(&v)
                    }
                }
            }
            Self::PackVer => {
                constraint == version || {
                    let c = VersionConstraint::parse(constraint);
                    let v = Version::new(version);
                    if *c.interval() == VersionInterval::zero() {
                        c.preferred()
                            .is_some_and(|wanted| Self::same_significant_part(wanted, &v, 2))
                    } else {
                        c.interval().contains(&v)
                    }
                }
            }
        }
    }

    /// Computes the minimum version compatible with `version` under this strategy.
    #[must_use]
    pub fn minimum_compatible_version(self, version: &str) -> String {
        match self {
            Self::Default => Self::PackVer.minimum_compatible_version(version),
            Self::Always => "0".to_owned(),
            Self::Strict => version.to_owned(),
            Self::EarlySemVer => {
                let v = Version::new(version);
                let to_compare = Self::significative_part_length(&v);
                let prefix: Vec<&Item> = v.items().iter().take(to_compare).collect();
                Self::join_numeric_if_compatible(&prefix, &v).unwrap_or_else(|| version.to_owned())
            }
            Self::SemVerSpec => {
                let v = Version::new(version);
                let prefix: Vec<&Item> = v.items().iter().take(1).collect();
                if !prefix.is_empty() && prefix.iter().all(|i| !i.is_empty()) {
                    Self::join_numeric_if_compatible(&prefix, &v)
                        .unwrap_or_else(|| version.to_owned())
                } else {
                    version.to_owned()
                }
            }
            Self::PackVer => {
                let v = Version::new(version);
                let prefix: Vec<&Item> = v.items().iter().take(2).collect();
                Self::join_numeric_if_compatible(&prefix, &v).unwrap_or_else(|| version.to_owned())
            }
        }
    }

    fn join_numeric_if_compatible(prefix: &[&Item], v: &Version) -> Option<String> {
        if !prefix.iter().all(|i| i.is_number()) {
            return None;
        }
        let parts: Vec<String> = prefix.iter().filter_map(|i| i.numeric_repr()).collect();
        let candidate = parts.join(".");
        if Version::new(&candidate).compare_semantic(v) != Ordering::Greater {
            Some(candidate)
        } else {
            None
        }
    }

    fn significative_part_length(v: &Version) -> usize {
        if v.items().first().is_some_and(Item::is_empty) {
            2
        } else {
            1
        }
    }

    fn has_pre_release_qualifier(version: &Version) -> bool {
        let (first, rest) = Version::tokenize(version.as_str());
        let is_pre_release = |item: &Item, after_hyphen: bool| match item {
            Item::Tag(t) => {
                if t.is_qualifier() {
                    t.is_pre_release()
                } else {
                    after_hyphen
                }
            }
            _ => false,
        };
        is_pre_release(&first, false)
            || rest
                .iter()
                .any(|(sep, item)| is_pre_release(item, *sep == Separator::Hyphen))
    }

    fn significant_items(version: &Version, length: usize) -> Vec<Item> {
        let items = version.items();
        let take_len = length.min(items.len());
        let mut out = Vec::with_capacity(take_len);
        if let Some(first) = items.first() {
            out.push(first.clone());
        }
        for item in items.iter().take(take_len).skip(1) {
            match item {
                Item::BuildMetadata(_) => break,
                Item::Tag(t) if t.is_release_equivalent() => break,
                _ => out.push(item.clone()),
            }
        }
        out
    }

    fn same_significant_part(first: &Version, second: &Version, length: usize) -> bool {
        let sig1 = Self::significant_items(first, length);
        let sig2 = Self::significant_items(second, length);
        Version::list_compare(&sig1, &sig2) == Ordering::Equal
    }

    fn is_sem_ver_comparable(version: &Version, significant_part_length: usize) -> bool {
        let significant = Self::significant_items(version, significant_part_length);
        significant.iter().all(Item::is_number)
            && version.items().iter().skip(significant.len()).all(|item| {
                matches!(
                    item,
                    Item::Number(_) | Item::BigNumber(_) | Item::BuildMetadata(_) | Item::Tag(_)
                )
            })
            && !Self::has_pre_release_qualifier(version)
    }
}

impl fmt::Display for VersionCompatibility {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for VersionCompatibility {
    type Err = ParseCompatibilityError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "default" => Ok(Self::Default),
            "always" => Ok(Self::Always),
            "strict" => Ok(Self::Strict),
            "early-semver" => Ok(Self::EarlySemVer),
            "semver-spec" => Ok(Self::SemVerSpec),
            "pvp" => Ok(Self::PackVer),
            "semver" => Err(ParseCompatibilityError::AmbiguousSemVer),
            other => Err(ParseCompatibilityError::Unknown(other.to_owned())),
        }
    }
}
