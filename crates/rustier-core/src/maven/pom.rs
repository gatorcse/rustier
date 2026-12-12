use std::collections::{BTreeMap, BTreeSet};

use rustier_versions::{Version, VersionConstraint, VersionParse};

use crate::activation::{Activation, ActivationOs, JdkActivation};
use crate::definitions::{
    Classifier, Configuration, Developer, Extension, Info, License, Module, ModuleName,
    Organization, Profile, Project, Scm, SnapshotVersion, SnapshotVersioning, Type,
};
use crate::dependency::Dependency;
use crate::error::PomError;
use crate::exclusions::MinimizedExclusions;
use crate::maven::xml::{XmlNode, parse_date_time, parse_xml};
use crate::validation::validate_coordinate;
use crate::versions::Versions;

/// Parses a single `<properties>` child element into `(key, trimmed_value)`.
pub fn parse_property(node: &XmlNode) -> Result<(String, String), PomError> {
    if node.is_element() {
        Ok((
            node.label().to_owned(),
            node.text_content().trim().to_owned(),
        ))
    } else {
        Err(PomError::Other(format!("Can't parse property {node:?}")))
    }
}

fn parse_module(
    node: &XmlNode,
    default_group_id: Option<&Organization>,
    default_artifact_id: Option<&ModuleName>,
) -> Result<Module, PomError> {
    let group_id = match node.child_text("groupId") {
        Some(raw) => {
            let trimmed = raw.trim();
            validate_coordinate(trimmed, "groupId")
                .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
            Organization::new(trimmed)
        }
        None => match default_group_id {
            Some(g) => g.clone(),
            None => return Err(PomError::MissingField("Organization not found".to_owned())),
        },
    };

    let artifact_id = match node.child_text("artifactId") {
        Some(raw) => {
            let trimmed = raw.trim();
            validate_coordinate(trimmed, "artifactId")
                .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
            ModuleName::new(trimmed)
        }
        None => match default_artifact_id {
            Some(a) => a.clone(),
            None => return Err(PomError::MissingField("Name not found".to_owned())),
        },
    };

    Ok(Module::new(group_id, artifact_id).trim())
}

fn read_version_raw(node: &XmlNode) -> String {
    node.child_text("version")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

/// Parses a `<dependency>` element into `(scope, Dependency)`.
pub fn parse_dependency(node: &XmlNode) -> Result<(Configuration, Dependency), PomError> {
    let module = parse_module(node, None, None)?;

    let version_raw = read_version_raw(node);
    validate_coordinate(&version_raw, "version")
        .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
    let version_constraint = VersionConstraint::new(version_raw);

    let scope = node
        .child_text("scope")
        .map(|s| Configuration::new(s.trim()))
        .unwrap_or_else(Configuration::empty);
    let ty = node
        .child_text("type")
        .map(|s| Type::new(s.trim()))
        .unwrap_or_else(Type::empty);
    let classifier = node
        .child_text("classifier")
        .map(|s| Classifier::new(s.trim()))
        .unwrap_or_else(Classifier::empty);
    let optional = node.child_text("optional").map(|s| s.trim() == "true");

    let mut exclusions = Vec::new();
    if let Some(excls_node) = node.child("exclusions") {
        let star_org = Organization::new("*");
        let star_name = ModuleName::new("*");
        for excl_node in excls_node
            .children()
            .iter()
            .filter(|c| c.is_element() && c.label() == "exclusion")
        {
            let m = parse_module(excl_node, Some(&star_org), Some(&star_name))?;
            exclusions.push((m.organization, m.name));
        }
    }

    let dep = Dependency::new(module, version_constraint)
        .with_exclusions(MinimizedExclusions::from_exclusions(exclusions))
        .with_attributes(ty, classifier)
        .with_optional(optional)
        .with_transitive(true);

    Ok((scope, dep))
}

fn parse_profile_activation(node: &XmlNode) -> (Option<bool>, Activation) {
    let by_default = node
        .child_text("activeByDefault")
        .and_then(|s| match s.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        });

    let properties: Vec<(String, Option<String>)> = node
        .children()
        .iter()
        .filter(|c| c.is_element() && c.label() == "property")
        .filter_map(|p| {
            let name = p.child_text("name")?.trim().to_owned();
            let value_opt = p.child_text("value").map(|v| v.trim().to_owned());
            Some((name, value_opt))
        })
        .collect();

    let os_node = node.child("os");
    let os = ActivationOs {
        arch: os_node
            .and_then(|n| n.child_text("arch"))
            .map(|s| s.trim().to_owned()),
        families: os_node
            .and_then(|n| n.child_text("family"))
            .map(|s| s.trim().to_owned())
            .into_iter()
            .collect(),
        name: os_node
            .and_then(|n| n.child_text("name"))
            .map(|s| s.trim().to_owned()),
        version: os_node
            .and_then(|n| n.child_text("version"))
            .map(|s| s.trim().to_owned()),
    };

    let jdk = node.child_text("jdk").and_then(|raw| {
        let s = raw.trim();
        VersionParse::version_interval(s)
            .or_else(|| VersionParse::multi_version_interval(s))
            .map(JdkActivation::Interval)
            .or_else(|| VersionParse::version(s).map(|v| JdkActivation::Versions(vec![v])))
    });

    (
        by_default,
        Activation {
            properties,
            os,
            jdk,
        },
    )
}

