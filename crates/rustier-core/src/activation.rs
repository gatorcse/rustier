use std::collections::{BTreeMap, BTreeSet};

use rustier_versions::{Version, VersionInterval};

/// JDK version condition for a Maven profile activation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum JdkActivation {
    Interval(VersionInterval),
    Versions(Vec<Version>),
}

/// OS matching criteria for a Maven profile activation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ActivationOs {
    pub arch: Option<String>,
    pub families: BTreeSet<String>,
    pub name: Option<String>,
    pub version: Option<String>,
}

impl ActivationOs {
    const STANDARD_FAMILIES: [&'static str; 6] =
        ["windows", "os/2", "netware", "mac", "os/400", "openvms"];
    const KNOWN_FAMILIES: [&'static str; 11] = [
        "windows", "os/2", "netware", "mac", "os/400", "openvms", "dos", "tandem", "unix", "win9x",
        "z/os",
    ];

    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.arch.is_none()
            && self.families.is_empty()
            && self.name.is_none()
            && self.version.is_none()
    }

    fn normalized_arch(arch: Option<&str>) -> Option<String> {
        arch.map(|a| {
            let lower = a.to_ascii_lowercase();
            if lower == "x86-64" {
                "x86_64".to_owned()
            } else {
                lower
            }
        })
    }

    /// Computes OS families from lowercase `os.name` and `path.separator`,
    /// adapted from Plexus Utils `Os.java`.
    #[must_use]
    pub fn families(name: &str, path_sep: &str) -> BTreeSet<String> {
        let mut families = BTreeSet::new();
        for f in Self::STANDARD_FAMILIES {
            if name.contains(f) {
                families.insert(f.to_owned());
            }
        }
        if path_sep == ";" && !name.contains("netware") {
            families.insert("dos".to_owned());
        }
        if name.contains("nonstop_kernel") {
            families.insert("tandem".to_owned());
        }
        let is_unix = path_sep == ":"
            && !name.contains("openvms")
            && (!name.contains("mac") || name.ends_with('x'));
        if is_unix {
            families.insert("unix".to_owned());
        }
        let is_win9x = name.contains("windows")
            && (name.contains("95")
                || name.contains("98")
                || name.contains("me")
                || name.contains("ce"));
        if is_win9x {
            families.insert("win9x".to_owned());
        }
        if name.contains("z/os") || name.contains("os/390") {
            families.insert("z/os".to_owned());
        }
        families
    }

    /// Constructs [`ActivationOs`] from Java-style system properties (`os.name`,
    /// `os.arch`, `os.version`, `path.separator`).
    #[must_use]
    pub fn from_properties(properties: &BTreeMap<String, String>) -> Self {
        let name = properties.get("os.name").map(|s| s.to_lowercase());
        let families = match (name.as_deref(), properties.get("path.separator")) {
            (Some(n), Some(sep)) => Self::families(n, sep),
            _ => BTreeSet::new(),
        };
        Self {
            arch: properties.get("os.arch").map(|s| s.to_lowercase()),
            families,
            name,
            version: properties.get("os.version").map(|s| s.to_lowercase()),
        }
    }

    /// Whether `self` matches `os_info`.
    #[must_use]
    pub fn is_active(&self, os_info: &Self) -> bool {
        let self_arch = Self::normalized_arch(self.arch.as_deref());
        let info_arch = Self::normalized_arch(os_info.arch.as_deref());
        let arch_ok = self_arch.is_none_or(|a| info_arch.as_deref() == Some(a.as_str()));

        let info_families: BTreeSet<String> = os_info
            .families
            .iter()
            .map(|f| f.to_ascii_lowercase())
            .collect();
        let info_name = os_info.name.as_deref().map(str::to_ascii_lowercase);
        let families_ok = self.families.iter().all(|f| {
            let fl = f.to_ascii_lowercase();
            if Self::KNOWN_FAMILIES.contains(&fl.as_str()) {
                info_families.contains(&fl)
            } else {
                info_name.as_deref().is_some_and(|n| n.contains(&fl))
            }
        });

        let name_ok = self
            .name
            .as_deref()
            .is_none_or(|n| info_name.as_deref() == Some(n.to_ascii_lowercase().as_str()));

        let info_version = os_info.version.as_deref().map(str::to_ascii_lowercase);
        let version_ok = self
            .version
            .as_deref()
            .is_none_or(|v| info_version.as_deref() == Some(v.to_ascii_lowercase().as_str()));

        arch_ok && families_ok && name_ok && version_ok
    }
}

/// Maven profile activation criteria.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Activation {
    pub properties: Vec<(String, Option<String>)>,
    pub os: ActivationOs,
    pub jdk: Option<JdkActivation>,
}

impl Activation {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.properties.is_empty() && self.os.is_empty() && self.jdk.is_none()
    }

    /// Evaluates whether this activation matches the given properties, OS info, and JDK version.
    #[must_use]
    pub fn is_active(
        &self,
        current_properties: &BTreeMap<String, String>,
        os_info: &ActivationOs,
        jdk_version: Option<&Version>,
    ) -> bool {
        if self.is_empty() {
            return false;
        }

        let from_properties = self.properties.iter().all(|(name, value_opt)| {
            if let Some(neg_name) = name.strip_prefix('!') {
                !current_properties.contains_key(neg_name)
            } else {
                match value_opt {
                    None => current_properties.contains_key(name),
                    Some(expected) => {
                        if let Some(neg_expected) = expected.strip_prefix('!') {
                            current_properties
                                .get(name)
                                .is_none_or(|found| found != neg_expected)
                        } else {
                            current_properties.get(name) == Some(expected)
                        }
                    }
                }
            }
        });

        let from_os = self.os.is_active(os_info);

        let from_jdk = self.jdk.as_ref().is_none_or(|jdk_act| match jdk_act {
            JdkActivation::Interval(itv) => jdk_version.is_some_and(|v| itv.contains(v)),
            JdkActivation::Versions(versions) => jdk_version.is_some_and(|v| {
                versions.iter().any(|v0| {
                    v == v0
                        || v.as_str()
                            .strip_prefix(v0.as_str())
                            .is_some_and(|rest| rest.starts_with('.'))
                })
            }),
        });

        from_properties && from_os && from_jdk
    }
}
