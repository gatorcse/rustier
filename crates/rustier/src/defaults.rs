use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use rustier_cache::default_config_dirs;
use rustier_core::{ActivationOs, Repository};
use rustier_versions::{Version, VersionConstraint};

use crate::mirror::{Mirror, MirrorConfFile};
use crate::parse::parse_repositories;
use crate::repositories::Repositories;

/// Default Scala version used when `scala_version` is not explicitly configured.
pub const DEFAULT_SCALA_VERSION: &str = "2.13.16";

/// Default [`VersionConstraint`] corresponding to [`DEFAULT_SCALA_VERSION`].
#[must_use]
pub fn default_scala_version_constraint() -> VersionConstraint {
    VersionConstraint::new(DEFAULT_SCALA_VERSION)
}

/// Parses default repositories from a `COURSIER_REPOSITORIES`-formatted string
/// (whitespace-separated or `|`-separated, supporting `"default"`).
pub fn default_repositories_from_str(raw: &str) -> Result<Vec<Arc<dyn Repository>>, Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Repositories::hard_coded_default_repositories());
    }
    let parts: Vec<&str> = if trimmed.contains(char::is_whitespace) {
        trimmed
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        trimmed.split('|').filter(|s| !s.is_empty()).collect()
    };
    let hard_coded = Repositories::hard_coded_default_repositories();
    parse_repositories(&parts, Some(&hard_coded))
}

/// Computes default repositories from `COURSIER_REPOSITORIES` or falls back to Maven Central.
#[must_use]
pub fn default_repositories() -> Vec<Arc<dyn Repository>> {
    if let Ok(raw) = env::var("COURSIER_REPOSITORIES")
        && !raw.trim().is_empty()
    {
        match default_repositories_from_str(&raw) {
            Ok(repos) => return repos,
            Err(errs) => {
                eprintln!(
                    "Ignoring COURSIER_REPOSITORIES, error parsing repositories from it:\n{}",
                    errs.join("\n")
                );
            }
        }
    }
    Repositories::hard_coded_default_repositories()
}

/// Computes default mirror config files from `COURSIER_MIRRORS`, `default_config_dirs()`,
/// and `COURSIER_EXTRA_MIRRORS`.
#[must_use]
pub fn default_mirror_conf_files() -> Vec<MirrorConfFile> {
    let mut files = Vec::new();
    if let Some(p) = env::var_os("COURSIER_MIRRORS").filter(|v| !v.is_empty()) {
        files.push(MirrorConfFile::new(PathBuf::from(p), true));
    } else {
        for dir in default_config_dirs() {
            files.push(MirrorConfFile::new(dir.join("mirror.properties"), true));
        }
    }
    if let Some(extra) = env::var_os("COURSIER_EXTRA_MIRRORS").filter(|v| !v.is_empty()) {
        files.push(MirrorConfFile::new(PathBuf::from(extra), true));
    }
    files
}

/// Loads default [`Mirror`]s from [`default_mirror_conf_files`].
#[must_use]
pub fn default_mirrors() -> Vec<Mirror> {
    let mut out = Vec::new();
    for file in default_mirror_conf_files() {
        match file.mirrors() {
            Ok(m) => out.extend(m),
            Err(err) => {
                eprintln!("Ignoring mirror file {}: {err}", file.path.display());
            }
        }
    }
    out
}

/// Constructs [`ActivationOs`] from the current host environment (`std::env::consts::OS`,
/// `std::env::consts::ARCH`).
#[must_use]
pub fn system_os_info() -> ActivationOs {
    let os_name = match env::consts::OS {
        "macos" => "mac os x",
        "windows" => "windows",
        other => other,
    };
    let path_sep = if env::consts::OS == "windows" {
        ";"
    } else {
        ":"
    };
    let arch = env::consts::ARCH;

    let mut props = BTreeMap::new();
    props.insert("os.name".to_owned(), os_name.to_owned());
    props.insert("os.arch".to_owned(), arch.to_owned());
    props.insert("path.separator".to_owned(), path_sep.to_owned());
    ActivationOs::from_properties(&props)
}

/// Reads an optional JDK version from `COURSIER_JDK_VERSION` or `JAVA_VERSION` if set.
#[must_use]
pub fn system_jdk_version() -> Option<Version> {
    env::var("COURSIER_JDK_VERSION")
        .or_else(|_| env::var("JAVA_VERSION"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(Version::new)
}
