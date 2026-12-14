use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

use futures_util::future::join_all;
use rustier_cache::FileCache;
use rustier_core::{
    BomDependency, Configuration, Dependency, DependencyFilterFn, DependencyMapFn, DependencySet,
    FetchResult, MinimizedExclusions, Module, ModuleName, ModuleVersionConstraint, Organization,
    ReconciliationFn, Repository, Resolution, ResolutionProcess, override_full_suffix,
    override_scala_module,
};
use rustier_versions::{ConstraintReconciliation, VersionConstraint};

#[cfg(feature = "blocking")]
use crate::blocking::block_on;
use crate::cache_ext::{MetadataCache, with_logger};
use crate::defaults::{
    default_mirror_conf_files, default_repositories, system_jdk_version, system_os_info,
};
use crate::error::{MirrorError, ResolutionError};
use crate::mirror::{Mirror, MirrorConfFile};
use crate::params::ResolutionParams;
use crate::repositories;
use crate::rule::{Rule, RuleOutcome, RuleResolution, UnsatisfiedRule};

/// Async batch fetcher hook used by [`Resolve::with_transform_fetcher`].
pub type BatchFetcher = Arc<
    dyn Fn(Vec<ModuleVersionConstraint>) -> rustier_core::BoxFuture<'static, FetchResult>
        + Send
        + Sync,
>;

/// High-level async Maven dependency resolver (`coursier.Resolve`).
#[derive(Clone)]
pub struct Resolve<C = FileCache> {
    cache: C,
    dependencies: Vec<Dependency>,
    repositories: Vec<Arc<dyn Repository>>,
    mirror_conf_files: Vec<MirrorConfFile>,
    mirrors: Vec<Mirror>,
    resolution_params: ResolutionParams,
    map_dependencies: Option<DependencyMapFn>,
    boms: Vec<BomDependency>,
    transform_fetcher: Option<Arc<dyn Fn(BatchFetcher) -> BatchFetcher + Send + Sync>>,
}

impl<C: fmt::Debug> fmt::Debug for Resolve<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let repos: Vec<String> = self.repositories.iter().map(|r| r.repr()).collect();
        f.debug_struct("Resolve")
            .field("cache", &self.cache)
            .field("dependencies", &self.dependencies)
            .field("repositories", &repos)
            .field("mirror_conf_files", &self.mirror_conf_files)
            .field("mirrors", &self.mirrors)
            .field("boms", &self.boms)
            .finish_non_exhaustive()
    }
}

impl Default for Resolve<FileCache> {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolve<FileCache> {
    /// Creates a [`Resolve`] builder backed by [`FileCache::new()`] with deterministic
    /// zero-env defaults (Maven Central only, no ambient mirror config files, and
    /// [`ResolutionParams::new()`]).
    ///
    /// Use [`Self::from_env`] to load ambient Coursier/proxy environment settings.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache(FileCache::new())
    }

    /// Creates a [`Resolve`] builder initialized from environment defaults (`FileCache::from_env()`,
    /// default repositories, default mirror config files, and system OS/JDK activation).
    #[must_use]
    pub fn from_env() -> Self {
        Self::with_cache(FileCache::from_env()).with_env_defaults()
    }
}

