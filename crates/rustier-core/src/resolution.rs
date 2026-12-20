use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

mod graph;
mod inputs;
pub use graph::{
    DependencyEdge, DependencyNode, ManagedVersion, ManagementSource, NodeId, Requester,
    ResolutionGraph, Satisfaction, SelectedModule, SelectionSource,
};
pub use inputs::ResolutionInputs;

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
use crate::error::{DependencyError, MetadataOperation, RepositoryFailure};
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

/// Predicate type used by [`ResolutionInputs::filter`].
pub type DependencyFilterFn = Arc<dyn Fn(&Dependency) -> bool + Send + Sync>;

/// Function mapping a module to its [`ConstraintReconciliation`] strategy.
pub type ReconciliationFn = Arc<dyn Fn(&Module) -> ConstraintReconciliation + Send + Sync>;

/// Dependency mapping hook applied to resolved transitive dependencies.
pub type DependencyMapFn = Arc<dyn Fn(Dependency) -> Dependency + Send + Sync>;

/// Evaluates whether a Maven [`Profile`] is active under the given properties,
/// OS metadata, JDK version, and explicit user profile activations.
#[must_use]
fn profile_is_active(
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
fn active_profiles<'a>(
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
fn add_dependencies(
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
fn static_project_properties(project: &Project) -> Vec<(String, String)> {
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

// Keep evidence on the incoming edge. It must never change dependency identity,
// node sharing, or the set of inputs passed to a user callback.
#[derive(Clone, PartialEq, Eq)]
struct ExpandedDependency {
    dependency: Dependency,
    evidence: Option<Box<VersionEvidence>>,
}

#[derive(Clone, PartialEq, Eq)]
struct VersionEvidence {
    declared: VersionConstraint,
    management: Option<ManagedVersion>,
}

impl ExpandedDependency {
    fn new(dependency: Dependency) -> Self {
        Self {
            dependency,
            evidence: None,
        }
    }

    fn manage(&mut self, constraint: VersionConstraint, source: ManagementSource) {
        let declared =
            std::mem::replace(&mut self.dependency.version_constraint, constraint.clone());
        self.evidence = Some(Box::new(VersionEvidence {
            declared,
            management: Some(ManagedVersion { constraint, source }),
        }));
    }

    fn map(mut self, f: &DependencyMapFn) -> Self {
        let declared = self
            .evidence
            .is_none()
            .then(|| self.dependency.version_constraint.clone());
        self.dependency = f(self.dependency);
        if let Some(declared) = declared
            && declared.as_str() != self.dependency.version_constraint.as_str()
        {
            self.evidence = Some(Box::new(VersionEvidence {
                declared,
                management: None,
            }));
        }
        self
    }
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

// Match exactly the same force (including wildcard precedence) for the
// solver and graph provenance queries.
fn forced_version<'a>(
    forces: &'a HashMap<Module, VersionConstraint>,
    module: &Module,
) -> Option<&'a VersionConstraint> {
    forces
        .get(module)
        .or_else(|| {
            forces.get(&Module {
                organization: Organization::new("*"),
                name: module.name.clone(),
                attributes: module.attributes.clone(),
            })
        })
        .or_else(|| {
            forces.get(&Module {
                organization: module.organization.clone(),
                name: ModuleName::new("*"),
                attributes: module.attributes.clone(),
            })
        })
}

/// Merges dependencies by module, resolving version conflicts using `force_versions`
/// and `reconciliation`.
///
/// Returns `(conflicts, merged_dependencies, reconciled_versions)`.
#[must_use]
fn merge(
    dependencies: &[Dependency],
    state: &AttemptState,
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

    for module in module_order {
        let deps = &grouped[&module];
        let forced_version_opt = forced_version(&state.force_versions, &module)
            .or_else(|| state.alignment_versions.get(&module));
        match forced_version_opt {
            // An aligned view can retain only one side of an unresolved
            // conflict. Never synthesize a winner that the parent did not select.
            None if state.alignment_conflicts.contains(&module) => {
                conflicts.extend(deps.iter().copied().cloned());
            }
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
fn deps_with_dependency_management<F>(
    raw_dependencies: &[(Configuration, Dependency)],
    properties: &[(String, String)],
    raw_overrides_opt: Option<&Overrides>,
    raw_dependency_management: &Overrides,
    force_dep_mgmt_versions: bool,
    ignore_optional_from_dep_mgmt: bool,
    keep_config: F,
) -> Vec<(Configuration, ExpandedDependency)>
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

    dependencies
        .into_iter()
        .map(|(variant0, dep0)| {
            let mut variant = variant0;
            let mut expanded = ExpandedDependency::new(dep0);
            let key = expanded.dependency.dep_management_key();

            let inherited = overrides_opt.as_ref().and_then(|o| o.get(&key));
            let dict_val = match inherited {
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
                        || expanded.dependency.version_constraint.as_str().is_empty()
                        || inherited.is_some());
                if use_managed_version {
                    // or_else composes fields independently. An inherited entry
                    // can supply exclusions alone and leave the version to the project.
                    let source =
                        if inherited.is_some_and(|v| !v.version_constraint.as_str().is_empty()) {
                            ManagementSource::InheritedOverride
                        } else {
                            ManagementSource::Project
                        };
                    expanded.manage(mgmt_values.version_constraint, source);
                }
                let dep = &mut expanded.dependency;
                if !mgmt_values.minimized_exclusions.is_empty() {
                    let new_excl = dep
                        .minimized_exclusions
                        .join(&mgmt_values.minimized_exclusions);
                    if dep.minimized_exclusions != new_excl {
                        dep.minimized_exclusions = new_excl;
                    }
                }
            }

            let dep = &mut expanded.dependency;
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

            (variant, expanded)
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
) -> Result<Vec<ExpandedDependency>, DependencyError> {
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
    let mut result = Vec::with_capacity(managed.len());
    for (variant0, expanded) in managed {
        let ExpandedDependency {
            dependency: mut dep0,
            evidence,
        } = expanded;
        let exclusions = &from.minimized_exclusions;
        if !exclusions.is_empty() {
            if !exclusions.allows(&dep0.module.organization, &dep0.module.name) {
                continue;
            }
            dep0.minimized_exclusions = dep0.minimized_exclusions.join(exclusions);
        }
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

        if dep.configuration.is_empty()
            && let Some(keep) = &keep_configs
        {
            if !keep.contains(&variant) {
                continue;
            }
            dep.configuration = if actual_config == Configuration::test()
                || actual_config == Configuration::runtime()
            {
                Configuration::runtime()
            } else {
                default_configuration.clone()
            };
        } else if !parent_configs.contains(&variant) {
            continue;
        }
        validate_dependency_coordinates(&dep)?;
        result.push(ExpandedDependency {
            dependency: dep,
            evidence,
        });
    }

    Ok(result)
}

// Retain the ordered, configuration-filtered layers until root processing
// finishes so equal versions from competing BOMs remain distinguishable.
struct BomEntries<'a> {
    merged: Overrides,
    layers: Vec<(&'a BomDependency, Overrides)>,
}

impl BomEntries<'_> {
    fn version(
        &self,
        key: &DependencyManagementKey,
    ) -> Option<(&VersionConstraint, &BomDependency)> {
        let version = &self.merged.get(key)?.version_constraint;
        // Overrides::add_all takes the first non-empty version. If a forced
        // layer clears a version, attribute that operation to its first entry.
        self.layers.iter().find_map(|(bom, entries)| {
            let value = entries.get(key)?;
            (version.as_str().is_empty() || !value.version_constraint.as_str().is_empty())
                .then_some((version, *bom))
        })
    }
}

/// A read-only resolution graph bound to the effective inputs used to compute it.
///
/// [`ResolutionProcess`](crate::ResolutionProcess) also exposes the current
/// snapshot during a solve or on failure. Use [`Self::is_done`] and
/// [`Self::errors`] when driving that process directly. To change settings,
/// clone [`Self::inputs`] and start a new process. Processed projects, memoized
/// edges and failures are local to one attempt.
///
/// Graph equality does not compare opaque callbacks and must not be used for
/// deciding whether a new request can reuse a previous result.
#[derive(Clone, Default)]
pub struct Resolution {
    inputs: ResolutionInputs,
    state: AttemptState,
}

/// Values derived during one attempt. A retry starts empty except for the
/// effective forces, which also include the decisions of previous rules.
#[derive(Default)]
struct AttemptState {
    converged: bool,
    aligned_roots: Option<Vec<Dependency>>,
    alignment_versions: HashMap<Module, VersionConstraint>,
    alignment_conflicts: HashSet<Module>,
    // Processed POMs no longer contain the import declarations. Preserve their
    // effective coordinates to attribute metadata failures to reachable projects.
    imported_boms: HashMap<ModuleVersionConstraint, Vec<ModuleVersionConstraint>>,
    dependency_set: DependencySet,
    force_versions: HashMap<Module, VersionConstraint>,
    conflicts: HashSet<Dependency>,
    project_cache: HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)>,
    error_cache: HashMap<ModuleVersionConstraint, Vec<RepositoryFailure>>,
    final_dependencies_cache: HashMap<Dependency, Arc<[ExpandedDependency]>>,
    final_dependencies_cache0: Mutex<HashMap<Dependency, Arc<[ExpandedDependency]>>>,
    // Only materialize the legacy cache inspection view when explicitly queried.
    dependency_view: OnceLock<HashMap<Dependency, Vec<Dependency>>>,
}

impl Clone for AttemptState {
    fn clone(&self) -> Self {
        Self {
            converged: self.converged,
            aligned_roots: self.aligned_roots.clone(),
            alignment_versions: self.alignment_versions.clone(),
            alignment_conflicts: self.alignment_conflicts.clone(),
            imported_boms: self.imported_boms.clone(),
            dependency_set: self.dependency_set.clone(),
            force_versions: self.force_versions.clone(),
            conflicts: self.conflicts.clone(),
            project_cache: self.project_cache.clone(),
            error_cache: self.error_cache.clone(),
            dependency_view: OnceLock::new(),
            final_dependencies_cache: self.final_dependencies_cache.clone(),
            final_dependencies_cache0: Mutex::new(
                self.final_dependencies_cache0
                    .lock()
                    .map(|m| m.clone())
                    .unwrap_or_default(),
            ),
        }
    }
}

impl std::fmt::Debug for Resolution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolution")
            .field("inputs", &self.inputs)
            .field("aligned_roots", &self.state.aligned_roots)
            .field("alignment_versions", &self.state.alignment_versions)
            .field("dependency_set", &self.state.dependency_set)
            .field("force_versions", &self.state.force_versions)
            .field("conflicts", &self.state.conflicts)
            .field("project_cache_len", &self.state.project_cache.len())
            .field("error_cache", &self.state.error_cache)
            .finish()
    }
}

impl PartialEq for Resolution {
    fn eq(&self, other: &Self) -> bool {
        self.inputs.root_dependencies == other.inputs.root_dependencies
            && self.state.aligned_roots == other.state.aligned_roots
            && self.state.alignment_versions == other.state.alignment_versions
            && self.state.alignment_conflicts == other.state.alignment_conflicts
            && self.state.imported_boms == other.state.imported_boms
            && self.state.dependency_set == other.state.dependency_set
            && self.inputs.force_versions == other.inputs.force_versions
            && self.state.force_versions == other.state.force_versions
            && self.inputs.keep_optional_dependencies == other.inputs.keep_optional_dependencies
            && self.state.conflicts == other.state.conflicts
            && self.state.project_cache == other.state.project_cache
            && self.state.error_cache == other.state.error_cache
            && self.state.final_dependencies_cache == other.state.final_dependencies_cache
            && self.inputs.os_info == other.inputs.os_info
            && self.inputs.jdk_version == other.inputs.jdk_version
            && self.inputs.user_activations == other.inputs.user_activations
            && self.inputs.extra_properties == other.inputs.extra_properties
            && self.inputs.force_properties == other.inputs.force_properties
            && self.inputs.default_configuration == other.inputs.default_configuration
            && self.inputs.keep_provided_dependencies == other.inputs.keep_provided_dependencies
            && self.inputs.force_dep_mgmt_versions == other.inputs.force_dep_mgmt_versions
            && self.inputs.enable_dependency_overrides == other.inputs.enable_dependency_overrides
            && self.inputs.boms == other.inputs.boms
            && self.inputs.ignore_optional_from_dep_mgmt
                == other.inputs.ignore_optional_from_dep_mgmt
    }
}

impl Eq for Resolution {}

impl Resolution {
    /// Creates an empty snapshot for a request that has not fetched metadata,
    /// for example when repository setup fails.
    #[must_use]
    pub fn empty(inputs: ResolutionInputs) -> Self {
        let state = AttemptState {
            force_versions: inputs.force_versions().clone(),
            ..AttemptState::default()
        };
        Self { inputs, state }
    }

    /// Starts an isolated retry with the same graph roots, configuration and
    /// cumulative force decisions. No graph or processed metadata crosses attempts.
    pub(crate) fn retry(&self, forces: impl IntoIterator<Item = ModuleVersionConstraint>) -> Self {
        let mut force_versions = self.state.force_versions.clone();
        force_versions.extend(forces);
        Self {
            inputs: self.inputs.clone(),
            state: AttemptState {
                aligned_roots: self.state.aligned_roots.clone(),
                alignment_versions: self.state.alignment_versions.clone(),
                alignment_conflicts: self.state.alignment_conflicts.clone(),
                force_versions,
                ..AttemptState::default()
            },
        }
    }

    /// Inputs supplied to the solver before any rule retries or subset alignment.
    #[must_use]
    pub fn inputs(&self) -> &ResolutionInputs {
        &self.inputs
    }

    /// Roots of this graph, including any alignment from [`Self::subset`].
    /// For the original request, use [`ResolutionInputs::root_dependencies`].
    #[must_use]
    pub fn root_dependencies(&self) -> &[Dependency] {
        self.state
            .aligned_roots
            .as_deref()
            .unwrap_or_else(|| self.inputs.root_dependencies())
    }

    /// Selections inherited from a parent graph by [`Self::subset`].
    /// These do not grant an exemption from explicit-force checks.
    #[must_use]
    pub fn alignment_versions(&self) -> &HashMap<Module, VersionConstraint> {
        &self.state.alignment_versions
    }

    /// Configured and rule forces. Subset alignment is kept separate.
    /// For the original settings see [`ResolutionInputs::force_versions`].
    #[must_use]
    pub fn force_versions(&self) -> &HashMap<Module, VersionConstraint> {
        &self.state.force_versions
    }

    #[must_use]
    pub fn conflicts(&self) -> &HashSet<Dependency> {
        &self.state.conflicts
    }

    #[must_use]
    pub(crate) fn dependency_set(&self) -> &DependencySet {
        &self.state.dependency_set
    }

    /// Returns cached fetched projects keyed by `(Module, VersionConstraint)`.
    #[must_use]
    pub fn project_cache(&self) -> &HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)> {
        &self.state.project_cache
    }

    /// Mutable access to the cached project entries for test fixtures.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn project_cache_mut(
        &mut self,
    ) -> &mut HashMap<ModuleVersionConstraint, (ArtifactSourceRef, Project)> {
        &mut self.state.project_cache
    }

    /// Returns cached per-module metadata fetch errors keyed by `(Module, VersionConstraint)`.
    #[must_use]
    pub fn error_cache(&self) -> &HashMap<ModuleVersionConstraint, Vec<RepositoryFailure>> {
        &self.state.error_cache
    }

    /// Returns memoized transitive dependency lists keyed by [`Dependency`].
    /// The first call materializes a dependency-only view of the expansion cache.
    /// Use [`Self::graph`] for requests and version management evidence.
    #[must_use]
    pub fn final_dependencies_cache(&self) -> &HashMap<Dependency, Vec<Dependency>> {
        self.state.dependency_view.get_or_init(|| {
            self.state
                .final_dependencies_cache
                .iter()
                .map(|(parent, children)| {
                    (
                        parent.clone(),
                        children
                            .iter()
                            .map(|child| child.dependency.clone())
                            .collect(),
                    )
                })
                .collect()
        })
    }

    /// Returns the active dependency set.
    #[must_use]
    pub fn dependencies(&self) -> &HashSet<Dependency> {
        self.state.dependency_set.set()
    }

    fn flush_final_dependencies_cache(&mut self) {
        if let Ok(pending) = std::mem::take(&mut self.state.final_dependencies_cache0).into_inner()
        {
            self.state.dependency_view.take();
            self.state.final_dependencies_cache.extend(pending);
        }
    }

    /// Mutates `error_cache` in place after flushing interior caches.
    pub(crate) fn add_to_error_cache_mut<I>(&mut self, entries: I)
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, Vec<RepositoryFailure>)>,
    {
        self.state.error_cache.extend(entries);
        self.flush_final_dependencies_cache();
    }

    /// Mutates `project_cache` in place after processing POMs, avoiding cloning `project_cache`.
    ///
    /// # Panics
    /// Panics if a project key already present in `project_cache` is added again.
    pub(crate) fn add_to_project_cache_mut<I>(&mut self, projects: I)
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, (ArtifactSourceRef, Project))>,
    {
        let items: Vec<_> = projects.into_iter().collect();
        if items.is_empty() {
            return;
        }
        for (mod_ver, _) in &items {
            assert!(
                !self.state.project_cache.contains_key(mod_ver),
                "Project already added in resolution: {}:{}",
                mod_ver.0.repr(),
                mod_ver.1.as_str()
            );
        }

        let mut processed_entries = Vec::with_capacity(items.len());
        for (mod_ver, (source, mut proj)) in items {
            let mut merged_props = self.inputs.extra_properties.clone();
            merged_props.extend(
                proj.properties
                    .into_iter()
                    .filter(|(k, _)| !self.inputs.force_properties.contains_key(k)),
            );
            merged_props.extend(
                self.inputs
                    .force_properties
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            proj.properties = merged_props;

            let (processed, imports) = self.process_project(&proj);
            if !imports.is_empty() {
                self.state.imported_boms.insert(mod_ver.clone(), imports);
            }
            processed_entries.push((mod_ver, (source, processed)));
        }

        self.state.project_cache.extend(processed_entries);
        self.flush_final_dependencies_cache();
    }

    /// Direct parent / imported BOM coordinates needed to finalize `project`.
    #[must_use]
    pub fn dependency_management_requirements(
        &self,
        project: &Project,
    ) -> HashSet<ModuleVersionConstraint> {
        if let Some(parent_key) = &project.parent
            && !self.state.project_cache.contains_key(parent_key)
            && !self.state.error_cache.contains_key(parent_key)
        {
            let mut out = HashSet::new();
            out.insert(parent_key.clone());
            return out;
        }

        let (parents0, _) = parents_and_cycle(project, &self.state.project_cache);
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
                &self.inputs.os_info,
                self.inputs.jdk_version.as_ref(),
                self.inputs.user_activations.as_ref(),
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
                if let Some((_, cached_proj)) = self.state.project_cache.get(key) {
                    has_in_cache_or_err = true;
                    next_reqs.extend(self.dependency_management_requirements(cached_proj));
                    done.insert(key.clone());
                } else if self.state.error_cache.contains_key(key) {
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
        self.process_project(project).0
    }

    fn process_project(&self, project: &Project) -> (Project, Vec<ModuleVersionConstraint>) {
        let (parents0, _) = parents_and_cycle(project, &self.state.project_cache);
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
                &self.inputs.os_info,
                self.inputs.jdk_version.as_ref(),
                self.inputs.user_activations.as_ref(),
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
            .and_then(|key| self.state.project_cache.get(key).map(|(_, p)| p))
            .into_iter()
            .collect();

        let imports = all_import_deps
            .iter()
            .map(|(m, v, _)| (m.clone(), v.clone()))
            .collect();
        let retained_import_projects: Vec<(&Project, bool)> = all_import_deps
            .into_iter()
            .filter_map(|(m, v, endorse)| {
                self.state
                    .project_cache
                    .get(&(m, v))
                    .map(|(_, p)| (p, endorse))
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
                        if self.inputs.enable_dependency_overrides {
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
        (updated, imports)
    }

    fn final_dependencies0(&self, dep: &Dependency) -> Result<Vec<Dependency>, DependencyError> {
        Ok(self
            .expand(dep)?
            .iter()
            .map(|child| child.dependency.clone())
            .collect())
    }

    fn cached_expansion(&self, dep: &Dependency) -> Option<Arc<[ExpandedDependency]>> {
        if !dep.transitive {
            return Some(Arc::default());
        }
        self.state
            .final_dependencies_cache
            .get(dep)
            .cloned()
            .or_else(|| {
                self.state
                    .final_dependencies_cache0
                    .lock()
                    .ok()?
                    .get(dep)
                    .cloned()
            })
    }

    fn expand(&self, dep: &Dependency) -> Result<Arc<[ExpandedDependency]>, DependencyError> {
        if let Some(cached) = self.cached_expansion(dep) {
            return Ok(cached);
        }

        let Some((_, proj)) = self
            .state
            .project_cache
            .get(&dep.module_version_constraint())
        else {
            return Ok(Arc::default());
        };

        let mut res = compute_final_dependencies(
            dep,
            proj,
            &self.inputs.default_configuration,
            &self.state.project_cache,
            self.inputs.keep_provided_dependencies,
            self.inputs.force_dep_mgmt_versions,
            self.inputs.ignore_optional_from_dep_mgmt,
            self.inputs.enable_dependency_overrides,
        )?;

        match &self.inputs.filter {
            Some(f) => res.retain(|d| f(&d.dependency)),
            None if !self.inputs.keep_optional_dependencies => {
                res.retain(|d| default_filter(&d.dependency))
            }
            None => {}
        }
        if let Some(map_fn) = &self.inputs.map_dependencies {
            res = res.into_iter().map(|d| d.map(map_fn)).collect();
        }

        let res: Arc<[ExpandedDependency]> = res.into();
        if let Ok(mut guard) = self.state.final_dependencies_cache0.lock() {
            guard.insert(dep.clone(), res.clone());
        }

        Ok(res)
    }

    fn all_bom_module_versions(&self) -> Vec<BomDependency> {
        let mut out = self.inputs.boms.clone();
        for dep in self.root_dependencies() {
            out.extend(dep.bom_dependencies.iter().cloned());
        }
        out
    }

    fn bom_entries<'a>(
        &self,
        bom_deps: impl IntoIterator<Item = &'a BomDependency>,
    ) -> BomEntries<'a> {
        let mut overrides_list = Vec::new();
        for bom_dep in bom_deps {
            let key = (bom_dep.module.clone(), bom_dep.version_constraint.clone());
            let Some((_, bom_project)) = self.state.project_cache.get(&key) else {
                continue;
            };
            let bom_cfg_keys: BTreeSet<Configuration> =
                bom_project.configurations.keys().cloned().collect();
            let requested = if bom_dep.config.is_empty() {
                &self.inputs.default_configuration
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
                overrides_list.push((bom_dep, substituted));
            }
        }
        BomEntries {
            merged: Overrides::add_all(overrides_list.iter().map(|(_, entries)| entries)),
            layers: overrides_list,
        }
    }

    #[must_use]
    pub fn bom_dep_mgmt_overrides(&self) -> Overrides {
        self.bom_entries(&self.inputs.boms).merged
    }

    #[must_use]
    pub fn has_all_boms(&self) -> bool {
        self.all_bom_module_versions().iter().all(|bom| {
            self.state
                .project_cache
                .contains_key(&(bom.module.clone(), bom.version_constraint.clone()))
        })
    }

    #[must_use]
    pub fn processed_root_dependencies(&self) -> Vec<Dependency> {
        self.processed_roots()
            .into_iter()
            .map(|root| root.dependency)
            .collect()
    }

    fn processed_roots(&self) -> Vec<ExpandedDependency> {
        if !self.has_all_boms() {
            return Vec::new();
        }
        let global = self.bom_entries(&self.inputs.boms);
        self.root_dependencies()
            .iter()
            .map(|root| {
                let mut dep = with_normalized_optional(&with_default_config(
                    root,
                    &self.inputs.default_configuration,
                ));
                if !global.merged.is_empty() {
                    dep = dep.add_overrides(&global.merged);
                }
                let local = self.bom_entries(&root.bom_dependencies);
                let forced = self.bom_entries(
                    root.bom_dependencies
                        .iter()
                        .filter(|b| b.force_override_versions),
                );
                let mut expanded = ExpandedDependency::new(dep.add_overrides(&local.merged));
                let key = expanded.dependency.dep_management_key();
                // A forced local BOM replaces even an explicit request. Otherwise
                // global management fills a missing version before local management.
                if let Some((version, bom)) = forced.version(&key) {
                    expanded.manage(
                        version.clone(),
                        ManagementSource::RootBom(Box::new(bom.clone())),
                    );
                } else if expanded.dependency.version_constraint.as_str().is_empty() {
                    if let Some((version, bom)) = global.version(&key)
                        && !version.as_str().is_empty()
                    {
                        expanded.manage(
                            version.clone(),
                            ManagementSource::GlobalBom(Box::new(bom.clone())),
                        );
                    } else if let Some((version, bom)) = local.version(&key)
                        && !version.as_str().is_empty()
                    {
                        expanded.manage(
                            version.clone(),
                            ManagementSource::RootBom(Box::new(bom.clone())),
                        );
                    }
                }
                expanded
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
        for dep in self.state.dependency_set.minimized_set() {
            if self.state.conflicts.contains(&dep) {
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
            &self.state,
            self.inputs.reconciliation.as_ref(),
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
                    .state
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
            .state
            .dependency_set
            .set()
            .iter()
            .map(Dependency::module_version_constraint);
        let (_, next_deps, _) = self.next_dependencies_and_conflicts();
        let next_mods = next_deps.into_iter().map(|d| d.module_version_constraint());

        boms.chain(deps)
            .chain(next_mods)
            .filter(|k| {
                !self.state.project_cache.contains_key(k) && !self.state.error_cache.contains_key(k)
            })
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

        *self.state.dependency_set.set() == combined && self.state.conflicts == next_conflicts_set
    }

    /// Advances the pure resolution graph until either done or metadata is missing.
    #[must_use]
    pub(crate) fn next_if_no_missing(self) -> Self {
        let mut cur = self;
        cur.flush_final_dependencies_cache();

        loop {
            let (next_conflicts, next_deps, _) = cur.next_dependencies_and_conflicts();

            let has_missing = cur
                .all_bom_module_versions()
                .into_iter()
                .map(|b| (b.module, b.version_constraint))
                .chain(
                    cur.state
                        .dependency_set
                        .set()
                        .iter()
                        .map(Dependency::module_version_constraint),
                )
                .chain(next_deps.iter().map(Dependency::module_version_constraint))
                .any(|k| {
                    !cur.state.project_cache.contains_key(&k)
                        && !cur.state.error_cache.contains_key(&k)
                });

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

            if *cur.state.dependency_set.set() == combined
                && cur.state.conflicts == next_conflicts_set
            {
                cur.state.converged = true;
                return cur;
            }

            cur.state.dependency_set = cur.state.dependency_set.set_values(combined);
            cur.state.conflicts = next_conflicts_set;
            cur.flush_final_dependencies_cache();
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
        self.state
            .project_cache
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
                &self.inputs.default_configuration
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
        self.state
            .dependency_set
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
        self.state
            .dependency_set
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
            &self.state,
            self.inputs.reconciliation.as_ref(),
            true,
        );
        let retained = self.retained_versions_loose();
        let reconciled = self.reconciled_versions();

        let mut queue: std::collections::VecDeque<Dependency> = updated_roots
            .into_iter()
            .map(|d| with_default_config(&d, &self.inputs.default_configuration))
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
            let Some((source, proj)) = self
                .state
                .project_cache
                .get(&dep.module_version_constraint())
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
    pub fn errors(&self) -> Vec<(ModuleVersionConstraint, Vec<RepositoryFailure>)> {
        let mut out: Vec<(ModuleVersionConstraint, Vec<RepositoryFailure>)> = self
            .state
            .error_cache
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (dep, err) in self.transitive_dependencies_and_errors().0 {
            out.push((
                dep.module_version_constraint(),
                vec![RepositoryFailure::new(MetadataOperation::Graph, err.into())],
            ));
        }
        out.sort_by(|a, b| {
            a.0.0
                .cmp(&b.0.0)
                .then_with(|| a.0.1.as_str().cmp(b.0.1.as_str()))
                // Several dependency contexts can fail for the same coordinate.
                // Keep the previous lexical tie-break without sorting attempts
                // inside an individual lookup or formatting unrelated errors.
                .then_with(|| {
                    a.1.iter()
                        .map(|failure| failure.error.diagnostic())
                        .cmp(b.1.iter().map(|failure| failure.error.diagnostic()))
                })
        });
        out
    }

    /// Returns active dependencies updated with their actual retained versions.
    #[must_use]
    pub fn dependencies_with_retained_versions(&self) -> HashSet<Dependency> {
        let retained = self.retained_versions();
        self.state
            .dependency_set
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

    /// Extracts an explicitly aligned view, preserving the given root requests
    /// in occurrence order. Use [`Self::alignment_versions`] for inherited
    /// selections and [`Self::force_versions`] for actual force decisions.
    /// [`Self::inputs`] continues to describe the original independent solve.
    pub fn subset(&self, dependencies: &[Dependency]) -> Result<Self, DependencyError> {
        let reconciled = self.reconciled_versions();
        let mut sub = self.clone();
        sub.state.aligned_roots = Some(dependencies.to_vec());
        let graph = ResolutionGraph::build(&sub, sub.processed_roots(), &reconciled);
        if let Some(error) = graph.nodes().find_map(|node| node.error.as_ref()) {
            return Err(error.clone());
        }
        let current: HashSet<_> = graph.nodes().map(|n| n.dependency.clone()).collect();
        sub.state.alignment_versions = current
            .iter()
            .filter_map(|dep| {
                let constraint = reconciled.get(&dep.module)?;
                forced_version(&self.state.force_versions, &dep.module)
                    .is_none()
                    .then(|| (dep.module.clone(), constraint.clone()))
            })
            .collect();
        sub.state.conflicts.retain(|dep| current.contains(dep));
        sub.state.alignment_conflicts = sub
            .state
            .conflicts
            .iter()
            .map(|dep| dep.module.clone())
            .collect();
        sub.state.dependency_set = self.state.dependency_set.set_values(current);
        sub.retain_reachable_errors(&graph);
        Ok(sub)
    }

    fn retain_reachable_errors(&mut self, graph: &ResolutionGraph) {
        if self.state.error_cache.is_empty() {
            return;
        }
        // A requested POM may have failed before a later iteration evicted it.
        // Include both ends of reconciliation in the diagnostic closure.
        let mut pending: Vec<_> = self
            .dependencies()
            .iter()
            .map(Dependency::module_version_constraint)
            .chain(
                graph
                    .edges()
                    .map(|edge| edge.requested.module_version_constraint()),
            )
            .chain(
                self.all_bom_module_versions()
                    .into_iter()
                    .map(|b| (b.module, b.version_constraint)),
            )
            .collect();
        let mut seen = HashSet::new();
        while let Some(key) = pending.pop() {
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some((_, project)) = self.state.project_cache.get(&key)
                && let Some(parent) = &project.parent
            {
                pending.push(parent.clone());
            }
            if let Some(imports) = self.state.imported_boms.get(&key) {
                pending.extend(imports.iter().cloned());
            }
        }
        self.state.error_cache.retain(|key, _| seen.contains(key));
    }
}

#[cfg(any(test, feature = "test-util"))]
impl ResolutionInputs {
    /// Builds an expected graph with a known dependency set for fixture comparisons.
    #[must_use]
    pub fn with_dependencies(self, deps: HashSet<Dependency>) -> Resolution {
        let mut graph = Resolution::empty(self);
        graph.state.dependency_set = graph.state.dependency_set.set_values(deps);
        graph
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Resolution {
    /// Clears `project_cache`, `error_cache`, and `final_dependencies_cache` (useful in tests).
    #[must_use]
    pub fn clear_caches(mut self) -> Self {
        self.state.project_cache.clear();
        self.state.imported_boms.clear();
        self.state.error_cache.clear();
        self.state.dependency_view.take();
        self.state.final_dependencies_cache.clear();
        self.state.final_dependencies_cache0 = Mutex::default();
        self
    }

    /// Clears `final_dependencies_cache`.
    #[must_use]
    pub fn clear_final_dependencies_cache(mut self) -> Self {
        self.state.dependency_view.take();
        self.state.final_dependencies_cache.clear();
        self.state.final_dependencies_cache0 = Mutex::default();
        self
    }

    /// Clears overrides maps on active dependencies (useful in tests).
    #[must_use]
    pub fn clear_dependency_overrides(mut self) -> Self {
        let deps = self
            .state
            .dependency_set
            .set()
            .iter()
            .map(|d| d.clone().clear_overrides())
            .collect();
        self.state.dependency_set = self.state.dependency_set.set_values(deps);
        self
    }

    /// Adds error entries to `error_cache`.
    #[must_use]
    pub fn add_to_error_cache<I>(&self, entries: I) -> Self
    where
        I: IntoIterator<Item = (ModuleVersionConstraint, Vec<RepositoryFailure>)>,
    {
        let mut next = self.clone();
        next.add_to_error_cache_mut(entries);
        next
    }
}

impl Dependency {
    #[must_use]
    pub fn attributes(&self) -> crate::definitions::Attributes {
        self.publication.attributes()
    }
}
