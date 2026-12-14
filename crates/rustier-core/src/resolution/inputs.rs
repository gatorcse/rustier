use std::collections::{BTreeMap, HashMap};

use rustier_versions::{Version, VersionConstraint};

use super::{DependencyFilterFn, DependencyMapFn, ReconciliationFn};
use crate::activation::ActivationOs;
use crate::definitions::{Configuration, Module};
use crate::dependency::{BomDependency, Dependency};

/// Effective inputs to the pure Maven solver, before any rule retries.
///
/// These values can be cloned and configured independently. Starting a
/// [`ResolutionProcess`](crate::ResolutionProcess) always creates fresh state.
/// The caller supplies metadata separately, including repository and cache policy.
/// Callback captures are shared by clones and must be deterministic. Inputs are
/// deliberately not comparable or hashable as a result-cache key.
///
/// ```
/// use rustier_core::{ResolutionInputs, ResolutionProcess, parse::parse_dependency};
///
/// let root = parse_dependency("example:lib:1", "").unwrap();
/// let inputs = ResolutionInputs::new().with_root_dependencies(vec![root.clone()]);
/// let process = ResolutionProcess::new(inputs);
/// assert_eq!(process.current().root_dependencies(), &[root]);
/// assert_eq!(process.missing().len(), 1);
/// ```
#[derive(Clone)]
pub struct ResolutionInputs {
    pub(super) root_dependencies: Vec<Dependency>,
    pub(super) force_versions: HashMap<Module, VersionConstraint>,
    pub(super) filter: Option<DependencyFilterFn>,
    pub(super) reconciliation: Option<ReconciliationFn>,
    pub(super) os_info: ActivationOs,
    pub(super) jdk_version: Option<Version>,
    pub(super) user_activations: Option<BTreeMap<String, bool>>,
    pub(super) map_dependencies: Option<DependencyMapFn>,
    pub(super) extra_properties: Vec<(String, String)>,
    pub(super) force_properties: BTreeMap<String, String>,
    pub(super) default_configuration: Configuration,
    pub(super) keep_provided_dependencies: bool,
    pub(super) force_dep_mgmt_versions: bool,
    pub(super) enable_dependency_overrides: bool,
    pub(super) boms: Vec<BomDependency>,
    pub(super) ignore_optional_from_dep_mgmt: bool,
    pub(super) keep_optional_dependencies: bool,
}

impl std::fmt::Debug for ResolutionInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolutionInputs")
            .field("root_dependencies", &self.root_dependencies)
            .field("force_versions", &self.force_versions)
            .field("default_configuration", &self.default_configuration)
            .field("os_info", &self.os_info)
            .field("jdk_version", &self.jdk_version)
            .field("user_activations", &self.user_activations)
            .field("boms", &self.boms)
            .finish_non_exhaustive()
    }
}

impl Default for ResolutionInputs {
    fn default() -> Self {
        Self::new()
    }
}

impl ResolutionInputs {
    /// Creates empty inputs with Coursier defaults and no ambient environment reads.
    #[must_use]
    pub fn new() -> Self {
        Self {
            root_dependencies: Vec::new(),
            force_versions: HashMap::new(),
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
            keep_optional_dependencies: false,
        }
    }

    /// Declared roots in request order, including repeated occurrences.
    #[must_use]
    pub fn root_dependencies(&self) -> &[Dependency] {
        &self.root_dependencies
    }

    #[must_use]
    pub fn with_root_dependencies(mut self, deps: Vec<Dependency>) -> Self {
        self.root_dependencies = deps;
        self
    }

