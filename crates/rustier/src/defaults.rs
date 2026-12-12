use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use rustier_cache::default_config_dirs;
use rustier_core::{ActivationOs, Repository};
use rustier_versions::{Version, VersionConstraint};

use crate::error::ParseError;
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
pub fn default_repositories_from_str(raw: &str) -> Result<Vec<Arc<dyn Repository>>, ParseError> {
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

pub(crate) fn load_default_repositories_with_warnings() -> (Vec<Arc<dyn Repository>>, Vec<String>) {
    let mut warnings = Vec::new();
    if let Ok(raw) = env::var("COURSIER_REPOSITORIES")
        && !raw.trim().is_empty()
    {
        match default_repositories_from_str(&raw) {
            Ok(repos) => return (repos, warnings),
            Err(err) => {
                warnings.push(format!(
                    "Ignoring COURSIER_REPOSITORIES, error parsing repositories from it:\n{err}"
                ));
            }
        }
    }
    (Repositories::hard_coded_default_repositories(), warnings)
}

/// Computes default repositories from `COURSIER_REPOSITORIES` or falls back to Maven Central.
///
/// Invalid `COURSIER_REPOSITORIES` values fall back silently to Maven Central; callers wanting
/// parse warnings should use [`CoursierEnv::from_env()`](crate::CoursierEnv::from_env) and
/// inspect [`CoursierEnv::warnings()`](crate::CoursierEnv::warnings).
#[must_use]
pub fn default_repositories() -> Vec<Arc<dyn Repository>> {
    load_default_repositories_with_warnings().0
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
///
/// Unreadable or invalid mirror files are skipped silently; callers wanting parse warnings
/// should inspect [`CoursierEnv::from_env().warnings()`](crate::CoursierEnv::warnings) or load
/// [`default_mirror_conf_files()`] directly.
#[must_use]
pub fn default_mirrors() -> Vec<Mirror> {
    let mut out = Vec::new();
    for file in default_mirror_conf_files() {
        if let Ok(m) = file.mirrors() {
            out.extend(m);
        }
    }
    out
}

/// Constructs [`ActivationOs`] for the given Rust `OS` and `ARCH` strings
/// (`std::env::consts::OS`, `std::env::consts::ARCH`), normalizing `x86_64` to
/// `amd64` on non-macOS Unix/Windows targets (keeping `x86_64` on macOS and
/// `aarch64` as-is) and mapping non-Windows `x86` (`i386`), `powerpc` (`ppc`),
/// `aix`/`powerpc64` (`ppc64`), and `sparc64` (`sparcv9`) to JVM `os.arch`
/// names; Linux `powerpc64` endianness is resolved in [`system_os_info`].
#[must_use]
pub fn os_info_for(os: &str, arch: &str) -> ActivationOs {
    let os_name = match os {
        "macos" => "mac os x",
        "windows" => "windows",
        "android" => "linux",
        "solaris" | "illumos" => "sunos",
        other => other,
    };
    let path_sep = if os == "windows" { ";" } else { ":" };
    let jvm_arch = match (os, arch) {
        (
            "linux" | "windows" | "freebsd" | "netbsd" | "openbsd" | "android" | "solaris"
            | "illumos",
            "x86_64",
        ) => "amd64",
        ("linux" | "freebsd" | "netbsd" | "openbsd" | "android" | "solaris" | "illumos", "x86") => {
            "i386"
        }
        ("aix", "powerpc64") => "ppc64",
        (_, "powerpc") => "ppc",
        (_, "sparc64") => "sparcv9",
        (_, other) => other,
    };

    let mut props = BTreeMap::new();
    props.insert("os.name".to_owned(), os_name.to_owned());
    props.insert("os.arch".to_owned(), jvm_arch.to_owned());
    props.insert("path.separator".to_owned(), path_sep.to_owned());
    ActivationOs::from_properties(&props)
}

/// Constructs [`ActivationOs`] from the current host environment (`std::env::consts::OS`,
/// `std::env::consts::ARCH`).
#[must_use]
pub fn system_os_info() -> ActivationOs {
    let mut info = os_info_for(env::consts::OS, env::consts::ARCH);
    if env::consts::OS == "linux" && env::consts::ARCH == "powerpc64" {
        info.arch = Some(if cfg!(target_endian = "little") {
            "ppc64le".to_owned()
        } else {
            "ppc64".to_owned()
        });
    }
    info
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn families(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn os_info_for_matches_jvm_arch_conventions() {
        let linux_x64 = os_info_for("linux", "x86_64");
        assert_eq!(linux_x64.name.as_deref(), Some("linux"));
        assert_eq!(linux_x64.arch.as_deref(), Some("amd64"));
        assert_eq!(linux_x64.families, families(&["unix"]));

        let win_x64 = os_info_for("windows", "x86_64");
        assert_eq!(win_x64.name.as_deref(), Some("windows"));
        assert_eq!(win_x64.arch.as_deref(), Some("amd64"));
        assert_eq!(win_x64.families, families(&["windows", "dos"]));

        let mac_intel = os_info_for("macos", "x86_64");
        assert_eq!(mac_intel.name.as_deref(), Some("mac os x"));
        assert_eq!(mac_intel.arch.as_deref(), Some("x86_64"));
        assert_eq!(mac_intel.families, families(&["mac", "unix"]));

        let mac_arm = os_info_for("macos", "aarch64");
        assert_eq!(mac_arm.name.as_deref(), Some("mac os x"));
        assert_eq!(mac_arm.arch.as_deref(), Some("aarch64"));
        assert_eq!(mac_arm.families, families(&["mac", "unix"]));

        let linux_arm = os_info_for("linux", "aarch64");
        assert_eq!(linux_arm.name.as_deref(), Some("linux"));
        assert_eq!(linux_arm.arch.as_deref(), Some("aarch64"));
        assert_eq!(linux_arm.families, families(&["unix"]));

        let win_arm = os_info_for("windows", "aarch64");
        assert_eq!(win_arm.name.as_deref(), Some("windows"));
        assert_eq!(win_arm.arch.as_deref(), Some("aarch64"));
        assert_eq!(win_arm.families, families(&["windows", "dos"]));

        let linux_x86 = os_info_for("linux", "x86");
        assert_eq!(linux_x86.arch.as_deref(), Some("i386"));

        let win_x86 = os_info_for("windows", "x86");
        assert_eq!(win_x86.arch.as_deref(), Some("x86"));

        let bsd_x64 = os_info_for("freebsd", "x86_64");
        assert_eq!(bsd_x64.arch.as_deref(), Some("amd64"));

        assert_eq!(
            os_info_for("aix", "powerpc64").arch.as_deref(),
            Some("ppc64")
        );
        assert_eq!(os_info_for("linux", "powerpc").arch.as_deref(), Some("ppc"));
        assert_eq!(
            os_info_for("linux", "sparc64").arch.as_deref(),
            Some("sparcv9")
        );
    }

    #[test]
    fn system_os_info_matches_host_os_info_for() {
        let info = system_os_info();
        assert!(info.name.is_some());
        assert!(info.arch.is_some());
        assert!(!info.families.is_empty());
        if !(env::consts::OS == "linux" && env::consts::ARCH == "powerpc64") {
            assert_eq!(info, os_info_for(env::consts::OS, env::consts::ARCH));
        }
    }
}
