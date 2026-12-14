use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rustier_versions::{ConstraintReconciliation, Version, VersionConstraint};

use crate::activation::ActivationOs;
use crate::definitions::{
    Artifact, Classifier, Configuration, Module, ModuleName, Organization, Profile, Project,
    Publication, Type,
};
use crate::dependency::{
    BomDependency, Dependency, DependencyManagementKey, DependencyManagementValues, Overrides,
};
use crate::dependency_set::DependencySet;
use crate::error::DependencyError;
use crate::orders::{actual_configuration, parent_configurations};
use crate::property::{LayeredProperties, PropertyExpr, PropertyValueLookup, apply_substitution};
use crate::repository::ArtifactSourceRef;
use crate::validation::validate_coordinate;

fn validate_dependency_coordinates(dep: &Dependency) -> Result<(), DependencyError> {
    validate_coordinate(dep.module.organization.as_str(), "organization")
        .map_err(|e| DependencyError::InvalidCoordinate(e.to_string()))?;
    validate_coordinate(dep.module.name.as_str(), "module name")
        .map_err(|e| DependencyError::InvalidCoordinate(e.to_string()))?;
    validate_coordinate(dep.version_constraint.as_str(), "version")
        .map_err(|e| DependencyError::InvalidCoordinate(e.to_string()))?;
    Ok(())
}

/// `(Module, VersionConstraint)` lookup key in `Resolution` caches.
pub type ModuleVersionConstraint = (Module, VersionConstraint);

/// Predicate type used by [`Resolution::filter`].
pub type DependencyFilterFn = Arc<dyn Fn(&Dependency) -> bool + Send + Sync>;

/// Function mapping a module to its [`ConstraintReconciliation`] strategy.
pub type ReconciliationFn = Arc<dyn Fn(&Module) -> ConstraintReconciliation + Send + Sync>;

/// Dependency mapping hook applied to resolved transitive dependencies.
pub type DependencyMapFn = Arc<dyn Fn(Dependency) -> Dependency + Send + Sync>;

/// Evaluates whether a Maven [`Profile`] is active under the given properties,
/// OS metadata, JDK version, and explicit user profile activations.
#[must_use]
pub fn profile_is_active(
    profile: &Profile,
    properties: &BTreeMap<String, String>,
    os_info: &ActivationOs,
    jdk_version: Option<&Version>,
    user_activations: Option<&BTreeMap<String, bool>>,
) -> bool {
    let from_user_or_default = match user_activations {
        Some(activations) => activations.get(&profile.id).copied(),
        None => profile.active_by_default.filter(|&b| b),
    };
    from_user_or_default.unwrap_or_else(|| {
        profile
            .activation
            .is_active(properties, os_info, jdk_version)
    })
}

/// Returns all active [`Profile`]s on `project`.
#[must_use]
pub fn active_profiles<'a>(
    project: &'a Project,
    properties: &BTreeMap<String, String>,
    os_info: &ActivationOs,
    jdk_version: Option<&Version>,
    user_activations: Option<&BTreeMap<String, bool>>,
) -> Vec<&'a Profile> {
    project
        .profiles
        .iter()
        .filter(|profile| {
            profile_is_active(profile, properties, os_info, jdk_version, user_activations)
        })
        .collect()
}

/// Combines dependency lists (e.g., base POM followed by active profiles), letting
/// later slices override earlier entries with the same [`DependencyManagementKey`].
#[must_use]
pub fn add_dependencies(
    slices: &[Vec<(Configuration, Dependency)>],
) -> Vec<(Configuration, Dependency)> {
    let mut seen: HashSet<DependencyManagementKey> = HashSet::new();
    let mut acc: Vec<(Configuration, Dependency)> = Vec::new();
    let len = slices.len();
    for (idx_rev, slice) in slices.iter().rev().enumerate() {
        let filtered: Vec<(Configuration, Dependency)> = slice
            .iter()
            .filter(|(_, dep)| !seen.contains(&dep.dep_management_key()))
            .cloned()
            .collect();
        if idx_rev + 1 < len {
            for (_, dep) in &filtered {
                seen.insert(dep.dep_management_key());
            }
        }
        acc.extend(filtered);
    }
    acc
}

/// Intrinsic Maven project properties (`project.groupId`, `project.version`, `project.parent.*`, etc.).
#[must_use]
pub fn static_project_properties(project: &Project) -> Vec<(String, String)> {
    let group_id = project.module.organization.0.clone();
    let artifact_id = project.module.name.0.clone();
    let version = project.actual_version_or_version().as_str().to_owned();
    let packaging = project
        .packaging
        .as_ref()
        .map_or_else(|| Type::jar().0, |p| p.0.clone());

    let mut props = vec![
        ("pom.groupId".to_owned(), group_id.clone()),
        ("pom.artifactId".to_owned(), artifact_id.clone()),
        ("pom.version".to_owned(), version.clone()),
        ("groupId".to_owned(), group_id.clone()),
        ("artifactId".to_owned(), artifact_id.clone()),
        ("version".to_owned(), version.clone()),
        ("project.groupId".to_owned(), group_id),
        ("project.artifactId".to_owned(), artifact_id),
        ("project.version".to_owned(), version),
        ("project.packaging".to_owned(), packaging),
    ];

    if let Some((parent_mod, parent_ver)) = &project.parent {
        let p_group = parent_mod.organization.0.clone();
        let p_art = parent_mod.name.0.clone();
        let p_ver = parent_ver.as_str().to_owned();
        props.push(("project.parent.groupId".to_owned(), p_group.clone()));
        props.push(("project.parent.artifactId".to_owned(), p_art.clone()));
        props.push(("project.parent.version".to_owned(), p_ver.clone()));
        props.push(("parent.groupId".to_owned(), p_group));
        props.push(("parent.artifactId".to_owned(), p_art));
        props.push(("parent.version".to_owned(), p_ver));
    }

    props
}

/// Raw property sequence for `project`: `project.properties` followed by
/// static project coordinate and parent metadata properties.
#[must_use]
pub fn project_properties(project: &Project) -> Vec<(String, String)> {
    let mut out = project.properties.clone();
    out.extend(static_project_properties(project));
    out
}

/// Materializes an ordered layered property list into a resolved `BTreeMap` where
/// later occurrences shadow earlier ones and `${...}` references are expanded.
#[must_use]
pub fn resolve_properties_map(props: &[(String, String)]) -> BTreeMap<String, String> {
    if props.is_empty() {
        return BTreeMap::new();
    }
    let lookup = LayeredProperties::new(vec![props]);
    let mut resolved = BTreeMap::new();
    for (key, _) in props.iter().rev() {
        if resolved.contains_key(key) {
            continue;
        }
        if let Some(expr) = lookup.lookup(key) {
            resolved.insert(key.clone(), expr.substitute(&lookup, false));
        }
    }
    resolved
}

fn with_properties_overrides<L: PropertyValueLookup>(
    overrides: &Overrides,
    lookup: &L,
) -> Overrides {
    if !overrides.has_properties() {
        return overrides.clone();
    }

    let mut result_map: BTreeMap<DependencyManagementKey, DependencyManagementValues> =
        BTreeMap::new();
    let mut keys_with_props: Vec<(&DependencyManagementKey, &DependencyManagementValues)> =
        Vec::new();

    for (key, values) in overrides.map() {
        if key.has_properties() {
            keys_with_props.push((key, values));
        } else {
            let v0 = values
                .map_but_version(lookup, false)
                .map_version(lookup, true);
            result_map.insert(key.clone(), v0);
        }
    }

    keys_with_props.sort_by_key(|(k, _)| k.repr());
    for (key, values) in keys_with_props {
        let new_key = key.substitute(lookup, false);
        let new_values = values
            .map_but_version(lookup, false)
            .map_version(lookup, true);
        match result_map.get_mut(&new_key) {
            Some(existing) => *existing = existing.or_else(&new_values),
            None => {
                result_map.insert(new_key, new_values);
            }
        }
    }

    Overrides::from_raw_map(result_map)
}

fn with_properties_dep<L: PropertyValueLookup>(
    (config, dep): &(Configuration, Dependency),
    lookup: &L,
) -> (Configuration, Dependency) {
    let config_has_props = PropertyExpr::parse(config.as_str()).has_properties();
    if !config_has_props && !dep.has_properties() {
        return (config.clone(), dep.clone());
    }

    let mut dep0 = dep.clone();
    let vc_expr = PropertyExpr::parse(dep.version_constraint.as_str());
    if vc_expr.has_properties() {
        dep0.version_constraint = VersionConstraint::new(vc_expr.substitute(lookup, true));
    }
    if dep.module.has_properties() {
        dep0.module = Module {
            organization: dep.module.organization.substitute(lookup, false),
            name: dep.module.name.substitute(lookup, false),
            attributes: dep.module.attributes.clone(),
        };
    }
    if dep.publication.attributes_have_properties() {
        dep0.publication.ty = dep.publication.ty.substitute(lookup, false);
        dep0.publication.classifier = dep.publication.classifier.substitute(lookup, false);
    }
    if dep.configuration.as_str().contains('$') {
        dep0.configuration = dep.configuration.substitute(lookup, false);
    }
    if dep.minimized_exclusions.has_properties() {
        dep0.minimized_exclusions = dep.minimized_exclusions.substitute(lookup, false);
    }

    let final_config = if config_has_props {
        config.substitute(lookup, false)
    } else {
        config.clone()
    };

    (final_config, dep0)
}

