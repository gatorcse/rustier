use std::collections::BTreeMap;
use std::fmt;

use rustier_versions::VersionConstraint;

use crate::definitions::{Module, ModuleName};
use crate::dependency::Dependency;
use crate::exclusions::MinimizedExclusions;

fn is_long_digits(s: &str) -> bool {
    !s.is_empty() && s.len() <= 19 && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_tag_pattern(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|seg| {
            !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn parse_basic_version(s: &str) -> Option<(&str, &str, &str)> {
    let mut parts = s.splitn(3, '.');
    let maj = parts.next()?;
    let min = parts.next()?;
    let patch = parts.next()?;
    if is_long_digits(maj) && is_long_digits(min) && is_long_digits(patch) {
        Some((maj, min, patch))
    } else {
        None
    }
}

/// Splits `s` into `basicVersion` (`maj.min.patch`) and the remaining suffix (starting with `-` or empty).
fn split_basic_prefix(s: &str) -> Option<((&str, &str, &str), &str)> {
    let (base, rest) = match s.find('-') {
        Some(idx) => (&s[..idx], &s[idx..]),
        None => (s, ""),
    };
    let basic = parse_basic_version(base)?;
    Some((basic, rest))
}

/// Matches `basicVersion(-tag)?-bin(-.*)?`, returning `(maj, min, patch, stage_opt)`.
fn match_bin_compat(s: &str) -> Option<(&str, &str, &str, Option<&str>)> {
    let (basic, rest) = split_basic_prefix(s)?;
    if rest.is_empty() {
        return None;
    }
    if let Some(after_bin) = rest.strip_prefix("-bin")
        && (after_bin.is_empty() || after_bin.starts_with('-'))
    {
        return Some((basic.0, basic.1, basic.2, None));
    }
    // Try `-tag-bin(-.*)?`: rest starts with `-`, followed by tagPattern, followed by `-bin` (and optional `-...`).
    let after_first_dash = rest.strip_prefix('-')?;
    let bin_idx = after_first_dash.find("-bin")?;
    let tag = &after_first_dash[..bin_idx];
    let after_bin = &after_first_dash[bin_idx + 4..];
    if is_tag_pattern(tag) && (after_bin.is_empty() || after_bin.starts_with('-')) {
        let stage = &rest[..1 + bin_idx];
        Some((basic.0, basic.1, basic.2, Some(stage)))
    } else {
        None
    }
}

/// Matches `basicVersion((?:-tagPattern)*)`.
fn match_non_release_n(s: &str) -> Option<(&str, &str, &str)> {
    let (basic, rest) = split_basic_prefix(s)?;
    if rest.is_empty() {
        return Some(basic);
    }
    let mut rem = rest;
    while let Some(after_dash) = rem.strip_prefix('-') {
        let next_dash = after_dash.find('-').unwrap_or(after_dash.len());
        let tag = &after_dash[..next_dash];
        if !is_tag_pattern(tag) {
            return None;
        }
        rem = &after_dash[next_dash..];
    }
    Some(basic)
}

/// Matches `basicVersion(-tagPattern)` (exactly one suffix after a single dash).
fn match_non_release_1(s: &str) -> Option<(&str, &str, &str)> {
    let (basic, rest) = split_basic_prefix(s)?;
    let tag = rest.strip_prefix('-')?;
    if !tag.contains('-') && is_tag_pattern(tag) {
        Some(basic)
    } else {
        None
    }
}

/// Computes the Scala binary cross-version suffix for `scala_version` (e.g.
/// `"2.13.15"` -> `"2.13"`, `"3.3.1"` -> `"3"`, `"3.0.0-M3-bin-SNAPSHOT"` -> `"3.0.0-M3"`).
#[must_use]
pub fn scala_binary_version(scala_version: &str) -> String {
    if scala_version.starts_with("2.") {
        if let Some((maj, min, _)) = parse_basic_version(scala_version) {
            format!("{maj}.{min}")
        } else if let Some((maj, min, _, _)) = match_bin_compat(scala_version) {
            format!("{maj}.{min}")
        } else if let Some((maj, min, patch)) = match_non_release_1(scala_version) {
            if patch.parse::<u64>().is_ok_and(|p| p > 0) {
                format!("{maj}.{min}")
            } else {
                scala_version.to_owned()
            }
        } else {
            scala_version.to_owned()
        }
    } else if let Some((maj, _, _)) = parse_basic_version(scala_version) {
        maj.to_owned()
    } else if let Some((maj, min, patch)) = match_non_release_n(scala_version)
        && (min.parse::<u64>().is_ok_and(|m| m > 0) || patch.parse::<u64>().is_ok_and(|p| p > 0))
    {
        maj.to_owned()
    } else if let Some((maj, min, patch, stage_opt)) = match_bin_compat(scala_version) {
        let stage = stage_opt.unwrap_or("");
        scala_binary_version(&format!("{maj}.{min}.{patch}{stage}"))
    } else {
        scala_version.to_owned()
    }
}

/// Module specification that may carry Scala cross-versioning (`::` or `:::`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum JavaOrScalaModule {
    Java(Module),
    Scala {
        base_module: Module,
        full_cross_version: bool,
    },
}

impl JavaOrScalaModule {
    #[must_use]
    pub fn attributes(&self) -> &BTreeMap<String, String> {
        match self {
            Self::Java(m) => &m.attributes,
            Self::Scala { base_module, .. } => &base_module.attributes,
        }
    }

    #[must_use]
    pub fn module(&self, scala_binary_version_str: &str, scala_version: &str) -> Module {
        match self {
            Self::Java(m) => m.clone(),
            Self::Scala {
                base_module,
                full_cross_version,
            } => {
                let suffix = if *full_cross_version {
                    scala_version
                } else {
                    scala_binary_version_str
                };
                let new_name = format!("{}_{suffix}", base_module.name.0);
                Module {
                    organization: base_module.organization.clone(),
                    name: ModuleName(new_name),
                    attributes: base_module.attributes.clone(),
                }
            }
        }
    }

    #[must_use]
    pub fn module_for_scala_version(&self, scala_version: &str) -> Module {
        let sbv = scala_binary_version(scala_version);
        self.module(&sbv, scala_version)
    }
}

impl fmt::Display for JavaOrScalaModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Java(m) => write!(f, "{m}"),
            Self::Scala {
                base_module,
                full_cross_version,
            } => {
                let sep = if *full_cross_version { ":::" } else { "::" };
                write!(
                    f,
                    "{}{sep}{}",
                    base_module.organization.0,
                    base_module.name_with_attributes()
                )
            }
        }
    }
}

