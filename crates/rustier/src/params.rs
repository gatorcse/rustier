use std::collections::{BTreeMap, BTreeSet, HashMap};

use rustier_core::{ActivationOs, Configuration, Module, ModuleName, Organization};
use rustier_versions::{ConstraintReconciliation, ModuleMatchers, Version, VersionConstraint};

use crate::defaults::default_scala_version_constraint;
use crate::print::RenderModuleVersionFn;
use crate::rule::{Rule, RuleResolution, Strict};

/// High-level resolution parameters matching `coursier.params.ResolutionParams`.
#[derive(Clone)]
pub struct ResolutionParams {
    pub keep_optional_dependencies: bool,
    pub max_iterations: usize,
    pub force_versions: HashMap<Module, VersionConstraint>,
    pub forced_properties: BTreeMap<String, String>,
    pub profiles: BTreeSet<String>,
    pub scala_version: Option<VersionConstraint>,
    pub force_scala_version: Option<bool>,
    pub typelevel: bool,
    pub rules: Vec<(Rule, RuleResolution)>,
    pub reconciliation: Vec<(ModuleMatchers, ConstraintReconciliation)>,
    pub properties: Vec<(String, String)>,
    pub exclusions: BTreeSet<(Organization, ModuleName)>,
    pub os_info: Option<ActivationOs>,
    pub jdk_version: Option<Version>,
    pub use_system_os_info: bool,
    pub use_system_jdk_version: bool,
    pub default_configuration: Configuration,
    pub override_full_suffix: Option<bool>,
    pub keep_provided_dependencies: Option<bool>,
    pub force_dep_mgmt_versions: Option<bool>,
    pub enable_dependency_overrides: Option<bool>,
    pub render_module_version: Option<RenderModuleVersionFn>,
    pub scala_organization_override: Option<Organization>,
    pub ignore_optional_from_dep_mgmt: bool,
}

impl std::fmt::Debug for ResolutionParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolutionParams")
            .field(
                "keep_optional_dependencies",
                &self.keep_optional_dependencies,
            )
            .field("max_iterations", &self.max_iterations)
            .field("force_versions", &self.force_versions)
            .field("forced_properties", &self.forced_properties)
            .field("profiles", &self.profiles)
            .field("scala_version", &self.scala_version)
            .field("force_scala_version", &self.force_scala_version)
            .field("typelevel", &self.typelevel)
            .field("rules", &self.rules)
            .field("reconciliation", &self.reconciliation)
            .field("properties", &self.properties)
            .field("exclusions", &self.exclusions)
            .field("os_info", &self.os_info)
            .field("jdk_version", &self.jdk_version)
            .field("use_system_os_info", &self.use_system_os_info)
            .field("use_system_jdk_version", &self.use_system_jdk_version)
            .field("default_configuration", &self.default_configuration)
            .field("override_full_suffix", &self.override_full_suffix)
            .field(
                "keep_provided_dependencies",
                &self.keep_provided_dependencies,
            )
            .field("force_dep_mgmt_versions", &self.force_dep_mgmt_versions)
            .field(
                "enable_dependency_overrides",
                &self.enable_dependency_overrides,
            )
            .field(
                "scala_organization_override",
                &self.scala_organization_override,
            )
            .field(
                "ignore_optional_from_dep_mgmt",
                &self.ignore_optional_from_dep_mgmt,
            )
            .finish_non_exhaustive()
    }
}

impl Default for ResolutionParams {
    fn default() -> Self {
        Self::new()
    }
}

impl ResolutionParams {
    #[must_use]
    pub fn new() -> Self {
        Self {
            keep_optional_dependencies: false,
            max_iterations: 200,
            force_versions: HashMap::new(),
            forced_properties: BTreeMap::new(),
            profiles: BTreeSet::new(),
            scala_version: None,
            force_scala_version: None,
            typelevel: false,
            rules: Vec::new(),
            reconciliation: Vec::new(),
            properties: Vec::new(),
            exclusions: BTreeSet::new(),
            os_info: None,
            jdk_version: None,
            use_system_os_info: true,
            use_system_jdk_version: true,
            default_configuration: Configuration::default_runtime(),
            override_full_suffix: None,
            keep_provided_dependencies: None,
            force_dep_mgmt_versions: None,
            enable_dependency_overrides: None,
            render_module_version: None,
            scala_organization_override: None,
            ignore_optional_from_dep_mgmt: false,
        }
    }

    #[must_use]
    pub fn with_keep_optional_dependencies(mut self, keep: bool) -> Self {
        self.keep_optional_dependencies = keep;
        self
    }

    #[must_use]
    pub fn with_max_iterations(mut self, max_iterations: usize) -> Self {
        self.max_iterations = max_iterations;
        self
    }