impl<C: MetadataCache + 'static> Resolve<C> {
    /// Creates a [`Resolve`] builder backed by `cache` with deterministic zero-env defaults
    /// (Maven Central only, no ambient mirror config files, and [`ResolutionParams::new()`] with
    /// `use_system_os_info = false` and `use_system_jdk_version = false`).
    #[must_use]
    pub fn with_cache(cache: C) -> Self {
        Self {
            cache,
            dependencies: Vec::new(),
            repositories: repositories::hard_coded_default_repositories(),
            mirror_conf_files: Vec::new(),
            mirrors: Vec::new(),
            resolution_params: ResolutionParams::new(),
            map_dependencies: None,
            boms: Vec::new(),
            transform_fetcher: None,
        }
    }

    pub(crate) fn with_env_defaults(self) -> Self {
        self.with_repositories(default_repositories())
            .add_mirror_conf_files(default_mirror_conf_files())
            .map_resolution_params(|p| {
                p.with_use_system_os_info(true)
                    .with_use_system_jdk_version(true)
            })
    }

    #[must_use]
    pub fn cache(&self) -> &C {
        &self.cache
    }

    #[must_use]
    pub fn dependencies(&self) -> &[Dependency] {
        &self.dependencies
    }

    #[must_use]
    pub fn repositories(&self) -> &[Arc<dyn Repository>] {
        &self.repositories
    }

    #[must_use]
    pub fn mirrors(&self) -> &[Mirror] {
        &self.mirrors
    }

    #[must_use]
    pub fn mirror_conf_files(&self) -> &[MirrorConfFile] {
        &self.mirror_conf_files
    }

    #[must_use]
    pub fn resolution_params(&self) -> &ResolutionParams {
        &self.resolution_params
    }

    #[must_use]
    pub fn boms(&self) -> &[BomDependency] {
        &self.boms
    }

    #[must_use]
    pub fn with_new_cache<C2: MetadataCache + 'static>(self, cache: C2) -> Resolve<C2> {
        Resolve {
            cache,
            dependencies: self.dependencies,
            repositories: self.repositories,
            mirror_conf_files: self.mirror_conf_files,
            mirrors: self.mirrors,
            resolution_params: self.resolution_params,
            map_dependencies: self.map_dependencies,
            boms: self.boms,
            transform_fetcher: self.transform_fetcher,
        }
    }

    #[must_use]
    pub fn with_dependencies<I>(mut self, dependencies: I) -> Self
    where
        I: IntoIterator<Item = Dependency>,
    {
        self.dependencies = dependencies.into_iter().collect();
        self
    }

    #[must_use]
    pub fn add_dependency(mut self, dependency: Dependency) -> Self {
        self.dependencies.push(dependency);
        self
    }

    #[must_use]
    pub fn add_dependencies<I>(mut self, dependencies: I) -> Self
    where
        I: IntoIterator<Item = Dependency>,
    {
        self.dependencies.extend(dependencies);
        self
    }

    #[must_use]
    pub fn add_bom(mut self, module: Module, version: VersionConstraint) -> Self {
        self.boms.push(BomDependency::new(module, version));
        self
    }

    #[must_use]
    pub fn add_bom_with_config(
        mut self,
        module: Module,
        version: VersionConstraint,
        config: Configuration,
    ) -> Self {
        self.boms
            .push(BomDependency::new(module, version).with_config(config));
        self
    }

    #[must_use]
    pub fn add_boms<I>(mut self, boms: I) -> Self
    where
        I: IntoIterator<Item = BomDependency>,
    {
        self.boms.extend(boms);
        self
    }

    #[must_use]
    pub fn with_repositories<I>(mut self, repositories: I) -> Self
    where
        I: IntoIterator<Item = Arc<dyn Repository>>,
    {
        self.repositories = repositories.into_iter().collect();
        self
    }

    #[must_use]
    pub fn add_repository(mut self, repository: impl Repository + 'static) -> Self {
        self.repositories.push(Arc::new(repository));
        self
    }

    #[must_use]
    pub fn add_repositories<I>(mut self, repositories: I) -> Self
    where
        I: IntoIterator<Item = Arc<dyn Repository>>,
    {
        self.repositories.extend(repositories);
        self
    }

    #[must_use]
    pub fn no_mirrors(mut self) -> Self {
        self.mirrors.clear();
        self.mirror_conf_files.clear();
        self
    }

    #[must_use]
    pub fn with_mirrors<I>(mut self, mirrors: I) -> Self
    where
        I: IntoIterator<Item = Mirror>,
    {
        self.mirrors = mirrors.into_iter().collect();
        self.mirror_conf_files.clear();
        self
    }

    #[must_use]
    pub fn add_mirror(mut self, mirror: Mirror) -> Self {
        self.mirrors.push(mirror);
        self
    }

    #[must_use]
    pub fn add_mirrors<I>(mut self, mirrors: I) -> Self
    where
        I: IntoIterator<Item = Mirror>,
    {
        self.mirrors.extend(mirrors);
        self
    }

    #[must_use]
    pub fn with_mirror_conf_files<I>(mut self, files: I) -> Self
    where
        I: IntoIterator<Item = MirrorConfFile>,
    {
        self.mirror_conf_files = files.into_iter().collect();
        self
    }

    #[must_use]
    pub fn add_mirror_conf_files<I>(mut self, files: I) -> Self
    where
        I: IntoIterator<Item = MirrorConfFile>,
    {
        self.mirror_conf_files.extend(files);
        self
    }

    /// Replaces [`Self::resolution_params`] wholesale.
    ///
    /// Note that [`ResolutionParams::new()`] disables `use_system_os_info` and
    /// `use_system_jdk_version`; when customizing a [`Resolve::from_env()`] builder,
    /// prefer [`Self::map_resolution_params`] or [`ResolutionParams::from_env()`].
    #[must_use]
    pub fn with_resolution_params(mut self, params: ResolutionParams) -> Self {
        self.resolution_params = params;
        self
    }

    #[must_use]
    pub fn map_resolution_params<F>(mut self, f: F) -> Self
    where
        F: FnOnce(ResolutionParams) -> ResolutionParams,
    {
        self.resolution_params = f(self.resolution_params);
        self
    }

    /// Retained for compatibility with callers that supplied a previous resolution.
    ///
    /// The seed is ignored. A completed resolution contains processed
    /// projects, edges and failures tied to its repositories and settings. A new
    /// request recomputes them, including when the same roots are supplied.
    /// Reuse the configured [`MetadataCache`] to share metadata I/O across requests.
    #[deprecated(
        note = "reuse the configured Cache for metadata I/O because prior results are ignored"
    )]
    #[must_use]
    pub fn with_initial_resolution(self, _res: Option<Resolution>) -> Self {
        self
    }

    #[must_use]
    pub fn with_map_dependencies<F>(mut self, f: F) -> Self
    where
        F: Fn(Dependency) -> Dependency + Send + Sync + 'static,
    {
        self.map_dependencies = Some(Arc::new(f));
        self
    }

    #[must_use]
    pub fn with_shared_map_dependencies(mut self, f: Option<DependencyMapFn>) -> Self {
        self.map_dependencies = f;
        self
    }

    #[must_use]
    pub fn with_transform_fetcher<F>(mut self, f: F) -> Self
    where
        F: Fn(BatchFetcher) -> BatchFetcher + Send + Sync + 'static,
    {
        self.transform_fetcher = Some(Arc::new(f));
        self
    }

    /// Root dependencies with [`ResolutionParams::exclusions`] applied.
    #[must_use]
    pub fn final_dependencies(&self) -> Vec<Dependency> {
        let exclusions =
            MinimizedExclusions::from_exclusions(self.resolution_params.exclusions().clone());
        self.dependencies
            .iter()
            .filter(|dep| exclusions.allows(&dep.module.organization, &dep.module.name))
            .map(|dep| {
                let mut d = dep.clone();
                d.minimized_exclusions = d.minimized_exclusions.join(&exclusions);
                d
            })
            .collect()
    }

    /// Loads all configured mirrors (direct mirrors followed by [`Self::mirror_conf_files`]).
    pub fn all_mirrors(&self) -> Result<Vec<Mirror>, MirrorError> {
        let mut all = self.mirrors.clone();
        for file in &self.mirror_conf_files {
            all.extend(file.mirrors()?);
        }
        Ok(all)
    }

    /// Returns repositories with mirrors applied.
    pub fn final_repositories(&self) -> Result<Vec<Arc<dyn Repository>>, MirrorError> {
        let mirrors = self.all_mirrors()?;
        Ok(Mirror::replace(&self.repositories, &mirrors))
    }

    /// Constructs the initial [`Resolution`] configured from [`Self::resolution_params`].
    #[must_use]
    pub fn initial_resolution(&self) -> Resolution {
        Self::fresh_resolution(
            self.final_dependencies(),
            &self.resolution_params,
            self.map_dependencies.clone(),
            self.boms.clone(),
        )
    }

    /// Builds a fresh [`Resolution`] with the supplied inputs and Coursier defaults.
    ///
    /// The previous result is ignored for the same reason as in
    /// [`Self::with_initial_resolution`]. Rule retries within a run are separate.
    #[deprecated(
        note = "configure a Resolve builder and call initial_resolution() because prior results are ignored"
    )]
    #[must_use]
    pub fn build_initial_resolution(
        dependencies: Vec<Dependency>,
        params: &ResolutionParams,
        _initial_resolution: Option<Resolution>,
        map_dependencies_opt: Option<DependencyMapFn>,
        boms: Vec<BomDependency>,
    ) -> Resolution {
        Self::fresh_resolution(dependencies, params, map_dependencies_opt, boms)
    }

    fn fresh_resolution(
        dependencies: Vec<Dependency>,
        params: &ResolutionParams,
        map_dependencies_opt: Option<DependencyMapFn>,
        boms: Vec<BomDependency>,
    ) -> Resolution {
        let scala_org = params
            .scala_organization_override()
            .cloned()
            .unwrap_or_else(|| {
                if params.typelevel() {
                    Organization::new("org.typelevel")
                } else {
                    Organization::new("org.scala-lang")
                }
            });

        let selected_sv = params.selected_scala_version_constraint();
        let force_scala_versions: Vec<(Module, VersionConstraint)> =
            if params.do_force_scala_version() {
                if selected_sv.as_str().starts_with('3') {
                    vec![
                        (
                            Module::new(scala_org.clone(), ModuleName::new("scala3-library_3")),
                            selected_sv.clone(),
                        ),
                        (
                            Module::new(scala_org.clone(), ModuleName::new("scala3-compiler_3")),
                            selected_sv.clone(),
                        ),
                    ]
                } else {
                    vec![
                        (
                            Module::new(scala_org.clone(), ModuleName::new("scala-library")),
                            selected_sv.clone(),
                        ),
                        (
                            Module::new(scala_org.clone(), ModuleName::new("scala-compiler")),
                            selected_sv.clone(),
                        ),
                        (
                            Module::new(scala_org.clone(), ModuleName::new("scala-reflect")),
                            selected_sv.clone(),
                        ),
                        (
                            Module::new(scala_org.clone(), ModuleName::new("scalap")),
                            selected_sv.clone(),
                        ),
                    ]
                }
            } else {
                Vec::new()
            };

        let scala_org_swap: Option<DependencyMapFn> =
            if scala_org == Organization::new("org.scala-lang") {
                None
            } else {
                let main_org = Organization::new("org.scala-lang");
                let target_org = scala_org.clone();
                let swap_mods: BTreeSet<ModuleName> = [
                    "scala-library",
                    "scala-library-all",
                    "scala-compiler",
                    "scala-reflect",
                    "scalap",
                    "scala3-library_3",
                    "scala3-compiler_3",
                ]
                .into_iter()
                .map(ModuleName::new)
                .collect();
                Some(Arc::new(move |mut dep: Dependency| {
                    if dep.module.organization == main_org
                        && swap_mods.contains(&dep.module.name)
                        && dep.module.attributes.is_empty()
                    {
                        dep.module.organization = target_org.clone();
                    }
                    dep
                }))
            };

        let typelevel_swap: Option<DependencyMapFn> = if params.typelevel() {
            let main_org = Organization::new("org.scala-lang");
            let typelevel_org = Organization::new("org.typelevel");
            let swap_mods: BTreeSet<ModuleName> = [
                "scala-compiler",
                "scala-library",
                "scala-library-all",
                "scala-reflect",
                "scalap",
            ]
            .into_iter()
            .map(ModuleName::new)
            .collect();
            Some(Arc::new(move |mut dep: Dependency| {
                if dep.module.organization == main_org
                    && swap_mods.contains(&dep.module.name)
                    && dep.module.attributes.is_empty()
                {
                    dep.module.organization = typelevel_org.clone();
                }
                dep
            }))
        } else {
            None
        };

        let mut map_fns: Vec<DependencyMapFn> = Vec::new();
        if let Some(f) = map_dependencies_opt {
            map_fns.push(f);
        }
        if let Some(f) = scala_org_swap {
            map_fns.push(f);
        }
        if let Some(f) = typelevel_swap {
            map_fns.push(f);
        }
        if params.do_force_scala_version() {
            map_fns.push(Arc::new(override_scala_module(
                selected_sv.clone(),
                scala_org,
            )));
        }
        if params.override_full_suffix() {
            map_fns.push(Arc::new(override_full_suffix(
                selected_sv.as_str().to_owned(),
            )));
        }
        let map_dependencies: Option<DependencyMapFn> = map_fns
            .into_iter()
            .reduce(|acc, next| Arc::new(move |dep: Dependency| acc(next(dep))));

        let actual_rec = params.actual_reconciliation();
        let reconciliation: Option<ReconciliationFn> = if actual_rec.is_empty() {
            None
        } else {
            let cache: Arc<Mutex<HashMap<Module, ConstraintReconciliation>>> =
                Arc::new(Mutex::new(HashMap::new()));
            Some(Arc::new(move |module: &Module| {
                if let Some(found) = cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(module)
                    .copied()
                {
                    return found;
                }
                let rec = actual_rec
                    .iter()
                    .find(|(matchers, _)| {
                        matchers.matches_with_attributes(
                            module.organization.as_str(),
                            module.name.as_str(),
                            &module.attributes,
                        )
                    })
                    .map_or(ConstraintReconciliation::Default, |(_, r)| *r);
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                *guard.entry(module.clone()).or_insert(rec)
            }))
        };

        let mut force_versions = params.force_versions().clone();
        for (m, vc) in force_scala_versions {
            force_versions.insert(m, vc);
        }

        let keep_optional = params.keep_optional_dependencies();
        let filter: DependencyFilterFn =
            Arc::new(move |dep: &Dependency| keep_optional || dep.optional != Some(true));

        let os_info = params.os_info().cloned().unwrap_or_else(|| {
            if params.use_system_os_info() {
                system_os_info()
            } else {
                Default::default()
            }
        });

        let jdk_version = params.jdk_version().cloned().or_else(|| {
            if params.use_system_jdk_version() {
                system_jdk_version()
            } else {
                None
            }
        });

        let user_activations = if params.profiles().is_empty() {
            None
        } else {
            Some(
                params
                    .profiles()
                    .iter()
                    .map(|p| match p.strip_prefix('!') {
                        Some(name) => (name.to_owned(), false),
                        None => (p.clone(), true),
                    })
                    .collect(),
            )
        };

        let mut res = Resolution::new();
        res.root_dependencies = dependencies;
        res.force_versions = force_versions;
        res.filter = Some(filter);
        res.reconciliation = reconciliation;
        res.os_info = os_info;
        res.jdk_version = jdk_version;
        res.user_activations = user_activations;
        res.map_dependencies = map_dependencies;
        res.extra_properties = params.properties().to_vec();
        res.force_properties = params.forced_properties().clone();
        res.default_configuration = params.default_configuration().clone();
        if let Some(keep_provided) = params.keep_provided_dependencies() {
            res.keep_provided_dependencies = keep_provided;
        }
        if let Some(force_dep_mgmt) = params.force_dep_mgmt_versions() {
            res.force_dep_mgmt_versions = force_dep_mgmt;
        }
        res.ignore_optional_from_dep_mgmt = params.ignore_optional_from_dep_mgmt();
        if let Some(enable_overrides) = params.enable_dependency_overrides() {
            res.enable_dependency_overrides = enable_overrides;
        }
        res.boms = boms;
        res
    }

    /// Validates that `resolution` finished cleanly without errors or conflicts.
    pub fn validate(
        resolution: &Resolution,
        params: &ResolutionParams,
    ) -> Result<(), ResolutionError> {
        let mut errors = Vec::new();
        if !resolution.is_done() {
            errors.push(ResolutionError::MaximumIterationReached {
                resolution: Box::new(resolution.clone()),
            });
        }
        for ((module, version_constraint), per_repo_errors) in resolution.errors() {
            errors.push(ResolutionError::CantDownloadModule {
                resolution: Box::new(resolution.clone()),
                module: Box::new(module),
                version_constraint: Box::new(version_constraint),
                per_repository_errors: per_repo_errors,
            });
        }
        if !resolution.conflicts.is_empty() {
            errors.push(ResolutionError::ConflictingDependencies {
                resolution: Box::new(resolution.clone()),
                conflicts: resolution.conflicts.iter().cloned().collect(),
                render_module_version: params.render_module_version().cloned(),
            });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ResolutionError::from_errors(errors))
        }
    }

    fn build_fetcher(&self, repos: Vec<Arc<dyn Repository>>) -> BatchFetcher
    where
        C: Clone,
    {
        let cache = self.cache.clone();
        let base: BatchFetcher = Arc::new(move |batch: Vec<ModuleVersionConstraint>| {
            let repos = repos.clone();
            let cache = cache.clone();
            Box::pin(async move {
                let futs = batch.into_iter().map(|(module, constraint)| {
                    let repos = repos.clone();
                    let cache = cache.clone();
                    async move {
                        let outcome =
                            ResolutionProcess::fetch_one(&repos, &module, &constraint, &cache)
                                .await;
                        ((module, constraint), outcome)
                    }
                });
                join_all(futs).await
            })
        });
        match &self.transform_fetcher {
            Some(tf) => tf(base),
            None => base,
        }
    }

    async fn run_process(&self, res: Resolution, fetcher: &BatchFetcher) -> Resolution {
        let max_iterations = self.resolution_params.max_iterations();
        let logger = self.cache.metadata_logger();
        with_logger(logger, None, async {
            ResolutionProcess::new(res)
                .run_async(|batch| fetcher(batch), max_iterations)
                .await
        })
        .await
    }

    /// Runs dependency resolution and enforces configured rules, returning both the final
    /// [`Resolution`] and any rule warnings (`RuleResolution::Warn`).
    pub async fn run_with_conflicts(
        &self,
    ) -> Result<(Resolution, Vec<UnsatisfiedRule>), ResolutionError>
    where
        C: Clone,
    {
        let repos = self
            .final_repositories()
            .map_err(|source| ResolutionError::MirrorError {
                resolution: Box::new(self.initial_resolution()),
                source,
            })?;
        let fetcher = self.build_fetcher(repos);
        let initial_res = self.initial_resolution();
        let mut res = self.run_process(initial_res, &fetcher).await;
        Self::validate(&res, &self.resolution_params)?;

        let rules = self.resolution_params.actual_rules();
        let mut warnings = Vec::new();

        for (rule, rule_res) in &rules {
            match rule.enforce(&res, *rule_res).map_err(|e| *e)? {
                RuleOutcome::Satisfied => {}
                RuleOutcome::Warned(c) => warnings.push(c),
                RuleOutcome::Retry(mut next_res) => {
                    next_res.dependency_set = DependencySet::empty();
                    next_res.conflicts.clear();
                    res = self.run_process(*next_res, &fetcher).await;
                    Self::validate(&res, &self.resolution_params)?;
                }
            }
        }

        Self::validate_all_rules(&res, &rules)?;
        Ok((res, warnings))
    }

    fn validate_all_rules(
        res: &Resolution,
        rules: &[(Rule, RuleResolution)],
    ) -> Result<(), ResolutionError> {
        for (rule, rule_res) in rules {
            if *rule_res == RuleResolution::Warn {
                continue;
            }
            if let Some(conflict) = rule.check(res) {
                return Err(ResolutionError::UnsatisfiedRule {
                    resolution: Box::new(res.clone()),
                    conflict: Box::new(conflict),
                });
            }
        }
        Ok(())
    }

    /// Runs dependency resolution and returns the resolved [`Resolution`].
    pub async fn run(&self) -> Result<Resolution, ResolutionError>
    where
        C: Clone,
    {
        self.run_with_conflicts().await.map(|(res, _)| res)
    }

    /// Blocking wrapper around [`Self::run_with_conflicts`].
    #[cfg(feature = "blocking")]
    pub fn run_with_conflicts_blocking(
        &self,
    ) -> Result<(Resolution, Vec<UnsatisfiedRule>), ResolutionError>
    where
        C: Clone,
    {
        block_on(self.run_with_conflicts())
    }

    /// Blocking wrapper around [`Self::run`].
    #[cfg(feature = "blocking")]
    pub fn run_blocking(&self) -> Result<Resolution, ResolutionError>
    where
        C: Clone,
    {
        block_on(self.run())
    }
}