fn parse_dependencies_section(
    parent: &XmlNode,
) -> Result<Vec<(Configuration, Dependency)>, PomError> {
    let Some(deps_node) = parent.child("dependencies") else {
        return Ok(Vec::new());
    };
    deps_node
        .children()
        .iter()
        .filter(|c| c.is_element() && c.label() == "dependency")
        .map(parse_dependency)
        .collect()
}

fn parse_dep_management_section(
    parent: &XmlNode,
) -> Result<Vec<(Configuration, Dependency)>, PomError> {
    let Some(dm_node) = parent.child("dependencyManagement") else {
        return Ok(Vec::new());
    };
    parse_dependencies_section(dm_node)
}

fn parse_properties_section(parent: &XmlNode) -> Result<Vec<(String, String)>, PomError> {
    let Some(props_node) = parent.child("properties") else {
        return Ok(Vec::new());
    };
    props_node
        .children()
        .iter()
        .filter(|c| c.is_element())
        .map(parse_property)
        .collect()
}

/// Parses a `<profile>` element into a [`Profile`].
pub fn parse_profile(node: &XmlNode) -> Result<Profile, PomError> {
    let id = node
        .child_text("id")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    let (active_by_default, activation) = node
        .child("activation")
        .map_or((None, Activation::empty()), parse_profile_activation);

    let dependencies = parse_dependencies_section(node)?;
    let dependency_management = parse_dep_management_section(node)?;
    let prop_pairs = parse_properties_section(node)?;
    let properties: BTreeMap<String, String> = prop_pairs.into_iter().collect();

    Ok(Profile {
        id,
        active_by_default,
        activation,
        dependencies,
        dependency_management,
        properties,
    })
}