fn with_properties_deps<L: PropertyValueLookup>(
    deps: &[(Configuration, Dependency)],
    lookup: &L,
) -> Vec<(Configuration, Dependency)> {
    deps.iter()
        .map(|entry| with_properties_dep(entry, lookup))
        .collect()
}

fn with_default_config(dep: &Dependency, default_configuration: &Configuration) -> Dependency {
    if dep.configuration.is_empty() {
        let mut d = dep.clone();
        d.configuration = default_configuration.clone();
        d
    } else {
        dep.clone()
    }
}

fn with_normalized_optional(dep: &Dependency) -> Dependency {
    if dep.optional == Some(false) {
        let mut d = dep.clone();
        d.optional = None;
        d
    } else {
        dep.clone()
    }
}

/// Filters `dependencies` using `exclusions` and merges `exclusions` into surviving entries.
#[must_use]
pub fn with_exclusions(
    dependencies: &[(Configuration, Dependency)],
    exclusions: &crate::exclusions::MinimizedExclusions,
) -> Vec<(Configuration, Dependency)> {
    if exclusions.is_empty() {
        return dependencies.to_vec();
    }
    dependencies
        .iter()
        .filter(|(_, dep)| exclusions.allows(&dep.module.organization, &dep.module.name))
        .map(|(cfg, dep)| {
            let joined = dep.minimized_exclusions.join(exclusions);
            if joined == dep.minimized_exclusions {
                (cfg.clone(), dep.clone())
            } else {
                let mut d = dep.clone();
                d.minimized_exclusions = joined;
                (cfg.clone(), d)
            }
        })
        .collect()
}

/// Default dependency filter used during resolution: ignores optional dependencies.
#[must_use]
pub fn default_filter(dep: &Dependency) -> bool {
    dep.optional != Some(true)
}

/// Default Maven artifact types included by [`Resolution::artifacts_default`].
#[must_use]
pub fn default_types() -> BTreeSet<Type> {
    [
        Type::jar(),
        Type::test_jar(),
        Type::bundle(),
        Type::maven_plugin(),
        Type::eclipse_plugin(),
        Type::hk2(),
        Type::orbit(),
        Type::scala_jar(),
        Type::klib(),
    ]
    .into_iter()
    .collect()
}

/// Returns a dependency mapper overriding Scala library/compiler versions to `sv`.
pub fn override_scala_module(
    sv: VersionConstraint,
    scala_org: Organization,
) -> impl Fn(Dependency) -> Dependency + Send + Sync {
    let sbv: String = sv.as_str().split('.').take(2).collect::<Vec<_>>().join(".");
    let scala_modules: BTreeSet<ModuleName> = if sbv.starts_with('3') {
        [
            ModuleName::new("scala3-library"),
            ModuleName::new("scala3-compiler"),
        ]
        .into_iter()
        .collect()
    } else {
        [
            ModuleName::new("scala-library"),
            ModuleName::new("scala-compiler"),
            ModuleName::new("scala-reflect"),
            ModuleName::new("scalap"),
        ]
        .into_iter()
        .collect()
    };

    move |dep: Dependency| {
        if dep.module.organization == scala_org && scala_modules.contains(&dep.module.name) {
            dep.with_version_constraint(sv.clone())
        } else {
            dep
        }
    }
}

/// Returns a dependency mapper replacing full cross-version suffixes (`_2.12.x`) with `_<sv>`.
pub fn override_full_suffix(sv: String) -> impl Fn(Dependency) -> Dependency + Send + Sync {
    let sbv: String = sv.split('.').take(2).collect::<Vec<_>>().join(".");
    let suffix = format!("_{sv}");
    let prefix_pat = format!("_{sbv}.");

    move |dep: Dependency| {
        if dep.module.attributes.is_empty() && !dep.module.name.0.ends_with(&suffix) {
            let name_str = &dep.module.name.0;
            if let Some(idx) = name_str.rfind(&prefix_pat) {
                let last_part = &name_str[idx + prefix_pat.len()..];
                let valid = !last_part.is_empty()
                    && last_part.chars().all(|c| "01234566789MRC-.".contains(c));
                if valid {
                    let new_name = format!("{}{suffix}", &name_str[..idx]);
                    let mut updated = dep;
                    updated.module.name = ModuleName::new(new_name);
                    return updated;
                }
            }
        }
        dep
    }
}

/// Merges dependencies by module, resolving version conflicts using `force_versions`
/// and `reconciliation`.
///
/// Returns `(conflicts, merged_dependencies, reconciled_versions)`.
#[must_use]
pub fn merge(
    dependencies: &[Dependency],
    force_versions: &HashMap<Module, VersionConstraint>,
    reconciliation: Option<&ReconciliationFn>,
    preserve_order: bool,
) -> (
    Vec<Dependency>,
    Vec<Dependency>,
    HashMap<Module, VersionConstraint>,
) {
    let mut constraints: HashMap<Module, Vec<VersionConstraint>> = HashMap::new();
    for dep in dependencies {
        if dep.overrides.may_contain_global() {
            for (mod0, constraint) in dep.overrides.global_version_constraints() {
                constraints
                    .entry(mod0.clone())
                    .or_default()
                    .push(constraint.clone());
            }
        }
    }

    let mut module_order: Vec<Module> = Vec::new();
    let mut grouped: HashMap<Module, Vec<&Dependency>> = HashMap::new();
    for dep in dependencies {
        grouped
            .entry(dep.module.clone())
            .or_insert_with(|| {
                module_order.push(dep.module.clone());
                Vec::new()
            })
            .push(dep);
    }

    if !preserve_order {
        module_order.sort();
    }

    let mut conflicts = Vec::new();
    let mut merged = Vec::with_capacity(dependencies.len());
    let mut retained = HashMap::with_capacity(grouped.len());

    let star_org = Organization::new("*");
    let star_name = ModuleName::new("*");

    for module in module_order {
        let deps = &grouped[&module];
        let forced_version_opt = force_versions
            .get(&module)
            .or_else(|| {
                let wild_org = Module {
                    organization: star_org.clone(),
                    name: module.name.clone(),
                    attributes: module.attributes.clone(),
                };
                force_versions.get(&wild_org)
            })
            .or_else(|| {
                let wild_name = Module {
                    organization: module.organization.clone(),
                    name: star_name.clone(),
                    attributes: module.attributes.clone(),
                };
                force_versions.get(&wild_name)
            });

        match forced_version_opt {
            Some(forced_ver) => {
                for dep in deps {
                    merged.push((*dep).clone().with_version_constraint(forced_ver.clone()));
                }
                retained.insert(module, forced_ver.clone());
            }
            None => {
                let from_constraints = constraints.get(&module).map(Vec::as_slice).unwrap_or(&[]);
                if deps.len() == 1 && from_constraints.is_empty() {
                    let single = deps[0];
                    retained.insert(module, single.version_constraint.clone());
                    merged.push(single.clone());
                } else {
                    let mut versions0: Vec<VersionConstraint> =
                        deps.iter().map(|d| d.version_constraint.clone()).collect();
                    versions0.extend(from_constraints.iter().cloned());
                    let strategy =
                        reconciliation.map_or(ConstraintReconciliation::Default, |f| f(&module));
                    match strategy.reconcile(&versions0) {
                        Some(reconciled) => {
                            for dep in deps {
                                merged.push(
                                    (*dep).clone().with_version_constraint(reconciled.clone()),
                                );
                            }
                            retained.insert(module, reconciled);
                        }
                        None => {
                            for dep in deps {
                                conflicts.push((*dep).clone());
                            }
                        }
                    }
                }
            }
        }
    }

    (conflicts, merged, retained)
}

fn dict_for_override_map(
    raw_overrides: &Overrides,
    versions_grouped: &HashMap<DependencyManagementKey, Vec<String>>,
    force_dep_mgmt_versions: bool,
    kept_dependency_management: &Overrides,
) -> Overrides {
    let mut map: BTreeMap<DependencyManagementKey, DependencyManagementValues> = BTreeMap::new();
    for (k, v) in kept_dependency_management.map() {
        let clear_version = !force_dep_mgmt_versions
            && !raw_overrides.contains(k)
            && versions_grouped
                .get(k)
                .is_some_and(|vers| vers.iter().any(|ver| ver != v.version_constraint.as_str()));

        let new_version = if clear_version {
            VersionConstraint::empty()
        } else {
            v.version_constraint.clone()
        };

        let values = DependencyManagementValues {
            config: Configuration::empty(),
            version_constraint: new_version,
            minimized_exclusions: v.minimized_exclusions.clone(),
            optional: None,
            global: false,
        };
        map.insert(k.clone(), values);
    }
    raw_overrides.add(&Overrides::from_raw_map(map))
}