    #[must_use]
    pub fn add_force_version(
        mut self,
        entries: impl IntoIterator<Item = (Module, VersionConstraint)>,
    ) -> Self {
        self.force_versions.extend(entries);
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
    pub fn add_forced_properties(
        mut self,
        props: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.forced_properties.extend(props);
        self
    }

    #[must_use]
    pub fn add_properties(mut self, props: impl IntoIterator<Item = (String, String)>) -> Self {
        self.properties.extend(props);
        self
    }

    #[must_use]
    pub fn add_profiles(mut self, profiles: impl IntoIterator<Item = String>) -> Self {
        self.profiles.extend(profiles);
        self
    }

    #[must_use]
    pub fn with_scala_version(mut self, scala_version: impl Into<String>) -> Self {
        self.scala_version = Some(VersionConstraint::new(scala_version));
        self
    }

    #[must_use]
    pub fn with_scala_version_constraint(
        mut self,
        scala_version: Option<VersionConstraint>,
    ) -> Self {
        self.scala_version = scala_version;
        self
    }

    #[must_use]
    pub fn with_force_scala_version(mut self, force: bool) -> Self {
        self.force_scala_version = Some(force);
        self
    }

    #[must_use]
    pub fn with_typelevel(mut self, typelevel: bool) -> Self {
        self.typelevel = typelevel;
        self
    }

    #[must_use]
    pub fn with_override_full_suffix(mut self, override_full_suffix: bool) -> Self {
        self.override_full_suffix = Some(override_full_suffix);
        self
    }

    #[must_use]
    pub fn add_rule(mut self, rule: Rule, resolution: RuleResolution) -> Self {
        self.rules.push((rule, resolution));
        self
    }

    #[must_use]
    pub fn add_rule_default(self, rule: Rule) -> Self {
        self.add_rule(rule, RuleResolution::TryResolve)
    }

    #[must_use]
    pub fn add_reconciliation(
        mut self,
        entries: impl IntoIterator<Item = (ModuleMatchers, ConstraintReconciliation)>,
    ) -> Self {
        self.reconciliation.extend(entries);
        self
    }

    #[must_use]
    pub fn add_exclusions(
        mut self,
        exclusions: impl IntoIterator<Item = (Organization, ModuleName)>,
    ) -> Self {
        self.exclusions.extend(exclusions);
        self
    }

    #[must_use]
    pub fn with_os_info(mut self, os_info: ActivationOs) -> Self {
        self.os_info = Some(os_info);
        self
    }

    #[must_use]
    pub fn with_jdk_version(mut self, jdk_version: Version) -> Self {
        self.jdk_version = Some(jdk_version);
        self
    }

    #[must_use]
    pub fn with_use_system_os_info(mut self, use_system: bool) -> Self {
        self.use_system_os_info = use_system;
        self
    }

    #[must_use]
    pub fn with_use_system_jdk_version(mut self, use_system: bool) -> Self {
        self.use_system_jdk_version = use_system;
        self
    }

    #[must_use]
    pub fn with_default_configuration(mut self, config: Configuration) -> Self {
        self.default_configuration = config;
        self
    }

    #[must_use]
    pub fn with_keep_provided_dependencies(mut self, keep: bool) -> Self {
        self.keep_provided_dependencies = Some(keep);
        self
    }

    #[must_use]
    pub fn with_force_dep_mgmt_versions(mut self, force: bool) -> Self {
        self.force_dep_mgmt_versions = Some(force);
        self
    }

    #[must_use]
    pub fn with_enable_dependency_overrides(mut self, enable: bool) -> Self {
        self.enable_dependency_overrides = Some(enable);
        self
    }

    #[must_use]
    pub fn with_render_module_version(mut self, f: RenderModuleVersionFn) -> Self {
        self.render_module_version = Some(f);
        self
    }

    #[must_use]
    pub fn with_scala_organization_override(mut self, org: Organization) -> Self {
        self.scala_organization_override = Some(org);
        self
    }

    #[must_use]
    pub fn with_ignore_optional_from_dep_mgmt(mut self, ignore: bool) -> Self {
        self.ignore_optional_from_dep_mgmt = ignore;
        self
    }

    #[must_use]
    pub fn do_force_scala_version(&self) -> bool {
        self.force_scala_version
            .unwrap_or_else(|| self.scala_version.is_some())
    }

    #[must_use]
    pub fn do_override_full_suffix(&self) -> bool {
        self.override_full_suffix.unwrap_or(false)
    }

    #[must_use]
    pub fn selected_scala_version_constraint(&self) -> VersionConstraint {
        self.scala_version
            .clone()
            .unwrap_or_else(default_scala_version_constraint)
    }

    #[must_use]
    pub fn actual_reconciliation(&self) -> Vec<(ModuleMatchers, ConstraintReconciliation)> {
        self.reconciliation
            .iter()
            .map(|(m, r)| match r {
                ConstraintReconciliation::Strict | ConstraintReconciliation::SemVer => {
                    (m.clone(), ConstraintReconciliation::Default)
                }
                other => (m.clone(), *other),
            })
            .collect()
    }

    #[must_use]
    pub fn actual_rules(&self) -> Vec<(Rule, RuleResolution)> {
        let mut out = self.rules.clone();
        for (m, r) in &self.reconciliation {
            match r {
                ConstraintReconciliation::Strict => {
                    let rule = Strict::new(m.include.clone(), m.exclude.clone())
                        .with_include_by_default(m.include_by_default);
                    out.push((Rule::Strict(rule), RuleResolution::Fail));
                }
                ConstraintReconciliation::SemVer => {
                    let rule = Strict::new(m.include.clone(), m.exclude.clone())
                        .with_include_by_default(m.include_by_default)
                        .with_sem_ver(true);
                    out.push((Rule::Strict(rule), RuleResolution::Fail));
                }
                ConstraintReconciliation::Default | ConstraintReconciliation::Relaxed => {}
            }
        }
        out
    }
}