    /// Configured forces before rule retries or subset alignment.
    #[must_use]
    pub fn force_versions(&self) -> &HashMap<Module, VersionConstraint> {
        &self.force_versions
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
    pub fn filter(&self) -> Option<&DependencyFilterFn> {
        self.filter.as_ref()
    }

    #[must_use]
    pub fn with_filter(mut self, filter: Option<DependencyFilterFn>) -> Self {
        self.filter = filter;
        self
    }

    #[must_use]
    pub fn reconciliation(&self) -> Option<&ReconciliationFn> {
        self.reconciliation.as_ref()
    }

    #[must_use]
    pub fn with_reconciliation(mut self, reconciliation: Option<ReconciliationFn>) -> Self {
        self.reconciliation = reconciliation;
        self
    }

    #[must_use]
    pub fn user_activations(&self) -> Option<&BTreeMap<String, bool>> {
        self.user_activations.as_ref()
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
    pub fn os_info(&self) -> &ActivationOs {
        &self.os_info
    }

    #[must_use]
    pub fn with_os_info(mut self, os_info: ActivationOs) -> Self {
        self.os_info = os_info;
        self
    }

    #[must_use]
    pub fn jdk_version(&self) -> Option<&Version> {
        self.jdk_version.as_ref()
    }

    #[must_use]
    pub fn with_jdk_version(mut self, jdk_version: Option<Version>) -> Self {
        self.jdk_version = jdk_version;
        self
    }

    #[must_use]
    pub fn map_dependencies(&self) -> Option<&DependencyMapFn> {
        self.map_dependencies.as_ref()
    }

    #[must_use]
    pub fn with_map_dependencies(mut self, map_dependencies: Option<DependencyMapFn>) -> Self {
        self.map_dependencies = map_dependencies;
        self
    }

    #[must_use]
    pub fn extra_properties(&self) -> &[(String, String)] {
        &self.extra_properties
    }

    #[must_use]
    pub fn with_extra_properties(mut self, extra_properties: Vec<(String, String)>) -> Self {
        self.extra_properties = extra_properties;
        self
    }

    #[must_use]
    pub fn force_properties(&self) -> &BTreeMap<String, String> {
        &self.force_properties
    }

    #[must_use]
    pub fn with_force_properties(mut self, force_properties: BTreeMap<String, String>) -> Self {
        self.force_properties = force_properties;
        self
    }

    #[must_use]
    pub fn default_configuration(&self) -> &Configuration {
        &self.default_configuration
    }

    #[must_use]
    pub fn with_default_configuration(mut self, default_configuration: Configuration) -> Self {
        self.default_configuration = default_configuration;
        self
    }

    #[must_use]
    pub fn keep_provided_dependencies(&self) -> bool {
        self.keep_provided_dependencies
    }

    #[must_use]
    pub fn with_keep_provided_dependencies(mut self, keep: bool) -> Self {
        self.keep_provided_dependencies = keep;
        self
    }

    #[must_use]
    pub fn force_dep_mgmt_versions(&self) -> bool {
        self.force_dep_mgmt_versions
    }

    #[must_use]
    pub fn with_force_dep_mgmt_versions(mut self, force: bool) -> Self {
        self.force_dep_mgmt_versions = force;
        self
    }

    #[must_use]
    pub fn enable_dependency_overrides(&self) -> bool {
        self.enable_dependency_overrides
    }

    #[must_use]
    pub fn with_enable_dependency_overrides(mut self, enable: bool) -> Self {
        self.enable_dependency_overrides = enable;
        self
    }

    #[must_use]
    pub fn boms(&self) -> &[BomDependency] {
        &self.boms
    }

    #[must_use]
    pub fn with_boms(mut self, boms: Vec<BomDependency>) -> Self {
        self.boms = boms;
        self
    }

    #[must_use]
    pub fn ignore_optional_from_dep_mgmt(&self) -> bool {
        self.ignore_optional_from_dep_mgmt
    }

    #[must_use]
    pub fn with_ignore_optional_from_dep_mgmt(mut self, ignore: bool) -> Self {
        self.ignore_optional_from_dep_mgmt = ignore;
        self
    }

    /// Whether to retain optional dependencies when no custom filter is set.
    #[must_use]
    pub fn keep_optional_dependencies(&self) -> bool {
        self.keep_optional_dependencies
    }

    #[must_use]
    pub fn with_keep_optional_dependencies(mut self, keep: bool) -> Self {
        self.keep_optional_dependencies = keep;
        self
    }
}