/// Applies `<dependencyManagement>` overrides to `raw_dependencies`.
#[must_use]
pub fn deps_with_dependency_management<F>(
    raw_dependencies: &[(Configuration, Dependency)],
    properties: &[(String, String)],
    raw_overrides_opt: Option<&Overrides>,
    raw_dependency_management: &Overrides,
    force_dep_mgmt_versions: bool,
    ignore_optional_from_dep_mgmt: bool,
    keep_config: F,
) -> Vec<(Configuration, Dependency)>
where
    F: Fn(&Configuration) -> bool,
{
    let lookup = LayeredProperties::new(vec![properties]);
    let dependencies = with_properties_deps(raw_dependencies, &lookup);
    let overrides_opt = raw_overrides_opt.map(|o| with_properties_overrides(o, &lookup));
    let dependency_management = with_properties_overrides(raw_dependency_management, &lookup);

    let dict_for_overrides_opt = overrides_opt.as_ref().map(|raw_overrides| {
        let mut versions_grouped: HashMap<DependencyManagementKey, Vec<String>> = HashMap::new();
        for (cfg, dep) in &dependencies {
            if (cfg.is_empty() || keep_config(cfg)) && !dep.version_constraint.as_str().is_empty() {
                let key = dep.dep_management_key();
                if !raw_overrides.contains(&key) {
                    versions_grouped
                        .entry(key)
                        .or_default()
                        .push(dep.version_constraint.as_str().to_owned());
                }
            }
        }
        let kept_dep_mgmt =
            dependency_management.filter(|_, v| v.config.is_empty() || keep_config(&v.config));
        dict_for_override_map(
            raw_overrides,
            &versions_grouped,
            force_dep_mgmt_versions,
            &kept_dep_mgmt,
        )
    });

    let overrides_or_empty = overrides_opt.as_ref();

    dependencies
        .into_iter()
        .map(|(variant0, dep0)| {
            let mut variant = variant0;
            let mut dep = dep0;
            let key = dep.dep_management_key();

            let dict_val = match overrides_or_empty.and_then(|o| o.get(&key)) {
                None => dependency_management.get(&key).cloned(),
                Some(prev) => match dependency_management.get(&key) {
                    None => Some(prev.clone()),
                    Some(values) => Some(prev.or_else(values)),
                },
            };

            if let Some(mgmt_values) = dict_val {
                let use_managed_version = !mgmt_values.version_constraint.as_str().is_empty()
                    && (force_dep_mgmt_versions
                        || overrides_opt.is_none()
                        || dep.version_constraint.as_str().is_empty()
                        || overrides_opt.as_ref().is_some_and(|o| o.contains(&key)));
                if use_managed_version {
                    dep = dep.with_version_constraint(mgmt_values.version_constraint);
                }
                if !mgmt_values.minimized_exclusions.is_empty() {
                    let new_excl = dep
                        .minimized_exclusions
                        .join(&mgmt_values.minimized_exclusions);
                    if dep.minimized_exclusions != new_excl {
                        dep.minimized_exclusions = new_excl;
                    }
                }
            }

            if let Some(mgmt_values) = dependency_management.get(&key) {
                if !mgmt_values.config.is_empty() && variant.is_empty() {
                    variant = mgmt_values.config.clone();
                }
                if !ignore_optional_from_dep_mgmt
                    && mgmt_values.optional == Some(true)
                    && dep.optional != Some(true)
                {
                    dep.optional = mgmt_values.optional;
                }
            }

            if let Some(dict_for_overrides) = &dict_for_overrides_opt
                && !dict_for_overrides.is_empty()
            {
                let new_overrides = dict_for_overrides.add(&dep.overrides);
                if dep.overrides != new_overrides {
                    dep.overrides = new_overrides;
                }
            }

            (variant, dep)
        })
        .collect()
}

fn parents_and_cycle<'a>(
    project: &Project,
    project_cache: &'a HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)>,
) -> (Vec<&'a Project>, Option<DependencyError>) {
    let mut acc: Vec<&'a Project> = Vec::new();
    let mut chain: Vec<ModuleVersionConstraint> = vec![(
        project.module.clone(),
        VersionConstraint::from_version(project.version.clone()),
    )];

    let mut cur_parent = project.parent.clone();
    while let Some(key) = cur_parent {
        if chain.contains(&key) {
            chain.push(key);
            return (acc, Some(DependencyError::ParentCycle(chain)));
        }
        match project_cache.get(&key) {
            Some((_, parent_proj)) => {
                acc.push(parent_proj);
                chain.push(key);
                cur_parent = parent_proj.parent.clone();
            }
            None => break,
        }
    }

    (acc, None)
}

#[allow(clippy::too_many_arguments)]
fn compute_final_dependencies(
    from: &Dependency,
    project: &Project,
    default_configuration: &Configuration,
    project_cache: &HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)>,
    keep_provided_dependencies: bool,
    force_dep_mgmt_versions: bool,
    ignore_optional_from_dep_mgmt: bool,
    enable_dependency_overrides: bool,
) -> Result<Vec<Dependency>, DependencyError> {
    let (parents0, parent_cycle_opt) = parents_and_cycle(project, project_cache);

    let mut merged_props: Vec<(String, String)> = Vec::new();
    for p in &parents0 {
        merged_props.extend(p.properties.iter().cloned());
    }
    merged_props.extend(project.properties.iter().cloned());
    merged_props.extend(static_project_properties(project));

    let project_configs: BTreeSet<Configuration> = project.configurations.keys().cloned().collect();
    let requested_cfg = if from.configuration.is_empty() {
        default_configuration
    } else {
        &from.configuration
    };
    let actual_config = actual_configuration(requested_cfg, &project_configs);

    if let Some(cycle_err) = parent_cycle_opt {
        return Err(cycle_err);
    }

    let parent_configs = parent_configurations(&actual_config, &project.configurations);
    let all_configs = project.all_configurations();
    let keep_configs = all_configs.get(&actual_config).map(|cfgs| {
        let mut set = cfgs.clone();
        if keep_provided_dependencies {
            set.insert(Configuration::provided());
        }
        set
    });

    let from_overrides = enable_dependency_overrides.then_some(&from.overrides);
    let managed = deps_with_dependency_management(
        &project.dependencies,
        &merged_props,
        from_overrides,
        &project.overrides,
        force_dep_mgmt_versions,
        ignore_optional_from_dep_mgmt,
        |cfg| match &keep_configs {
            Some(keep) => keep.contains(cfg),
            None => *cfg == actual_config,
        },
    );
    let raw_deps = with_exclusions(&managed, &from.minimized_exclusions);

    let mut result = Vec::with_capacity(raw_deps.len());
    for (variant0, dep0) in raw_deps {
        let mut dep = if from.optional == Some(true) && dep0.optional != Some(true) {
            let mut d = dep0;
            d.optional = Some(true);
            d
        } else {
            with_normalized_optional(&dep0)
        };

        let variant = if variant0.is_empty() {
            Configuration::compile()
        } else {
            variant0
        };

        if !dep.configuration.is_empty() {
            if parent_configs.contains(&variant) {
                validate_dependency_coordinates(&dep)?;
                result.push(dep);
            }
        } else if let Some(keep) = &keep_configs {
            if keep.contains(&variant) {
                dep.configuration = if actual_config == Configuration::test()
                    || actual_config == Configuration::runtime()
                {
                    Configuration::runtime()
                } else {
                    default_configuration.clone()
                };
                validate_dependency_coordinates(&dep)?;
                result.push(dep);
            }
        } else if parent_configs.contains(&variant) {
            validate_dependency_coordinates(&dep)?;
            result.push(dep);
        }
    }

    Ok(result)
}

/// Complete state of a Maven dependency resolution.
pub struct Resolution {
    pub root_dependencies: Vec<Dependency>,
    pub dependency_set: DependencySet,
    pub force_versions: HashMap<Module, VersionConstraint>,
    pub conflicts: HashSet<Dependency>,
    pub(crate) project_cache: HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)>,
    pub(crate) error_cache: HashMap<ModuleVersionConstraint, Vec<String>>,
    pub(crate) final_dependencies_cache: HashMap<Dependency, Vec<Dependency>>,
    final_dependencies_cache0: Mutex<HashMap<Dependency, Vec<Dependency>>>,
    pub filter: Option<DependencyFilterFn>,
    pub reconciliation: Option<ReconciliationFn>,
    pub os_info: ActivationOs,
    pub jdk_version: Option<Version>,
    pub user_activations: Option<BTreeMap<String, bool>>,
    pub map_dependencies: Option<DependencyMapFn>,
    pub extra_properties: Vec<(String, String)>,
    pub force_properties: BTreeMap<String, String>,
    pub default_configuration: Configuration,
    pub keep_provided_dependencies: bool,
    pub force_dep_mgmt_versions: bool,
    pub enable_dependency_overrides: bool,
    pub boms: Vec<BomDependency>,
    pub ignore_optional_from_dep_mgmt: bool,
}

impl Clone for Resolution {
    fn clone(&self) -> Self {
        // Keep the memo snapshot for solver transitions, but isolate future
        // queries so a clone can never populate the original's pending entries.
        let mut cloned = self.copy_with_cache(
            self.dependency_set.clone(),
            self.conflicts.clone(),
            self.error_cache.clone(),
            self.final_dependencies_cache.clone(),
        );
        if let Ok(pending) = self.final_dependencies_cache0.lock() {
            cloned.final_dependencies_cache0 = Mutex::new(pending.clone());
        }
        cloned
    }
}

impl std::fmt::Debug for Resolution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolution")
            .field("root_dependencies", &self.root_dependencies)
            .field("dependency_set", &self.dependency_set)
            .field("force_versions", &self.force_versions)
            .field("conflicts", &self.conflicts)
            .field("project_cache_len", &self.project_cache.len())
            .field("error_cache", &self.error_cache)
            .field("default_configuration", &self.default_configuration)
            .field("boms", &self.boms)
            .finish()
    }
}

