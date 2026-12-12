use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use rustier_core::{ActivationOs, Configuration, Module, ModuleName, Organization};
use rustier_versions::{ConstraintReconciliation, ModuleMatchers, Version, VersionConstraint};

use crate::defaults::default_scala_version_constraint;
use crate::print::RenderModuleVersionFn;
use crate::rule::{Rule, RuleResolution, Strict};

/// Policy controlling whether Scala core libraries and cross-versioned modules are forced
/// to [`ResolutionParams::scala_version`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScalaVersionPolicy {
    /// Force Scala version only when [`ResolutionParams::scala_version`] is explicitly set.
    #[default]
    Auto,
    /// Always force the configured (or default) Scala version.
    Force,
    /// Never force the Scala version, even if `scala_version` is set.
    Preserve,
}

/// High-level resolution parameters matching `coursier.params.ResolutionParams`.
#[derive(Clone)]
pub struct ResolutionParams {
    keep_optional_dependencies: bool,
    /// Maximum solver iterations (defaults to `200`, matching Coursier's `ResolutionParams`;
    /// the lower-level [`ResolutionProcess`](rustier_core::ResolutionProcess) uses
    /// [`DEFAULT_MAX_ITERATIONS`](rustier_core::DEFAULT_MAX_ITERATIONS) = `100` directly).
    max_iterations: usize,
    force_versions: HashMap<Module, VersionConstraint>,
    forced_properties: BTreeMap<String, String>,
    profiles: BTreeSet<String>,
    scala_version: Option<VersionConstraint>,
    scala_version_policy: ScalaVersionPolicy,
    typelevel: bool,
    rules: Vec<(Rule, RuleResolution)>,
    reconciliation: Vec<(ModuleMatchers, ConstraintReconciliation)>,
    properties: Vec<(String, String)>,
    exclusions: BTreeSet<(Organization, ModuleName)>,
    os_info: Option<ActivationOs>,
    jdk_version: Option<Version>,
    use_system_os_info: bool,
    use_system_jdk_version: bool,
    default_configuration: Configuration,
    override_full_suffix: bool,
    keep_provided_dependencies: Option<bool>,
    force_dep_mgmt_versions: Option<bool>,
    enable_dependency_overrides: Option<bool>,
    render_module_version: Option<RenderModuleVersionFn>,
    scala_organization_override: Option<Organization>,
    ignore_optional_from_dep_mgmt: bool,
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
            .field("scala_version_policy", &self.scala_version_policy)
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
    /// Creates deterministic [`ResolutionParams`] with ambient system OS and JDK activation
    /// disabled (`use_system_os_info = false`, `use_system_jdk_version = false`,
    /// `max_iterations = 200`).
    ///
    /// Use [`Self::from_env`] when ambient host OS and `COURSIER_JDK_VERSION` / `JAVA_VERSION`
    /// profile activation is desired.
    #[must_use]
    pub fn new() -> Self {
        Self {
            keep_optional_dependencies: false,
            max_iterations: 200,
            force_versions: HashMap::new(),
            forced_properties: BTreeMap::new(),
            profiles: BTreeSet::new(),
            scala_version: None,
            scala_version_policy: ScalaVersionPolicy::Auto,
            typelevel: false,
            rules: Vec::new(),
            reconciliation: Vec::new(),
            properties: Vec::new(),
            exclusions: BTreeSet::new(),
            os_info: None,
            jdk_version: None,
            use_system_os_info: false,
            use_system_jdk_version: false,
            default_configuration: Configuration::default_runtime(),
            override_full_suffix: false,
            keep_provided_dependencies: None,
            force_dep_mgmt_versions: None,
            enable_dependency_overrides: None,
            render_module_version: None,
            scala_organization_override: None,
            ignore_optional_from_dep_mgmt: false,
        }
    }

    /// Creates [`ResolutionParams`] with ambient system OS and JDK activation enabled
    /// (`use_system_os_info = true`, `use_system_jdk_version = true`).
    #[must_use]
    pub fn from_env() -> Self {
        Self::new()
            .with_use_system_os_info(true)
            .with_use_system_jdk_version(true)
    }

    #[must_use]
    pub fn keep_optional_dependencies(&self) -> bool {
        self.keep_optional_dependencies
    }

    #[must_use]
    pub fn max_iterations(&self) -> usize {
        self.max_iterations
    }