/// Parses a `<project>` XML node into a raw [`Project`] (without default configuration post-processing).
pub fn parse_project(pom: &XmlNode) -> Result<Project, PomError> {
    if pom.label() != "project" {
        return Err(PomError::MissingField(
            "Project definition not found".to_owned(),
        ));
    }

    let empty_org = Organization::new("");
    let proj_module = parse_module(pom, Some(&empty_org), None).map_err(|e| match e {
        PomError::MissingField(msg) if msg == "Name not found" => {
            PomError::MissingField("No artifactId found".to_owned())
        }
        other => other,
    })?;

    let parent_node = pom.child("parent");
    let (parent_module_opt, parent_version_opt) = match parent_node {
        Some(pn) => {
            let parent_mod = parse_module(pn, None, None).map_err(|err| match err {
                PomError::InvalidCoordinate(msg) => PomError::InvalidCoordinate(msg),
                _ => {
                    if pn.child_text("groupId").is_none() {
                        PomError::MissingField("Parent organization missing".to_owned())
                    } else {
                        PomError::MissingField("Parent artifactId missing".to_owned())
                    }
                }
            })?;
            if parent_mod.organization.is_empty() {
                return Err(PomError::MissingField(
                    "Parent organization missing".to_owned(),
                ));
            }
            let parent_ver = read_version_raw(pn);
            validate_coordinate(&parent_ver, "parent version")
                .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
            if parent_ver.is_empty() {
                return Err(PomError::MissingField("No parent version found".to_owned()));
            }
            (Some(parent_mod), Some(VersionConstraint::new(parent_ver)))
        }
        None => (None, None),
    };

    let deps = parse_dependencies_section(pom)?;
    let dep_mgmts = parse_dep_management_section(pom)?;

    let group_id = if !proj_module.organization.is_empty() {
        proj_module.organization.clone()
    } else if let Some(parent_mod) = &parent_module_opt {
        if !parent_mod.organization.is_empty() {
            parent_mod.organization.clone()
        } else {
            return Err(PomError::MissingField("No organization found".to_owned()));
        }
    } else {
        return Err(PomError::MissingField("No organization found".to_owned()));
    };

    let raw_version = read_version_raw(pom);
    validate_coordinate(&raw_version, "version")
        .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
    let version = if !raw_version.is_empty() {
        Version::new(raw_version)
    } else if let Some(pv) = &parent_version_opt {
        if !pv.as_str().is_empty() {
            Version::new(pv.as_str())
        } else {
            return Err(PomError::MissingField("No version found".to_owned()));
        }
    } else {
        return Err(PomError::MissingField("No version found".to_owned()));
    };

    let properties = parse_properties_section(pom)?;

    let profiles = match pom.child("profiles") {
        Some(profiles_node) => profiles_node
            .children()
            .iter()
            .filter(|c| c.is_element() && c.label() == "profile")
            .map(parse_profile)
            .collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };

    let description = pom.child_text("description").unwrap_or_default();
    let home_page = pom.child_text("url").unwrap_or_default();

    let license_info = pom
        .child("licenses")
        .map(|ls| {
            ls.children()
                .iter()
                .filter(|c| c.is_element() && c.label() == "license")
                .filter_map(|l| {
                    let name = l.child_text("name")?.trim().to_owned();
                    Some(License {
                        name,
                        url: l.child_text("url").map(|s| s.trim().to_owned()),
                        distribution: l.child_text("distribution").map(|s| s.trim().to_owned()),
                        comments: l.child_text("comments").map(|s| s.trim().to_owned()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let developers = pom
        .child("developers")
        .map(|ds| {
            ds.children()
                .iter()
                .filter(|c| c.is_element() && c.label() == "developer")
                .filter_map(|d| {
                    Some(Developer {
                        id: d.child_text("id")?.trim().to_owned(),
                        name: d.child_text("name")?.trim().to_owned(),
                        url: d.child_text("url")?.trim().to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let scm = pom.child("scm").map(|n| Scm {
        url: n.child_text("url").map(|s| s.trim().to_owned()),
        connection: n.child_text("connection").map(|s| s.trim().to_owned()),
        developer_connection: n
            .child_text("developerConnection")
            .map(|s| s.trim().to_owned()),
    });

    let final_proj_module = Module::new(group_id, proj_module.name);

    let relocation_dep_opt = if let Some(n) = pom
        .child("distributionManagement")
        .and_then(|dm| dm.child("relocation"))
    {
        let rel_group_opt = n
            .child_text("groupId")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let rel_art_opt = n
            .child_text("artifactId")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let rel_ver_opt = n
            .child_text("version")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        if rel_group_opt.is_some() || rel_art_opt.is_some() || rel_ver_opt.is_some() {
            if let Some(g) = &rel_group_opt {
                validate_coordinate(g, "groupId")
                    .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
            }
            if let Some(a) = &rel_art_opt {
                validate_coordinate(a, "artifactId")
                    .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
            }
            if let Some(v) = &rel_ver_opt {
                validate_coordinate(v, "version")
                    .map_err(|e| PomError::InvalidCoordinate(e.to_string()))?;
            }
            let rel_org = rel_group_opt
                .map(Organization::new)
                .unwrap_or_else(|| final_proj_module.organization.clone());
            let rel_name = rel_art_opt
                .map(ModuleName::new)
                .unwrap_or_else(|| final_proj_module.name.clone());
            let rel_ver = rel_ver_opt
                .map(VersionConstraint::new)
                .unwrap_or_else(|| VersionConstraint::from_version(version.clone()));

            let target_mod = Module::new(rel_org, rel_name);
            Some((
                Configuration::empty(),
                Dependency::new(target_mod, rel_ver).with_optional(Some(false)),
            ))
        } else {
            None
        }
    } else {
        None
    };

    let relocated = relocation_dep_opt.is_some();
    let mut dependencies = Vec::with_capacity(deps.len() + usize::from(relocated));
    if let Some(rel_dep) = relocation_dep_opt {
        dependencies.push(rel_dep);
    }
    dependencies.extend(deps);

    let packaging = pom.child_text("packaging").map(|s| Type::new(s.trim()));

    let parent = parent_module_opt.zip(parent_version_opt);

    let mut project = Project::new(final_proj_module, version);
    project.dependencies = dependencies;
    project.parent = parent;
    project.dependency_management = dep_mgmts;
    project.properties = properties;
    project.profiles = profiles;
    project.packaging = packaging;
    project.relocated = relocated;
    project.info = Info {
        description,
        home_page,
        developers,
        publication: None,
        scm,
        license_info,
    };

    Ok(project)
}

/// Parses raw POM XML text into a [`Project`] without applying default Maven scope mappings.
pub(crate) fn parse_raw_pom(xml: &str) -> Result<Project, PomError> {
    let node = parse_xml(xml)?;
    parse_project(&node)
}

/// Standard Maven scope inheritance map (`compile`, `runtime`, `default`, `test`).
#[must_use]
pub fn default_configurations() -> BTreeMap<Configuration, Vec<Configuration>> {
    let mut map = BTreeMap::new();
    map.insert(Configuration::compile(), Vec::new());
    map.insert(Configuration::runtime(), vec![Configuration::compile()]);
    map.insert(
        Configuration::default_conf(),
        vec![Configuration::runtime()],
    );
    map.insert(Configuration::test(), vec![Configuration::runtime()]);
    map
}

/// Promotes optional dependencies from `from_configs` into `optional_config`.
#[must_use]
pub(crate) fn add_optional_dependencies_in_config(
    mut proj: Project,
    from_configs: &BTreeSet<Configuration>,
    optional_config: Configuration,
) -> Project {
    let optional_deps: Vec<(Configuration, Dependency)> = proj
        .dependencies
        .iter()
        .filter(|(cfg, dep)| dep.optional == Some(true) && from_configs.contains(cfg))
        .map(|(_, dep)| {
            let mut d = dep.clone();
            d.optional = None;
            (optional_config.clone(), d)
        })
        .collect();

    let mut existing = proj
        .configurations
        .get(&optional_config)
        .cloned()
        .unwrap_or_default();
    for cfg in from_configs {
        if !cfg.is_empty() && !existing.contains(cfg) {
            existing.push(cfg.clone());
        }
    }
    proj.configurations.insert(optional_config, existing);
    proj.dependencies.extend(optional_deps);
    proj
}

/// Post-processes a raw Maven [`Project`] with standard Maven scope mappings and optional config.
#[must_use]
pub(crate) fn post_process_project(mut proj: Project) -> Project {
    proj.configurations = default_configurations();
    let mut from_configs = BTreeSet::new();
    from_configs.insert(Configuration::empty());
    from_configs.insert(Configuration::default_conf());
    add_optional_dependencies_in_config(proj, &from_configs, Configuration::optional())
}

/// Parses POM XML and applies standard Maven post-processing.
pub fn parse_pom(xml: &str) -> Result<Project, PomError> {
    let raw = parse_raw_pom(xml)?;
    Ok(post_process_project(raw))
}

/// Parses a `maven-metadata.xml` `<metadata>` node into [`Versions`].
pub(crate) fn parse_versions_node(node: &XmlNode) -> Result<Versions, PomError> {
    if node.label() != "metadata" {
        return Err(PomError::MissingField("Metadata not found".to_owned()));
    }
    let _org = node.required_child_text("groupId", "Organization")?;
    let _name = node.required_child_text("artifactId", "Name")?;

    let xml_versioning = node.child("versioning").ok_or_else(|| {
        PomError::MissingField("Versioning info not found in metadata".to_owned())
    })?;

    let latest = xml_versioning
        .child_text("latest")
        .map(|s| Version::new(s.trim()))
        .unwrap_or_else(Version::zero);
    let release = xml_versioning
        .child_text("release")
        .map(|s| Version::new(s.trim()))
        .unwrap_or_else(Version::zero);

    let available = xml_versioning
        .child("versions")
        .map(|vs| {
            vs.children()
                .iter()
                .filter(|c| c.is_element() && c.label() == "version")
                .map(|v| Version::new(v.text_content().trim()))
                .collect()
        })
        .unwrap_or_default();

    let last_updated = xml_versioning
        .child_text("lastUpdated")
        .and_then(|s| parse_date_time(&s));

    Ok(Versions {
        latest,
        release,
        available,
        last_updated,
    })
}

/// Parses a `maven-metadata.xml` document into [`Versions`].
pub fn parse_versions(xml: &str) -> Result<Versions, PomError> {
    let node = parse_xml(xml)?;
    parse_versions_node(&node)
}

fn parse_snapshot_version_node(node: &XmlNode) -> SnapshotVersion {
    let classifier = node
        .child_text("classifier")
        .map(|s| Classifier::new(s.trim()))
        .unwrap_or_else(Classifier::empty);
    let extension = node
        .child_text("extension")
        .map(|s| Extension::new(s.trim()))
        .unwrap_or_else(Extension::empty);
    let value = node
        .child_text("value")
        .map(|s| Version::new(s.trim()))
        .unwrap_or_else(Version::zero);
    let updated = node.child_text("updated").and_then(|s| parse_date_time(&s));

    SnapshotVersion {
        classifier,
        extension,
        value,
        updated,
    }
}

/// Computes a guessed snapshot version from `(version, timestamp, build_number)`.
#[must_use]
pub fn guess_snapshot_version(version: &str, timestamp: &str, build_number: i32) -> Version {
    let prefix = version.strip_suffix("SNAPSHOT").unwrap_or(version);
    Version::new(format!("{prefix}{timestamp}-{build_number}"))
}

/// Parses a snapshot `maven-metadata.xml` `<metadata>` node into [`SnapshotVersioning`].
pub(crate) fn parse_snapshot_versioning_node(
    node: &XmlNode,
) -> Result<SnapshotVersioning, PomError> {
    if node.label() != "metadata" {
        return Err(PomError::MissingField("Metadata not found".to_owned()));
    }
    let org = Organization::new(node.required_child_text("groupId", "Organization")?.trim());
    let name = ModuleName::new(node.required_child_text("artifactId", "Name")?.trim());
    let xml_versioning = node.child("versioning").ok_or_else(|| {
        PomError::MissingField("Versioning info not found in metadata".to_owned())
    })?;

    let snapshot_versions: Vec<SnapshotVersion> = xml_versioning
        .child("snapshotVersions")
        .map(|svs| {
            svs.children()
                .iter()
                .filter(|c| c.is_element() && c.label() == "snapshotVersion")
                .map(parse_snapshot_version_node)
                .collect()
        })
        .unwrap_or_default();

    let version = Version::new(read_version_raw(node));
    let latest = xml_versioning
        .child_text("latest")
        .map(|s| Version::new(s.trim()))
        .unwrap_or_else(Version::zero);
    let release = xml_versioning
        .child_text("release")
        .map(|s| Version::new(s.trim()))
        .unwrap_or_else(Version::zero);
    let last_updated = xml_versioning
        .child_text("lastUpdated")
        .and_then(|s| parse_date_time(&s));

    let xml_snapshot = xml_versioning.child("snapshot");
    let timestamp = xml_snapshot
        .and_then(|s| s.child_text("timestamp"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let build_number = xml_snapshot
        .and_then(|s| s.child_text("buildNumber"))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<i32>().ok());
    let local_copy = xml_snapshot
        .and_then(|s| s.child_text("localCopy"))
        .and_then(|s| match s.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        });

    let final_snapshot_versions = if !snapshot_versions.is_empty() {
        snapshot_versions
    } else if let Some(bn) = build_number {
        vec![SnapshotVersion {
            classifier: Classifier::new("*"),
            extension: Extension::new("*"),
            value: guess_snapshot_version(version.as_str(), &timestamp, bn),
            updated: None,
        }]
    } else {
        Vec::new()
    };

    Ok(SnapshotVersioning {
        module: Module::new(org, name),
        version,
        latest,
        release,
        timestamp,
        build_number,
        local_copy,
        last_updated,
        snapshot_versions: final_snapshot_versions,
    })
}

/// Parses a snapshot `maven-metadata.xml` document into [`SnapshotVersioning`].
pub fn parse_snapshot_versioning(xml: &str) -> Result<SnapshotVersioning, PomError> {
    let node = parse_xml(xml)?;
    parse_snapshot_versioning_node(&node)
}

/// Matches `(.*-)?[0-9]{8}\.[0-9]{6}-[0-9]+` without regex.
fn split_snapshot_timestamp(s: &str) -> Option<&str> {
    // Suffix must be: 8 digits, '.', 6 digits, '-', 1+ digits.
    let dash_pos = s.rfind('-')?;
    let build_part = &s[dash_pos + 1..];
    if build_part.is_empty() || !build_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let before_dash = &s[..dash_pos];
    let before_bytes = before_dash.as_bytes();
    if before_bytes.len() < 15 {
        return None;
    }
    let ts_start = before_bytes.len() - 15;
    let ts_bytes = &before_bytes[ts_start..];
    if ts_bytes[8] != b'.'
        || !ts_bytes[..8].iter().all(u8::is_ascii_digit)
        || !ts_bytes[9..].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    // All 15 trailing bytes are ASCII, so `ts_start` is guaranteed a UTF-8 char boundary.
    let prefix = &before_dash[..ts_start];
    if prefix.is_empty() {
        Some("")
    } else if prefix.ends_with('-') {
        Some(prefix)
    } else {
        None
    }
}

/// Whether `version` is a `-SNAPSHOT` or timestamped snapshot version.
#[must_use]
pub fn is_snapshot(version: &Version) -> bool {
    let s = version.as_str();
    s.ends_with("SNAPSHOT") || split_snapshot_timestamp(s).is_some()
}

/// Converts a timestamped snapshot version (e.g. `1.0-20250101.120000-1`) back
/// to its base `-SNAPSHOT` directory version (`1.0-SNAPSHOT`).
#[must_use]
pub fn to_base_version(version: &Version) -> String {
    let s = version.as_str();
    match split_snapshot_timestamp(s) {
        Some("") => "SNAPSHOT".to_owned(),
        Some(prefix) => format!("{prefix}SNAPSHOT"),
        None => s.to_owned(),
    }
}

/// Selects the resolved snapshot version for `(classifier, extension)` from
/// [`SnapshotVersioning`].
#[must_use]
pub fn maven_versioning(
    snapshot_versioning: &SnapshotVersioning,
    classifier: &Classifier,
    extension: &Extension,
) -> Option<Version> {
    let star_classifier = Classifier::new("*");
    let star_ext = Extension::new("*");

    let validated: Vec<&Version> = snapshot_versioning
        .snapshot_versions
        .iter()
        .filter(|v| {
            (v.classifier == *classifier || v.classifier == star_classifier)
                && (v.extension == *extension || v.extension == star_ext)
        })
        .map(|v| &v.value)
        .collect();

    if let Some(bn) = snapshot_versioning.build_number {
        let guessed = guess_snapshot_version(
            snapshot_versioning.version.as_str(),
            &snapshot_versioning.timestamp,
            bn,
        );
        if validated.contains(&&guessed) {
            return Some(guessed);
        }
    }

    validated
        .into_iter()
        .find(|v| !v.as_str().is_empty())
        .cloned()
}