impl PartialEq for Resolution {
    fn eq(&self, other: &Self) -> bool {
        self.root_dependencies == other.root_dependencies
            && self.dependency_set == other.dependency_set
            && self.force_versions == other.force_versions
            && self.conflicts == other.conflicts
            && self.project_cache == other.project_cache
            && self.error_cache == other.error_cache
            && self.final_dependencies_cache == other.final_dependencies_cache
            && self.os_info == other.os_info
            && self.jdk_version == other.jdk_version
            && self.user_activations == other.user_activations
            && self.extra_properties == other.extra_properties
            && self.force_properties == other.force_properties
            && self.default_configuration == other.default_configuration
            && self.keep_provided_dependencies == other.keep_provided_dependencies
            && self.force_dep_mgmt_versions == other.force_dep_mgmt_versions
            && self.enable_dependency_overrides == other.enable_dependency_overrides
            && self.boms == other.boms
            && self.ignore_optional_from_dep_mgmt == other.ignore_optional_from_dep_mgmt
    }
}

impl Eq for Resolution {}

impl Default for Resolution {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolution {
    /// Creates an empty [`Resolution`] with Coursier's default configuration (`default(runtime)`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            root_dependencies: Vec::new(),
            dependency_set: DependencySet::empty(),
            force_versions: HashMap::new(),
            conflicts: HashSet::new(),
            project_cache: HashMap::new(),
            error_cache: HashMap::new(),
            final_dependencies_cache: HashMap::new(),
            final_dependencies_cache0: Mutex::default(),
            filter: None,
            reconciliation: None,
            os_info: ActivationOs::empty(),
            jdk_version: None,
            user_activations: None,
            map_dependencies: None,
            extra_properties: Vec::new(),
            force_properties: BTreeMap::new(),
            default_configuration: Configuration::default_runtime(),
            keep_provided_dependencies: false,
            force_dep_mgmt_versions: false,
            enable_dependency_overrides: true,
            boms: Vec::new(),
            ignore_optional_from_dep_mgmt: false,
        }
    }

    #[must_use]
    pub fn with_root_dependencies(mut self, deps: Vec<Dependency>) -> Self {
        self.root_dependencies = deps;
        self
    }

    #[must_use]
    pub fn with_dependencies(mut self, deps: HashSet<Dependency>) -> Self {
        self.dependency_set = self.dependency_set.set_values(deps);
        self
    }

    #[must_use]
    pub fn with_force_versions(
        mut self,
        force_versions: HashMap<Module, VersionConstraint>,
    ) -> Self {
        self.force_versions = force_versions;
        self
    }

    #[must_use]
    pub fn with_filter(mut self, filter: Option<DependencyFilterFn>) -> Self {
        self.filter = filter;
        self.clear_final_dependencies_cache()
    }

    /// Returns cached fetched projects keyed by `(Module, VersionConstraint)`.
    #[must_use]
    pub fn project_cache(&self) -> &HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)> {
        &self.project_cache
    }

    /// Mutable access to the cached project entries for test fixtures.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn project_cache_mut(
        &mut self,
    ) -> &mut HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)> {
        &mut self.project_cache
    }

    /// Returns cached per-module metadata fetch errors keyed by `(Module, VersionConstraint)`.
    #[must_use]
    pub fn error_cache(&self) -> &HashMap<ModuleVersionConstraint, Vec<String>> {
        &self.error_cache
    }

    /// Returns memoized transitive dependency lists keyed by [`Dependency`].
    #[must_use]
    pub fn final_dependencies_cache(&self) -> &HashMap<Dependency, Vec<Dependency>> {
        &self.final_dependencies_cache
    }

    #[must_use]
    pub fn with_reconciliation(mut self, reconciliation: Option<ReconciliationFn>) -> Self {
        self.reconciliation = reconciliation;
        self
    }

    #[must_use]
    pub fn with_user_activations(
        mut self,
        user_activations: Option<BTreeMap<String, bool>>,
    ) -> Self {
        self.user_activations = user_activations;
        self
    }

    #[must_use]
    pub fn with_os_info(mut self, os_info: ActivationOs) -> Self {
        self.os_info = os_info;
        self
    }

    #[must_use]
    pub fn with_jdk_version(mut self, jdk_version: Option<Version>) -> Self {
        self.jdk_version = jdk_version;
        self
    }

    #[must_use]
    pub fn with_map_dependencies(mut self, map_dependencies: Option<DependencyMapFn>) -> Self {
        self.map_dependencies = map_dependencies;
        self.clear_final_dependencies_cache()
    }

    #[must_use]
    pub fn with_extra_properties(mut self, extra_properties: Vec<(String, String)>) -> Self {
        self.extra_properties = extra_properties;
        self
    }

    #[must_use]
    pub fn with_force_properties(mut self, force_properties: BTreeMap<String, String>) -> Self {
        self.force_properties = force_properties;
        self
    }

    #[must_use]
    pub fn with_default_configuration(mut self, default_configuration: Configuration) -> Self {
        self.default_configuration = default_configuration;
        self.clear_final_dependencies_cache()
    }

    #[must_use]
    pub fn with_keep_provided_dependencies(mut self, keep: bool) -> Self {
        self.keep_provided_dependencies = keep;
        self.clear_final_dependencies_cache()
    }

    #[must_use]
    pub fn with_force_dep_mgmt_versions(mut self, force: bool) -> Self {
        self.force_dep_mgmt_versions = force;
        self.clear_final_dependencies_cache()
    }

    #[must_use]
    pub fn with_enable_dependency_overrides(mut self, enable: bool) -> Self {
        self.enable_dependency_overrides = enable;
        self.clear_final_dependencies_cache()
    }

    #[must_use]
    pub fn with_boms(mut self, boms: Vec<BomDependency>) -> Self {
        self.boms = boms;
        self
    }

    #[must_use]
    pub fn with_ignore_optional_from_dep_mgmt(mut self, ignore: bool) -> Self {
        self.ignore_optional_from_dep_mgmt = ignore;
        self.clear_final_dependencies_cache()
    }

    /// Clears `project_cache`, `error_cache`, and `final_dependencies_cache` (useful in tests).
    #[must_use]
    pub fn clear_caches(mut self) -> Self {
        self.project_cache.clear();
        self.error_cache.clear();
        self.final_dependencies_cache.clear();
        self.final_dependencies_cache0 = Mutex::default();
        self
    }

    /// Clears `final_dependencies_cache`.
    #[must_use]
    pub fn clear_final_dependencies_cache(mut self) -> Self {
        self.final_dependencies_cache.clear();
        self.final_dependencies_cache0 = Mutex::default();
        self
    }

    /// Clears overrides maps on active dependencies (useful in tests).
    #[must_use]
    pub fn clear_dependency_overrides(self) -> Self {
        let deps = self
            .dependency_set
            .set()
            .iter()
            .map(|d| d.clone().clear_overrides())
            .collect();
        self.with_dependencies(deps)
    }

    /// Returns the active dependency set.
    #[must_use]
    pub fn dependencies(&self) -> &HashSet<Dependency> {
        self.dependency_set.set()
    }

    fn flush_final_dependencies_cache(&self) -> HashMap<Dependency, Vec<Dependency>> {
        let mut combined = self.final_dependencies_cache.clone();
        if let Ok(guard) = self.final_dependencies_cache0.lock() {
            for (k, v) in &*guard {
                combined.insert(k.clone(), v.clone());
            }
        }
        combined
    }

    fn copy_with_cache(
        &self,
        dependency_set: DependencySet,
        conflicts: HashSet<Dependency>,
        error_cache: HashMap<ModuleVersionConstraint, Vec<String>>,
        final_dependencies_cache: HashMap<Dependency, Vec<Dependency>>,
    ) -> Self {
        Self {
            root_dependencies: self.root_dependencies.clone(),
            dependency_set,
            force_versions: self.force_versions.clone(),
            conflicts,
            project_cache: self.project_cache.clone(),
            error_cache,
            final_dependencies_cache,
            final_dependencies_cache0: Mutex::default(),
            filter: self.filter.clone(),
            reconciliation: self.reconciliation.clone(),
            os_info: self.os_info.clone(),
            jdk_version: self.jdk_version.clone(),
            user_activations: self.user_activations.clone(),
            map_dependencies: self.map_dependencies.clone(),
            extra_properties: self.extra_properties.clone(),
            force_properties: self.force_properties.clone(),
            default_configuration: self.default_configuration.clone(),
            keep_provided_dependencies: self.keep_provided_dependencies,
            force_dep_mgmt_versions: self.force_dep_mgmt_versions,
            enable_dependency_overrides: self.enable_dependency_overrides,
            boms: self.boms.clone(),
            ignore_optional_from_dep_mgmt: self.ignore_optional_from_dep_mgmt,
        }
    }

    /// Mutates `error_cache` in place after flushing interior caches.
    pub fn add_to_error_cache_mut<I>(&mut self, entries: I)
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, Vec<String>)>,
    {
        self.error_cache.extend(entries);
        self.final_dependencies_cache = self.flush_final_dependencies_cache();
        self.final_dependencies_cache0 = Mutex::default();
    }

    /// Adds error entries to `error_cache`.
    #[must_use]
    pub fn add_to_error_cache<I>(&self, entries: I) -> Self
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, Vec<String>)>,
    {
        let mut next = self.clone();
        next.add_to_error_cache_mut(entries);
        next
    }

    /// Mutates `project_cache` in place after processing POMs, avoiding cloning `project_cache`.
    ///
    /// # Panics
    /// Panics if a project key already present in `project_cache` is added again.
    pub fn add_to_project_cache_mut<I>(&mut self, projects: I)
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, (ArtifactSourceRef, Project))>,
    {
        let items: Vec<_> = projects.into_iter().collect();
        if items.is_empty() {
            return;
        }
        for (mod_ver, _) in &items {
            assert!(
                !self.project_cache.contains_key(mod_ver),
                "Project already added in resolution: {}:{}",
                mod_ver.0.repr(),
                mod_ver.1.as_str()
            );
        }

        let mut processed_entries = Vec::with_capacity(items.len());
        for (mod_ver, (source, mut proj)) in items {
            let mut merged_props = self.extra_properties.clone();
            merged_props.extend(
                proj.properties
                    .into_iter()
                    .filter(|(k, _)| !self.force_properties.contains_key(k)),
            );
            merged_props.extend(
                self.force_properties
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            proj.properties = merged_props;

            let processed = self.with_dependency_management(&proj);
            processed_entries.push((mod_ver, (source, processed)));
        }

        self.project_cache.extend(processed_entries);
        self.final_dependencies_cache = self.flush_final_dependencies_cache();
        self.final_dependencies_cache0 = Mutex::default();
    }

    /// Processes and adds fetched `(ArtifactSourceRef, Project)` entries to `project_cache`.
    ///
    /// # Panics
    /// Panics if a project key already present in `project_cache` is added again.
    #[must_use]
    pub fn add_to_project_cache<I>(&self, projects: I) -> Self
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, (ArtifactSourceRef, Project))>,
    {
        let mut next = self.clone();
        next.add_to_project_cache_mut(projects);
        next
    }

    /// Direct parent / imported BOM coordinates needed to finalize `project`.
    #[must_use]
    pub fn dependency_management_requirements(
        &self,
        project: &Project,
    ) -> HashSet<ModuleVersionConstraint> {
        if let Some(parent_key) = &project.parent
            && !self.project_cache.contains_key(parent_key)
            && !self.error_cache.contains_key(parent_key)
        {
            let mut out = HashSet::new();
            out.insert(parent_key.clone());
            return out;
        }

        let (parents0, _) = parents_and_cycle(project, &self.project_cache);
        let mut parent_properties = Vec::new();
        for p in &parents0 {
            parent_properties.extend(p.properties.iter().cloned());
        }

        let active_profs = if project.profiles.is_empty() {
            Vec::new()
        } else {
            let mut approx_props = parent_properties.clone();
            approx_props.extend(project_properties(project));
            let approx_map = resolve_properties_map(&approx_props);
            active_profiles(
                project,
                &approx_map,
                &self.os_info,
                self.jdk_version.as_ref(),
                self.user_activations.as_ref(),
            )
        };

        let mut project_props = project.properties.clone();
        for prof in &active_profs {
            for (k, v) in &prof.properties {
                project_props.push((k.clone(), v.clone()));
            }
        }
        let static_props = static_project_properties(project);
        let lookup =
            LayeredProperties::new(vec![&parent_properties, &project_props, &static_props]);

        let mut all_deps = project.dependencies.clone();
        all_deps.extend(project.dependency_management.iter().cloned());
        for prof in &active_profs {
            all_deps.extend(prof.dependencies.iter().cloned());
            all_deps.extend(prof.dependency_management.iter().cloned());
        }

        all_deps
            .iter()
            .filter_map(|entry| {
                let (cfg, dep) = with_properties_dep(entry, &lookup);
                if cfg == Configuration::import() {
                    Some(dep.module_version_constraint())
                } else {
                    None
                }
            })
            .collect()
    }

    /// Transitive closure of parent POMs and imported BOMs still missing from cache for `project`.
    #[must_use]
    pub fn dependency_management_missing(
        &self,
        project: &Project,
    ) -> HashSet<ModuleVersionConstraint> {
        let mut to_check = self.dependency_management_requirements(project);
        let mut done: HashSet<ModuleVersionConstraint> = HashSet::new();
        done.insert((
            project.module.clone(),
            VersionConstraint::from_version(project.version.clone()),
        ));
        let mut missing: HashSet<ModuleVersionConstraint> = HashSet::new();

        while !to_check.is_empty() {
            to_check.retain(|k| !done.contains(k) && !missing.contains(k));
            if to_check.is_empty() {
                break;
            }

            let current: Vec<ModuleVersionConstraint> = to_check.drain().collect();
            let mut next_reqs = Vec::new();
            let mut has_in_cache_or_err = false;

            for key in &current {
                if let Some((_, cached_proj)) = self.project_cache.get(key) {
                    has_in_cache_or_err = true;
                    next_reqs.extend(self.dependency_management_requirements(cached_proj));
                    done.insert(key.clone());
                } else if self.error_cache.contains_key(key) {
                    has_in_cache_or_err = true;
                    done.insert(key.clone());
                }
            }

            if has_in_cache_or_err {
                for key in current {
                    if !done.contains(&key) {
                        to_check.insert(key);
                    }
                }
                to_check.extend(next_reqs);
            } else {
                missing.extend(current);
            }
        }

        missing
    }

    /// Applies profile activation, parent inheritance, imported BOMs, and property substitution
    /// to `project` using what is currently in `project_cache`.
    #[must_use]
    pub fn with_dependency_management(&self, project: &Project) -> Project {
        let (parents0, _) = parents_and_cycle(project, &self.project_cache);
        let mut parent_properties = Vec::new();
        for p in &parents0 {
            parent_properties.extend(p.properties.iter().cloned());
        }

        let active_profs = if project.profiles.is_empty() {
            Vec::new()
        } else {
            let mut approx_props = parent_properties.clone();
            approx_props.extend(project_properties(project));
            let approx_map = resolve_properties_map(&approx_props);
            active_profiles(
                project,
                &approx_map,
                &self.os_info,
                self.jdk_version.as_ref(),
                self.user_activations.as_ref(),
            )
        };

        let mut project0_props = project.properties.clone();
        for prof in &active_profs {
            for (k, v) in &prof.properties {
                project0_props.push((k.clone(), v.clone()));
            }
        }
        let static_props = static_project_properties(project);
        let lookup =
            LayeredProperties::new(vec![&parent_properties, &project0_props, &static_props]);

        let mut dep_slices = vec![project.dependencies.clone()];
        for prof in &active_profs {
            dep_slices.push(prof.dependencies.clone());
        }
        let dependencies0 = add_dependencies(&dep_slices);
        let mut import_deps = Vec::new();
        let mut standard_deps = Vec::new();
        for entry in dependencies0 {
            let (cfg0, dep0) = with_properties_dep(&entry, &lookup);
            if cfg0 == Configuration::import() {
                import_deps.push(dep0);
            } else {
                standard_deps.push(entry);
            }
        }

        let mut dep_mgmt_slices = vec![project.dependency_management.clone()];
        for prof in &active_profs {
            dep_mgmt_slices.push(prof.dependency_management.clone());
        }
        let dependencies_mgmt0 = add_dependencies(&dep_mgmt_slices);
        let mut import_deps_mgmt = Vec::new();
        for entry in &dependencies_mgmt0 {
            let (cfg0, dep0) = with_properties_dep(entry, &lookup);
            if cfg0 == Configuration::import() {
                import_deps_mgmt.push(dep0);
            }
        }

        let all_import_deps: Vec<(Module, VersionConstraint, bool)> = import_deps
            .iter()
            .chain(import_deps_mgmt.iter())
            .map(|d| {
                (
                    d.module.clone(),
                    d.version_constraint.clone(),
                    d.endorse_strict_versions,
                )
            })
            .collect();

        let retained_parent_projects: Vec<&Project> = project
            .parent
            .as_ref()
            .and_then(|key| self.project_cache.get(key).map(|(_, p)| p))
            .into_iter()
            .collect();

        let retained_import_projects: Vec<(&Project, bool)> = all_import_deps
            .into_iter()
            .filter_map(|(m, v, endorse)| {
                self.project_cache.get(&(m, v)).map(|(_, p)| (p, endorse))
            })
            .collect();

        let mut override_inputs: Vec<Overrides> = Vec::new();

        let add_dep_mgmt_slice = |entries: Vec<(Configuration, Dependency)>,
                                  out: &mut Vec<Overrides>| {
            let non_import: Vec<_> = entries
                .into_iter()
                .filter(|(cfg, _)| *cfg != Configuration::import())
                .collect();
            if non_import.is_empty() {
                return;
            }
            let mut map: BTreeMap<DependencyManagementKey, DependencyManagementValues> =
                BTreeMap::new();
            for (cfg, dep) in non_import {
                let key = dep.dep_management_key();
                let incoming = DependencyManagementValues::from_dependency(cfg, &dep);
                match map.get_mut(&key) {
                    Some(prev) => {
                        if self.enable_dependency_overrides {
                            *prev = prev.or_else(&incoming);
                        }
                    }
                    None => {
                        map.insert(key, incoming);
                    }
                }
            }
            let ov = Overrides::new(map);
            if !ov.is_empty() {
                out.push(ov);
            }
        };

        add_dep_mgmt_slice(project.dependency_management.clone(), &mut override_inputs);
        for prof in &active_profs {
            add_dep_mgmt_slice(prof.dependency_management.clone(), &mut override_inputs);
        }

        for (p, endorse_strict) in &retained_import_projects {
            let p_static = static_project_properties(p);
            let p_lookup = LayeredProperties::new(vec![&p.properties, &p_static]);
            let mut ov = with_properties_overrides(&p.overrides, &p_lookup);
            if *endorse_strict {
                ov = ov.enforce_global_strict_versions();
            }
            if !ov.is_empty() {
                override_inputs.push(ov);
            }
        }

        for p in &retained_parent_projects {
            let p_static = static_project_properties(p);
            let p_lookup = LayeredProperties::new(vec![&p_static]);
            let ov = with_properties_overrides(&p.overrides, &p_lookup);
            if !ov.is_empty() {
                override_inputs.push(ov);
            }
        }

        let dep_mgmt = Overrides::add_all(override_inputs.iter());

        let new_module = if project.module.has_properties() {
            let new_name = project.module.name.substitute(&lookup, false);
            if new_name == project.module.name {
                project.module.clone()
            } else {
                Module {
                    organization: project.module.organization.clone(),
                    name: new_name,
                    attributes: project.module.attributes.clone(),
                }
            }
        } else {
            project.module.clone()
        };

        let new_packaging = project
            .packaging
            .as_ref()
            .map(|pkg| pkg.substitute(&lookup, false));
        let new_version =
            Version::new(apply_substitution(project.version.as_str(), &lookup, false));

        for parent_proj in &retained_parent_projects {
            standard_deps.extend(parent_proj.dependencies.iter().cloned());
        }

        let mut final_properties = Vec::new();
        for parent_proj in &retained_parent_projects {
            final_properties.extend(parent_proj.properties.iter().cloned());
        }
        final_properties.extend(project0_props);

        let mut updated = project.clone();
        updated.module = new_module;
        updated.packaging = new_packaging;
        updated.version = new_version;
        updated.dependencies = standard_deps;
        updated.dependency_management = Vec::new();
        updated.overrides = dep_mgmt;
        updated.properties = final_properties;
        updated
    }

    fn final_dependencies0(&self, dep: &Dependency) -> Result<Vec<Dependency>, DependencyError> {
        if !dep.transitive {
            return Ok(Vec::new());
        }

        if let Some(cached) = self.final_dependencies_cache.get(dep) {
            return Ok(cached.clone());
        }
        if let Ok(guard) = self.final_dependencies_cache0.lock()
            && let Some(cached) = guard.get(dep)
        {
            return Ok(cached.clone());
        }

        let Some((_, proj)) = self.project_cache.get(&dep.module_version_constraint()) else {
            return Ok(Vec::new());
        };

        let mut res = compute_final_dependencies(
            dep,
            proj,
            &self.default_configuration,
            &self.project_cache,
            self.keep_provided_dependencies,
            self.force_dep_mgmt_versions,
            self.ignore_optional_from_dep_mgmt,
            self.enable_dependency_overrides,
        )?;

        match &self.filter {
            Some(f) => res.retain(|d| f(d)),
            None => res.retain(default_filter),
        }
        if let Some(map_fn) = &self.map_dependencies {
            res = res.into_iter().map(|d| map_fn(d)).collect();
        }

        if let Ok(mut guard) = self.final_dependencies_cache0.lock() {
            guard.insert(dep.clone(), res.clone());
        }

        Ok(res)
    }

    fn all_bom_module_versions(&self) -> Vec<BomDependency> {
        let mut out = self.boms.clone();
        for dep in &self.root_dependencies {
            out.extend(dep.bom_dependencies.iter().cloned());
        }
        out
    }

    fn bom_entries(&self, bom_deps: &[BomDependency]) -> Overrides {
        let mut overrides_list = Vec::new();
        for bom_dep in bom_deps {
            let key = (bom_dep.module.clone(), bom_dep.version_constraint.clone());
            let Some((_, bom_project)) = self.project_cache.get(&key) else {
                continue;
            };
            let bom_cfg_keys: BTreeSet<Configuration> =
                bom_project.configurations.keys().cloned().collect();
            let requested = if bom_dep.config.is_empty() {
                &self.default_configuration
            } else {
                &bom_dep.config
            };
            let bom_config0 = actual_configuration(requested, &bom_cfg_keys);
            let all_cfgs = bom_project.all_configurations();
            let mut keep_configs = all_cfgs.get(&bom_config0).cloned().unwrap_or_default();
            keep_configs.insert(bom_config0);

            let retained = bom_project
                .overrides
                .filter(|_, v| v.config.is_empty() || keep_configs.contains(&v.config));
            let props = project_properties(bom_project);
            let lookup = LayeredProperties::new(vec![&props]);
            let substituted = with_properties_overrides(&retained, &lookup);
            if !substituted.is_empty() {
                overrides_list.push(substituted);
            }
        }
        Overrides::add_all(overrides_list.iter())
    }

    #[must_use]
    pub fn bom_dep_mgmt_overrides(&self) -> Overrides {
        self.bom_entries(&self.boms)
    }

    #[must_use]
    pub fn has_all_boms(&self) -> bool {
        self.all_bom_module_versions().iter().all(|bom| {
            self.project_cache
                .contains_key(&(bom.module.clone(), bom.version_constraint.clone()))
        })
    }

    #[must_use]
    pub fn processed_root_dependencies(&self) -> Vec<Dependency> {
        if !self.has_all_boms() {
            return Vec::new();
        }
        let global_bom_overrides = self.bom_dep_mgmt_overrides();

        let with_default: Vec<Dependency> = self
            .root_dependencies
            .iter()
            .map(|dep| {
                with_normalized_optional(&with_default_config(dep, &self.default_configuration))
            })
            .collect();

        let after_global: Vec<Dependency> = if global_bom_overrides.is_empty() {
            with_default
        } else {
            with_default
                .into_iter()
                .map(|root_dep| {
                    let mut root_dep0 = root_dep.add_overrides(&global_bom_overrides);
                    if root_dep0.version_constraint.as_str().is_empty()
                        && let Some(values) =
                            global_bom_overrides.get(&root_dep0.dep_management_key())
                    {
                        root_dep0.version_constraint = values.version_constraint.clone();
                    }
                    root_dep0
                })
                .collect()
        };

        after_global
            .into_iter()
            .map(|root_dep| {
                let dep_bom_mgmt = self.bom_entries(&root_dep.bom_dependencies);
                let forced_boms: Vec<BomDependency> = root_dep
                    .bom_dependencies
                    .iter()
                    .filter(|b| b.force_override_versions)
                    .cloned()
                    .collect();
                let override_bom_mgmt = self.bom_entries(&forced_boms);
                let mut root_dep0 = root_dep.add_overrides(&dep_bom_mgmt);
                let key = root_dep0.dep_management_key();
                if let Some(override_values) = override_bom_mgmt.get(&key) {
                    root_dep0.version_constraint = override_values.version_constraint.clone();
                } else if root_dep0.version_constraint.as_str().is_empty()
                    && let Some(values) = dep_bom_mgmt.get(&key)
                {
                    root_dep0.version_constraint = values.version_constraint.clone();
                }
                root_dep0
            })
            .collect()
    }

    /// Returns `(errors, transitive_dependencies)` computed from what is currently cached.
    #[must_use]
    pub fn transitive_dependencies_and_errors(
        &self,
    ) -> (Vec<(Dependency, DependencyError)>, Vec<Dependency>) {
        let mut errors = Vec::new();
        let mut deps = Vec::new();
        for dep in self.dependency_set.minimized_set() {
            if self.conflicts.contains(&dep) {
                continue;
            }
            match self.final_dependencies0(&dep) {
                Ok(tr_deps) => deps.extend(tr_deps),
                Err(err) => errors.push((dep, err)),
            }
        }
        (errors, deps)
    }

    #[must_use]
    pub fn next_dependencies_and_conflicts(
        &self,
    ) -> (
        Vec<Dependency>,
        Vec<Dependency>,
        HashMap<Module, VersionConstraint>,
    ) {
        let mut all_deps = self.processed_root_dependencies();
        all_deps.extend(self.transitive_dependencies_and_errors().1);
        merge(
            &all_deps,
            &self.force_versions,
            self.reconciliation.as_ref(),
            false,
        )
    }

    /// Reconciled version constraints mapped by module.
    #[must_use]
    pub fn reconciled_versions(&self) -> HashMap<Module, VersionConstraint> {
        self.next_dependencies_and_conflicts().2
    }

    /// Actual resolved versions mapped by module.
    ///
    /// Falls back to `generate_string()` if a reconciled module isn't in `project_cache`
    /// (for example on an incomplete or errored resolution).
    #[must_use]
    pub fn retained_versions(&self) -> HashMap<Module, Version> {
        self.retained_versions_loose()
    }

    /// Same as [`Resolution::retained_versions`], falling back to `generate_string()`
    /// if a module isn't in `project_cache` (useful for failed resolutions).
    #[must_use]
    pub fn retained_versions_loose(&self) -> HashMap<Module, Version> {
        self.reconciled_versions()
            .into_iter()
            .map(|(m, v)| {
                let actual = self
                    .project_cache
                    .get(&(m.clone(), v.clone()))
                    .map(|(_, proj)| proj.actual_version_or_version().clone())
                    .unwrap_or_else(|| Version::new(v.generate_string()));
                (m, actual)
            })
            .collect()
    }

    /// Module/constraint pairs needed next that are present in neither `project_cache` nor `error_cache`.
    #[must_use]
    pub fn missing_from_cache(&self) -> HashSet<ModuleVersionConstraint> {
        let boms = self
            .all_bom_module_versions()
            .into_iter()
            .map(|b| (b.module, b.version_constraint));
        let deps = self
            .dependency_set
            .set()
            .iter()
            .map(Dependency::module_version_constraint);
        let (_, next_deps, _) = self.next_dependencies_and_conflicts();
        let next_mods = next_deps.into_iter().map(|d| d.module_version_constraint());

        boms.chain(deps)
            .chain(next_mods)
            .filter(|k| !self.project_cache.contains_key(k) && !self.error_cache.contains_key(k))
            .collect()
    }

    fn reverse_dependencies(
        &self,
        updated_conflicts: &[Dependency],
        updated_deps: &[Dependency],
    ) -> HashMap<Dependency, Vec<Dependency>> {
        let known_deps: HashSet<Dependency> = updated_deps
            .iter()
            .chain(updated_conflicts.iter())
            .map(|d| d.clone().clear_version())
            .collect();

        let mut grouped: HashMap<Dependency, Vec<Dependency>> = HashMap::new();
        for dep in updated_deps {
            if let Ok(tr_deps) = self.final_dependencies0(dep) {
                for tr_dep in tr_deps {
                    let key = tr_dep.clear_version();
                    if known_deps.contains(&key) {
                        grouped
                            .entry(key)
                            .or_default()
                            .push(dep.clone().clear_version());
                    }
                }
            }
        }
        grouped
    }

    fn remaining_dependencies(
        &self,
        updated_conflicts: &[Dependency],
        updated_deps: &[Dependency],
    ) -> HashSet<Dependency> {
        let root_deps_cleared: HashSet<Dependency> = self
            .processed_root_dependencies()
            .into_iter()
            .map(Dependency::clear_version)
            .collect();

        let mut rev = self.reverse_dependencies(updated_conflicts, updated_deps);
        loop {
            let mut removed_any = false;
            rev.retain(|k, v| {
                let drop = v.is_empty() && !root_deps_cleared.contains(k);
                if drop {
                    removed_any = true;
                }
                !drop
            });
            if !removed_any {
                break;
            }
            let remaining_keys: HashSet<Dependency> = rev.keys().cloned().collect();
            for brought_by in rev.values_mut() {
                brought_by.retain(|x| remaining_keys.contains(x) || root_deps_cleared.contains(x));
            }
        }

        let mut out = root_deps_cleared;
        out.extend(rev.into_keys());
        out
    }

    /// Next active dependency set stripped of unreachable entries.
    #[must_use]
    pub fn new_dependencies(&self) -> HashSet<Dependency> {
        let (updated_conflicts, updated_deps, _) = self.next_dependencies_and_conflicts();
        let remaining = self.remaining_dependencies(&updated_conflicts, &updated_deps);
        updated_deps
            .into_iter()
            .filter(|dep| remaining.contains(&dep.clone().clear_version()))
            .collect()
    }

    /// Returns `true` when no metadata is missing and the resolution has reached a fixpoint.
    #[must_use]
    pub fn is_done(&self) -> bool {
        if !self.missing_from_cache().is_empty() {
            return false;
        }
        let (next_conflicts, next_deps, _) = self.next_dependencies_and_conflicts();
        let remaining = self.remaining_dependencies(&next_conflicts, &next_deps);
        let new_deps: HashSet<Dependency> = next_deps
            .into_iter()
            .filter(|dep| remaining.contains(&dep.clone().clear_version()))
            .collect();
        let next_conflicts_set: HashSet<Dependency> = next_conflicts.into_iter().collect();
        let mut combined = new_deps;
        combined.extend(next_conflicts_set.iter().cloned());

        *self.dependency_set.set() == combined && self.conflicts == next_conflicts_set
    }

    /// Advances the pure resolution graph until either done or metadata is missing.
    #[must_use]
    pub fn next_if_no_missing(&self) -> Self {
        let mut cur = self.copy_with_cache(
            self.dependency_set.clone(),
            self.conflicts.clone(),
            self.error_cache.clone(),
            self.flush_final_dependencies_cache(),
        );

        loop {
            let (next_conflicts, next_deps, _) = cur.next_dependencies_and_conflicts();

            let has_missing = cur
                .all_bom_module_versions()
                .into_iter()
                .map(|b| (b.module, b.version_constraint))
                .chain(
                    cur.dependency_set
                        .set()
                        .iter()
                        .map(Dependency::module_version_constraint),
                )
                .chain(next_deps.iter().map(Dependency::module_version_constraint))
                .any(|k| !cur.project_cache.contains_key(&k) && !cur.error_cache.contains_key(&k));

            if has_missing {
                return cur;
            }

            let remaining = cur.remaining_dependencies(&next_conflicts, &next_deps);
            let new_deps: HashSet<Dependency> = next_deps
                .into_iter()
                .filter(|dep| remaining.contains(&dep.clone().clear_version()))
                .collect();
            let next_conflicts_set: HashSet<Dependency> = next_conflicts.into_iter().collect();
            let mut combined = new_deps;
            combined.extend(next_conflicts_set.iter().cloned());

            if *cur.dependency_set.set() == combined && cur.conflicts == next_conflicts_set {
                return cur;
            }

            cur.dependency_set = cur.dependency_set.set_values(combined);
            cur.conflicts = next_conflicts_set;
            cur.final_dependencies_cache = cur.flush_final_dependencies_cache();
            cur.final_dependencies_cache0 = Mutex::default();
        }
    }

    fn configs_of(
        &self,
        dep: &Dependency,
        reconciled_versions: &HashMap<Module, VersionConstraint>,
    ) -> BTreeSet<Configuration> {
        let Some(reconciled) = reconciled_versions.get(&dep.module) else {
            return BTreeSet::new();
        };
        self.project_cache
            .get(&(dep.module.clone(), reconciled.clone()))
            .map(|(_, proj)| proj.configurations.keys().cloned().collect())
            .unwrap_or_default()
    }

    fn updated(
        &self,
        dep: &Dependency,
        with_retained_versions: bool,
        with_reconciled_versions: bool,
        with_fallback_config: bool,
        retained_versions_map: &HashMap<Module, Version>,
        reconciled_versions_map: &HashMap<Module, VersionConstraint>,
    ) -> Dependency {
        let mut dep0 = dep.clone();
        if with_retained_versions {
            if let Some(v) = retained_versions_map.get(&dep0.module) {
                dep0.version_constraint = VersionConstraint::from_version(v.clone());
            }
        } else if with_reconciled_versions
            && let Some(v) = reconciled_versions_map.get(&dep0.module)
        {
            dep0.version_constraint = v.clone();
        }
        if with_fallback_config {
            let cfgs = self.configs_of(&dep0, reconciled_versions_map);
            let requested = if dep0.configuration.is_empty() {
                &self.default_configuration
            } else {
                &dep0.configuration
            };
            let actual = actual_configuration(requested, &cfgs);
            if actual != dep0.configuration {
                dep0.configuration = actual;
            }
        }
        dep0
    }

    pub(crate) fn dependencies_of_with_maps(
        &self,
        dep: &Dependency,
        with_retained_versions: bool,
        with_reconciled_versions: bool,
        with_fallback_config: bool,
        retained: &HashMap<Module, Version>,
        reconciled: &HashMap<Module, VersionConstraint>,
    ) -> Result<Vec<Dependency>, DependencyError> {
        let deps = self.final_dependencies0(dep)?;
        if with_retained_versions || with_fallback_config {
            Ok(deps
                .iter()
                .map(|d| {
                    self.updated(
                        d,
                        with_retained_versions,
                        with_reconciled_versions,
                        with_fallback_config,
                        retained,
                        reconciled,
                    )
                })
                .collect())
        } else {
            Ok(deps)
        }
    }

    /// Returns transitive dependencies of `dep` according to the current cache.
    pub fn dependencies_of(
        &self,
        dep: &Dependency,
        with_retained_versions: bool,
        with_reconciled_versions: bool,
        with_fallback_config: bool,
    ) -> Result<Vec<Dependency>, DependencyError> {
        if with_retained_versions || with_fallback_config {
            let retained = if with_retained_versions {
                self.retained_versions_loose()
            } else {
                HashMap::new()
            };
            let reconciled = if with_reconciled_versions || with_fallback_config {
                self.reconciled_versions()
            } else {
                HashMap::new()
            };
            self.dependencies_of_with_maps(
                dep,
                with_retained_versions,
                with_reconciled_versions,
                with_fallback_config,
                &retained,
                &reconciled,
            )
        } else {
            self.final_dependencies0(dep)
        }
    }

    /// Minimized dependencies with retained versions and fallback configurations resolved.
    #[must_use]
    pub fn min_dependencies(&self) -> HashSet<Dependency> {
        self.minimized_dependencies(true, false, true)
    }

    #[must_use]
    pub fn minimized_dependencies(
        &self,
        with_retained_versions: bool,
        with_reconciled_versions: bool,
        with_fallback_config: bool,
    ) -> HashSet<Dependency> {
        let retained = if with_retained_versions {
            self.retained_versions()
        } else {
            HashMap::new()
        };
        let reconciled = if with_reconciled_versions || with_fallback_config {
            self.reconciled_versions()
        } else {
            HashMap::new()
        };
        self.dependency_set
            .minimized_set()
            .into_iter()
            .map(|dep| {
                self.updated(
                    &dep,
                    with_retained_versions,
                    with_reconciled_versions,
                    with_fallback_config,
                    &retained,
                    &reconciled,
                )
            })
            .collect()
    }

    #[must_use]
    pub fn minimized_dependencies_loose(
        &self,
        with_retained_versions: bool,
        with_reconciled_versions: bool,
        with_fallback_config: bool,
    ) -> HashSet<Dependency> {
        let retained = if with_retained_versions {
            self.retained_versions_loose()
        } else {
            HashMap::new()
        };
        let reconciled = if with_reconciled_versions || with_fallback_config {
            self.reconciled_versions()
        } else {
            HashMap::new()
        };
        self.dependency_set
            .minimized_set()
            .into_iter()
            .map(|dep| {
                self.updated(
                    &dep,
                    with_retained_versions,
                    with_reconciled_versions,
                    with_fallback_config,
                    &retained,
                    &reconciled,
                )
            })
            .collect()
    }

    /// Breadth-first classpath-ordered dependencies.
    #[must_use]
    pub fn ordered_dependencies(&self, keep_reconciled_versions: bool) -> Vec<Dependency> {
        self.ordered_dependencies_inner(false, keep_reconciled_versions)
    }

    /// Breadth-first classpath-ordered dependencies preserving overrides maps.
    #[must_use]
    pub fn ordered_dependencies_with_overrides(
        &self,
        keep_reconciled_versions: bool,
    ) -> Vec<Dependency> {
        self.ordered_dependencies_inner(true, keep_reconciled_versions)
    }

    fn ordered_dependencies_inner(
        &self,
        keep_overrides: bool,
        keep_reconciled_versions: bool,
    ) -> Vec<Dependency> {
        let proc_roots = self.processed_root_dependencies();
        let (_, updated_roots, _) = merge(
            &proc_roots,
            &self.force_versions,
            self.reconciliation.as_ref(),
            true,
        );
        let retained = self.retained_versions_loose();
        let reconciled = self.reconciled_versions();

        let mut queue: std::collections::VecDeque<Dependency> = updated_roots
            .into_iter()
            .map(|d| with_default_config(&d, &self.default_configuration))
            .map(|d| self.updated(&d, false, true, true, &retained, &reconciled))
            .collect();

        let mut done = DependencySet::empty();
        let mut out = Vec::new();

        while let Some(h) = queue.pop_front() {
            let h0 = if keep_overrides {
                h.clone()
            } else {
                h.clone().clear_overrides()
            };
            if done.covers(&h0) {
                continue;
            }
            done.insert(h0.clone());

            let todo = self
                .dependencies_of_with_maps(&h, false, true, true, &retained, &reconciled)
                .unwrap_or_default();
            for d in todo {
                if !done.covers(&d) {
                    queue.push_back(d);
                }
            }

            let emitted = self.updated(
                &h0,
                !keep_reconciled_versions,
                keep_reconciled_versions,
                false,
                &retained,
                &reconciled,
            );
            out.push(emitted);
        }

        out
    }

    /// Returns resolved dependencies paired with their derived publications and artifacts.
    #[must_use]
    pub fn dependency_artifacts(
        &self,
        classifiers: Option<&[Classifier]>,
        classpath_order: bool,
    ) -> Vec<(Dependency, Publication, Artifact)> {
        let deps: Vec<Dependency> = if classpath_order {
            self.ordered_dependencies(true)
        } else {
            let mut list: Vec<Dependency> = self
                .minimized_dependencies(false, true, true)
                .into_iter()
                .collect();
            list.sort_by(|a, b| {
                a.module
                    .cmp(&b.module)
                    .then_with(|| {
                        a.version_constraint
                            .as_str()
                            .cmp(b.version_constraint.as_str())
                    })
                    .then_with(|| a.configuration.as_str().cmp(b.configuration.as_str()))
                    .then_with(|| a.publication.name.cmp(&b.publication.name))
                    .then_with(|| a.publication.ty.as_str().cmp(b.publication.ty.as_str()))
                    .then_with(|| a.publication.ext.as_str().cmp(b.publication.ext.as_str()))
                    .then_with(|| {
                        a.publication
                            .classifier
                            .as_str()
                            .cmp(b.publication.classifier.as_str())
                    })
                    .then_with(|| a.optional.cmp(&b.optional))
                    .then_with(|| a.transitive.cmp(&b.transitive))
            });
            list
        };

        let mut out = Vec::new();
        for dep in deps {
            let Some((source, proj)) = self.project_cache.get(&dep.module_version_constraint())
            else {
                continue;
            };

            let classifiers0: Option<Vec<Classifier>> = if dep.attributes().classifier.is_empty() {
                classifiers.map(<[Classifier]>::to_vec)
            } else {
                let mut list = classifiers.map(<[Classifier]>::to_vec).unwrap_or_default();
                list.push(dep.attributes().classifier.clone());
                Some(list)
            };

            for (pub0, artifact) in source.artifacts(&dep, proj, classifiers0.as_deref()) {
                out.push((dep.clone(), pub0, artifact));
            }
        }
        out
    }

    /// Convenience helper returning deduplicated default-type artifacts in classpath order.
    #[must_use]
    pub fn artifacts_default(&self) -> Vec<Artifact> {
        self.artifacts(&default_types(), None, true)
    }

    /// Returns deduplicated artifacts filtered by `types` and optional `classifiers`.
    #[must_use]
    pub fn artifacts(
        &self,
        types: &BTreeSet<Type>,
        classifiers: Option<&[Classifier]>,
        classpath_order: bool,
    ) -> Vec<Artifact> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (_, pub0, artifact) in self.dependency_artifacts(classifiers, classpath_order) {
            if types.contains(&pub0.ty) && seen.insert(artifact.clone()) {
                out.push(artifact);
            }
        }
        out
    }

    /// Returns all metadata fetch errors and transitive resolution errors (e.g., parent cycles).
    #[must_use]
    pub fn errors(&self) -> Vec<(ModuleVersionConstraint, Vec<String>)> {
        let mut out: Vec<(ModuleVersionConstraint, Vec<String>)> = self
            .error_cache
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (dep, err) in self.transitive_dependencies_and_errors().0 {
            out.push((dep.module_version_constraint(), vec![err.to_string()]));
        }
        out.sort_by(|a, b| {
            a.0.0
                .cmp(&b.0.0)
                .then_with(|| a.0.1.as_str().cmp(b.0.1.as_str()))
                .then_with(|| a.1.cmp(&b.1))
        });
        out
    }

    /// Returns active dependencies updated with their actual retained versions.
    #[must_use]
    pub fn dependencies_with_retained_versions(&self) -> HashSet<Dependency> {
        let retained = self.retained_versions();
        self.dependency_set
            .set()
            .iter()
            .map(|dep| match retained.get(&dep.module) {
                Some(v) => dep
                    .clone()
                    .with_version_constraint(VersionConstraint::from_version(v.clone())),
                None => dep.clone(),
            })
            .collect()
    }

    /// Extracts a consistent subset of this resolution rooted at `dependencies`.
    pub fn subset(&self, dependencies: &[Dependency]) -> Result<Self, DependencyError> {
        let retained = HashMap::new();
        let reconciled = self.reconciled_versions();

        let deps0: Vec<Dependency> = dependencies
            .iter()
            .map(|d| with_default_config(d, &self.default_configuration))
            .map(|d| with_normalized_optional(&d))
            .map(|d| self.updated(&d, false, true, false, &retained, &reconciled))
            .collect();

        let mut current: HashSet<Dependency> = deps0.iter().cloned().collect();
        loop {
            let mut next_deps = current.clone();
            for dep in &current {
                for extra in self.final_dependencies0(dep)? {
                    next_deps.insert(self.updated(
                        &extra,
                        false,
                        true,
                        false,
                        &retained,
                        &reconciled,
                    ));
                }
            }
            if next_deps.len() == current.len() {
                break;
            }
            current = next_deps;
        }

        let mut new_force_versions: HashMap<Module, VersionConstraint> = current
            .iter()
            .map(Dependency::module_version_constraint)
            .collect();
        for (k, v) in &self.force_versions {
            new_force_versions.insert(k.clone(), v.clone());
        }

        let mut sub = self.copy_with_cache(
            self.dependency_set.set_values(current),
            self.conflicts.clone(),
            self.error_cache.clone(),
            self.flush_final_dependencies_cache(),
        );
        sub.root_dependencies = deps0;
        sub.force_versions = new_force_versions;
        Ok(sub)
    }
}

impl Dependency {
    #[must_use]
    pub fn attributes(&self) -> crate::definitions::Attributes {
        self.publication.attributes()
    }
}