    #[must_use]
    pub fn force_versions(&self) -> &HashMap<Module, VersionConstraint> {
        &self.force_versions
    }

    #[must_use]
    pub fn forced_properties(&self) -> &BTreeMap<String, String> {
        &self.forced_properties
    }

    #[must_use]
    pub fn profiles(&self) -> &BTreeSet<String> {
        &self.profiles
    }

    #[must_use]
    pub fn scala_version(&self) -> Option<&VersionConstraint> {
        self.scala_version.as_ref()
    }

    #[must_use]
    pub fn scala_version_policy(&self) -> ScalaVersionPolicy {
        self.scala_version_policy
    }

    #[must_use]
    pub fn typelevel(&self) -> bool {
        self.typelevel
    }

    #[must_use]
    pub fn rules(&self) -> &[(Rule, RuleResolution)] {
        &self.rules
    }

    #[must_use]
    pub fn reconciliation(&self) -> &[(ModuleMatchers, ConstraintReconciliation)] {
        &self.reconciliation
    }

    #[must_use]
    pub fn properties(&self) -> &[(String, String)] {
        &self.properties
    }

    #[must_use]
    pub fn exclusions(&self) -> &BTreeSet<(Organization, ModuleName)> {
        &self.exclusions
    }

    #[must_use]
    pub fn os_info(&self) -> Option<&ActivationOs> {
        self.os_info.as_ref()
    }

    #[must_use]
    pub fn jdk_version(&self) -> Option<&Version> {
        self.jdk_version.as_ref()
    }

    #[must_use]
    pub fn use_system_os_info(&self) -> bool {
        self.use_system_os_info
    }

    #[must_use]
    pub fn use_system_jdk_version(&self) -> bool {
        self.use_system_jdk_version
    }

    #[must_use]
    pub fn default_configuration(&self) -> &Configuration {
        &self.default_configuration
    }

    #[must_use]
    pub fn override_full_suffix(&self) -> bool {
        self.override_full_suffix
    }

    #[must_use]
    pub fn keep_provided_dependencies(&self) -> Option<bool> {
        self.keep_provided_dependencies
    }

    #[must_use]
    pub fn force_dep_mgmt_versions(&self) -> Option<bool> {
        self.force_dep_mgmt_versions
    }

    #[must_use]
    pub fn enable_dependency_overrides(&self) -> Option<bool> {
        self.enable_dependency_overrides
    }

    #[must_use]
    pub fn scala_organization_override(&self) -> Option<&Organization> {
        self.scala_organization_override.as_ref()
    }

    #[must_use]
    pub fn ignore_optional_from_dep_mgmt(&self) -> bool {
        self.ignore_optional_from_dep_mgmt
    }

    pub(crate) fn render_module_version(&self) -> Option<&RenderModuleVersionFn> {
        self.render_module_version.as_ref()
    }

    pub(crate) fn with_optional_jdk_version(mut self, jdk_version: Option<Version>) -> Self {
        self.jdk_version = jdk_version;
        self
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
    pub fn with_scala_version_policy(mut self, policy: ScalaVersionPolicy) -> Self {
        self.scala_version_policy = policy;
        self
    }

    #[must_use]
    pub fn with_force_scala_version(self, force: bool) -> Self {
        let policy = if force {
            ScalaVersionPolicy::Force
        } else {
            ScalaVersionPolicy::Preserve
        };
        self.with_scala_version_policy(policy)
    }

    #[must_use]
    pub fn with_typelevel(mut self, typelevel: bool) -> Self {
        self.typelevel = typelevel;
        self
    }

    #[must_use]
    pub fn with_override_full_suffix(mut self, override_full_suffix: bool) -> Self {
        self.override_full_suffix = override_full_suffix;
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
    pub fn with_render_module_version<F>(mut self, f: F) -> Self
    where
        F: Fn(&Module, &str) -> String + Send + Sync + 'static,
    {
        self.render_module_version = Some(Arc::new(f));
        self
    }

    #[must_use]
    pub fn with_shared_render_module_version(mut self, f: RenderModuleVersionFn) -> Self {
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
        match self.scala_version_policy {
            ScalaVersionPolicy::Auto => self.scala_version.is_some(),
            ScalaVersionPolicy::Force => true,
            ScalaVersionPolicy::Preserve => false,
        }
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
                ConstraintReconciliation::Default | ConstraintReconciliation::Relaxed | _ => {}
            }
        }
        out
    }
}