/// Dependency specification that may carry Scala cross-versioning (`::` / `:::`)
/// and unresolved exclusions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum JavaOrScalaDependency {
    Java {
        dependency: Dependency,
        exclude: Vec<JavaOrScalaModule>,
    },
    Scala {
        base_dependency: Dependency,
        full_cross_version: bool,
        with_platform_suffix: bool,
        exclude: Vec<JavaOrScalaModule>,
    },
}

impl JavaOrScalaDependency {
    #[must_use]
    pub fn from_module(mod_: JavaOrScalaModule, mut dep: Dependency) -> Self {
        match mod_ {
            JavaOrScalaModule::Java(m) => {
                dep.module = m;
                Self::Java {
                    dependency: dep,
                    exclude: Vec::new(),
                }
            }
            JavaOrScalaModule::Scala {
                base_module,
                full_cross_version,
            } => {
                dep.module = base_module;
                Self::Scala {
                    base_dependency: dep,
                    full_cross_version,
                    with_platform_suffix: false,
                    exclude: Vec::new(),
                }
            }
        }
    }

    #[must_use]
    pub fn module(&self) -> JavaOrScalaModule {
        match self {
            Self::Java { dependency, .. } => JavaOrScalaModule::Java(dependency.module.clone()),
            Self::Scala {
                base_dependency,
                full_cross_version,
                ..
            } => JavaOrScalaModule::Scala {
                base_module: base_dependency.module.clone(),
                full_cross_version: *full_cross_version,
            },
        }
    }

    #[must_use]
    pub fn version_constraint(&self) -> &VersionConstraint {
        match self {
            Self::Java { dependency, .. } => &dependency.version_constraint,
            Self::Scala {
                base_dependency, ..
            } => &base_dependency.version_constraint,
        }
    }

    #[must_use]
    pub fn exclude(&self) -> &[JavaOrScalaModule] {
        match self {
            Self::Java { exclude, .. } | Self::Scala { exclude, .. } => exclude,
        }
    }

    #[must_use]
    pub fn dependency(
        &self,
        scala_binary_version_str: &str,
        scala_version: &str,
        platform_name: &str,
    ) -> Dependency {
        match self {
            Self::Java {
                dependency,
                exclude,
            } => {
                let mut dep = dependency.clone();
                if !exclude.is_empty() {
                    let extra = MinimizedExclusions::from_exclusions(exclude.iter().map(|m| {
                        let resolved = m.module(scala_binary_version_str, scala_version);
                        (resolved.organization, resolved.name)
                    }));
                    dep.minimized_exclusions = dep.minimized_exclusions.join(&extra);
                }
                dep
            }
            Self::Scala {
                base_dependency,
                full_cross_version,
                with_platform_suffix,
                exclude,
            } => {
                let platform_suffix = if *with_platform_suffix && !platform_name.is_empty() {
                    format!("_{platform_name}")
                } else {
                    String::new()
                };
                let scala_suffix = if *full_cross_version {
                    format!("_{scala_version}")
                } else {
                    format!("_{scala_binary_version_str}")
                };
                let mut dep = base_dependency.clone();
                dep.module.name = ModuleName(format!(
                    "{}{platform_suffix}{scala_suffix}",
                    dep.module.name.0
                ));
                if !exclude.is_empty() {
                    let extra = MinimizedExclusions::from_exclusions(exclude.iter().map(|m| {
                        let resolved = m.module(scala_binary_version_str, scala_version);
                        (resolved.organization, resolved.name)
                    }));
                    dep.minimized_exclusions = dep.minimized_exclusions.join(&extra);
                }
                dep
            }
        }
    }

    #[must_use]
    pub fn dependency_for_scala_version(&self, scala_version: &str) -> Dependency {
        let sbv = scala_binary_version(scala_version);
        self.dependency(&sbv, scala_version, "")
    }
}
