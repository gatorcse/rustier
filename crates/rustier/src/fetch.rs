use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use rustier_cache::FileCache;
use rustier_core::{
    Artifact, BomDependency, Classifier, Dependency, Module, Publication, Repository, Resolution,
    Type,
};
use rustier_versions::VersionConstraint;

use crate::artifacts::{
    Artifacts, ArtifactsResult, ExtraArtifactsFn, MainArtifacts, TransformArtifactsFn,
};
#[cfg(feature = "blocking")]
use crate::blocking::block_on;
use crate::cache_ext::{Cache, MetadataCache};
use crate::error::Error;
use crate::mirror::{Mirror, MirrorConfFile};
use crate::params::ResolutionParams;
use crate::resolve::{BatchFetcher, Resolve};

/// High-level async dependency resolver + artifact fetcher (`coursier.Fetch`).
#[derive(Clone)]
pub struct Fetch<RC = FileCache, AC = RC> {
    resolve: Resolve<RC>,
    artifacts: Artifacts<AC>,
}

impl<RC: fmt::Debug, AC: fmt::Debug> fmt::Debug for Fetch<RC, AC> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fetch")
            .field("resolve", &self.resolve)
            .field("artifacts", &self.artifacts)
            .finish()
    }
}

impl Default for Fetch<FileCache, FileCache> {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetch<FileCache, FileCache> {
    /// Creates a [`Fetch`] builder backed by [`FileCache::new()`] with deterministic
    /// zero-env defaults (Maven Central only, no ambient mirror config files, and
    /// [`ResolutionParams::new()`]).
    ///
    /// Use [`Self::from_env`] to load ambient Coursier/proxy environment settings.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache(FileCache::new())
    }

    /// Creates a [`Fetch`] builder initialized from environment defaults, sharing a single
    /// [`FileCache::from_env()`] instance between dependency resolution and artifact downloading.
    #[must_use]
    pub fn from_env() -> Self {
        let cache = FileCache::from_env();
        Self {
            resolve: Resolve::with_cache(cache.clone()).with_env_defaults(),
            artifacts: Artifacts::with_cache(cache),
        }
    }
}

impl<C: Cache + Clone + 'static> Fetch<C, C> {
    /// Creates a [`Fetch`] builder backed by `cache` with deterministic zero-env defaults.
    #[must_use]
    pub fn with_cache(cache: C) -> Self {
        Self {
            resolve: Resolve::with_cache(cache.clone()),
            artifacts: Artifacts::with_cache(cache),
        }
    }
}

impl<RC: MetadataCache + Clone + 'static, AC: Cache> Fetch<RC, AC> {
    /// Combines a resolver using any [`MetadataCache`] with a downloader using a
    /// full [`Cache`]. The two providers can have different types.
    #[must_use]
    pub fn from_parts(resolve: Resolve<RC>, artifacts: Artifacts<AC>) -> Self {
        Self { resolve, artifacts }
    }

    /// Configures the resolution step while preserving the artifact builder.
    #[must_use]
    pub fn map_resolve<MC: MetadataCache + Clone + 'static>(
        self,
        configure: impl FnOnce(Resolve<RC>) -> Resolve<MC>,
    ) -> Fetch<MC, AC> {
        Fetch::from_parts(configure(self.resolve), self.artifacts)
    }

    /// Configures publication selection and downloads while preserving the resolver.
    #[must_use]
    pub fn map_artifacts<C: Cache>(
        self,
        configure: impl FnOnce(Artifacts<AC>) -> Artifacts<C>,
    ) -> Fetch<RC, C> {
        Fetch::from_parts(self.resolve, configure(self.artifacts))
    }

    #[must_use]
    pub fn resolve_builder(&self) -> &Resolve<RC> {
        &self.resolve
    }

    #[must_use]
    pub fn artifacts_builder(&self) -> &Artifacts<AC> {
        &self.artifacts
    }

    #[must_use]
    pub fn dependencies(&self) -> &[Dependency] {
        self.resolve.dependencies()
    }

    #[must_use]
    pub fn repositories(&self) -> &[Arc<dyn Repository>] {
        self.resolve.repositories()
    }

    #[must_use]
    pub fn mirrors(&self) -> &[Mirror] {
        self.resolve.mirrors()
    }

    #[must_use]
    pub fn mirror_conf_files(&self) -> &[MirrorConfFile] {
        self.resolve.mirror_conf_files()
    }

    #[must_use]
    pub fn resolution_params(&self) -> &ResolutionParams {
        self.resolve.resolution_params()
    }

    #[must_use]
    pub fn boms(&self) -> &[BomDependency] {
        self.resolve.boms()
    }

    #[must_use]
    pub fn classifiers(&self) -> &BTreeSet<Classifier> {
        self.artifacts.classifiers()
    }

    #[must_use]
    pub fn main_artifacts(&self) -> MainArtifacts {
        self.artifacts.main_artifacts()
    }

    #[must_use]
    pub fn with_dependencies<I>(mut self, dependencies: I) -> Self
    where
        I: IntoIterator<Item = Dependency>,
    {
        self.resolve = self.resolve.with_dependencies(dependencies);
        self
    }

    #[must_use]
    pub fn add_dependency(mut self, dependency: Dependency) -> Self {
        self.resolve = self.resolve.add_dependency(dependency);
        self
    }

    #[must_use]
    pub fn add_dependencies<I>(mut self, dependencies: I) -> Self
    where
        I: IntoIterator<Item = Dependency>,
    {
        self.resolve = self.resolve.add_dependencies(dependencies);
        self
    }

    #[must_use]
    pub fn add_bom(mut self, module: Module, version: VersionConstraint) -> Self {
        self.resolve = self.resolve.add_bom(module, version);
        self
    }

    #[must_use]
    pub fn add_boms<I>(mut self, boms: I) -> Self
    where
        I: IntoIterator<Item = BomDependency>,
    {
        self.resolve = self.resolve.add_boms(boms);
        self
    }

    #[must_use]
    pub fn with_repositories<I>(mut self, repositories: I) -> Self
    where
        I: IntoIterator,
        I::Item: crate::repositories::IntoRepository,
    {
        self.resolve = self.resolve.with_repositories(repositories);
        self
    }

    /// Clears all configured repositories.
    #[must_use]
    pub fn no_repositories(self) -> Self {
        self.map_resolve(Resolve::no_repositories)
    }

    #[must_use]
    pub fn add_repository(mut self, repository: impl Repository + 'static) -> Self {
        self.resolve = self.resolve.add_repository(repository);
        self
    }

    #[must_use]
    pub fn add_repositories<I>(mut self, repositories: I) -> Self
    where
        I: IntoIterator,
        I::Item: crate::repositories::IntoRepository,
    {
        self.resolve = self.resolve.add_repositories(repositories);
        self
    }

    #[must_use]
    pub fn no_mirrors(mut self) -> Self {
        self.resolve = self.resolve.no_mirrors();
        self
    }

    #[must_use]
    pub fn with_mirrors<I>(mut self, mirrors: I) -> Self
    where
        I: IntoIterator<Item = Mirror>,
    {
        self.resolve = self.resolve.with_mirrors(mirrors);
        self
    }

    #[must_use]
    pub fn add_mirror(mut self, mirror: Mirror) -> Self {
        self.resolve = self.resolve.add_mirror(mirror);
        self
    }

    #[must_use]
    pub fn add_mirrors<I>(mut self, mirrors: I) -> Self
    where
        I: IntoIterator<Item = Mirror>,
    {
        self.resolve = self.resolve.add_mirrors(mirrors);
        self
    }

    #[must_use]
    pub fn with_mirror_conf_files<I>(mut self, files: I) -> Self
    where
        I: IntoIterator<Item = MirrorConfFile>,
    {
        self.resolve = self.resolve.with_mirror_conf_files(files);
        self
    }

    #[must_use]
    pub fn add_mirror_conf_files<I>(mut self, files: I) -> Self
    where
        I: IntoIterator<Item = MirrorConfFile>,
    {
        self.resolve = self.resolve.add_mirror_conf_files(files);
        self
    }

    /// Replaces [`Self::resolution_params`] wholesale.
    ///
    /// Note that [`ResolutionParams::new()`] disables `use_system_os_info` and
    /// `use_system_jdk_version`; when customizing a [`Fetch::from_env()`] builder,
    /// prefer [`Self::map_resolution_params`] or [`ResolutionParams::from_env()`].
    #[must_use]
    pub fn with_resolution_params(mut self, params: ResolutionParams) -> Self {
        self.resolve = self.resolve.with_resolution_params(params);
        self
    }

    #[must_use]
    pub fn map_resolution_params<F>(mut self, f: F) -> Self
    where
        F: FnOnce(ResolutionParams) -> ResolutionParams,
    {
        self.resolve = self.resolve.map_resolution_params(f);
        self
    }

    #[must_use]
    pub fn with_new_cache<C2: Cache + Clone + 'static>(self, cache: C2) -> Fetch<C2, C2> {
        Fetch {
            resolve: self.resolve.with_new_cache(cache.clone()),
            artifacts: self.artifacts.with_new_cache(cache),
        }
    }

    #[must_use]
    pub fn with_resolve_cache<C2: MetadataCache + Clone + 'static>(
        self,
        cache: C2,
    ) -> Fetch<C2, AC> {
        Fetch {
            resolve: self.resolve.with_new_cache(cache),
            artifacts: self.artifacts,
        }
    }

    #[must_use]
    pub fn with_artifacts_cache<C2: Cache>(self, cache: C2) -> Fetch<RC, C2> {
        Fetch {
            resolve: self.resolve,
            artifacts: self.artifacts.with_new_cache(cache),
        }
    }

    #[must_use]
    pub fn with_other_artifacts_caches(mut self, caches: Vec<Arc<dyn Cache>>) -> Self {
        self.artifacts = self.artifacts.with_other_caches(caches);
        self
    }

    #[must_use]
    pub fn with_transform_fetcher<F>(mut self, f: F) -> Self
    where
        F: Fn(BatchFetcher) -> BatchFetcher + Send + Sync + 'static,
    {
        self.resolve = self.resolve.with_transform_fetcher(f);
        self
    }

    #[must_use]
    pub fn with_classifiers(mut self, classifiers: BTreeSet<Classifier>) -> Self {
        self.artifacts = self.artifacts.with_classifiers(classifiers);
        self
    }

    /// Requests a classifier across the resolved dependencies.
    ///
    /// With [`MainArtifacts::Auto`], requesting any classifier excludes main
    /// artifacts. Only `sources` and `javadoc` add types to the automatic filter.
    /// A request for `tests` or `linux` alone therefore returns an empty list
    /// even if the JAR exists. Select the matching Maven type or call
    /// [`Self::all_artifact_types`]. See [`Artifacts::add_classifier`] for the
    /// equivalent operation on an existing resolution.
    ///
    /// ```no_run
    /// use rustier::{Classifier, Fetch, Type};
    ///
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let fetch = Fetch::new().add_dependency("demo:root:1".parse()?);
    /// let tests = fetch.clone()
    ///     .add_classifier(Classifier::tests())
    ///     .add_artifact_type(Type::test_jar())
    ///     .run().await?;
    /// let linux = fetch
    ///     .add_classifier(Classifier::new("linux"))
    ///     .all_artifact_types()
    ///     .run().await?;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn add_classifier(mut self, classifier: Classifier) -> Self {
        self.artifacts = self.artifacts.add_classifier(classifier);
        self
    }

    #[must_use]
    pub fn add_classifiers<I>(mut self, classifiers: I) -> Self
    where
        I: IntoIterator<Item = Classifier>,
    {
        self.artifacts = self.artifacts.add_classifiers(classifiers);
        self
    }

    #[must_use]
    pub fn with_main_artifacts(mut self, main_artifacts: MainArtifacts) -> Self {
        self.artifacts = self.artifacts.with_main_artifacts(main_artifacts);
        self
    }

    #[must_use]
    pub fn with_artifact_types(mut self, types: Option<BTreeSet<Type>>) -> Self {
        self.artifacts = self.artifacts.with_artifact_types(types);
        self
    }

    /// Adds to the explicit type filter. The first explicit type replaces the
    /// inferred defaults. See [`Self::add_classifier`] for an example.
    #[must_use]
    pub fn add_artifact_type(mut self, artifact_type: Type) -> Self {
        self.artifacts = self.artifacts.add_artifact_type(artifact_type);
        self
    }

    #[must_use]
    pub fn add_artifact_types<I>(mut self, types: I) -> Self
    where
        I: IntoIterator<Item = Type>,
    {
        self.artifacts = self.artifacts.add_artifact_types(types);
        self
    }

    /// Accepts all publication types for the selected classifiers and main
    /// artifact policy. See [`Self::add_classifier`] for examples.
    #[must_use]
    pub fn all_artifact_types(mut self) -> Self {
        self.artifacts = self.artifacts.all_artifact_types();
        self
    }

    #[must_use]
    pub fn add_extra_artifacts<F>(mut self, f: F) -> Self
    where
        F: Fn(&[(Dependency, Publication, Artifact)]) -> Vec<Artifact> + Send + Sync + 'static,
    {
        self.artifacts = self.artifacts.add_extra_artifacts(f);
        self
    }

    #[must_use]
    pub fn with_extra_artifacts(mut self, extra: Vec<ExtraArtifactsFn>) -> Self {
        self.artifacts = self.artifacts.with_extra_artifacts(extra);
        self
    }

    #[must_use]
    pub fn no_extra_artifacts(mut self) -> Self {
        self.artifacts = self.artifacts.no_extra_artifacts();
        self
    }

    #[must_use]
    pub fn add_transform_artifacts<F>(mut self, f: F) -> Self
    where
        F: Fn(Vec<(Dependency, Publication, Artifact)>) -> Vec<(Dependency, Publication, Artifact)>
            + Send
            + Sync
            + 'static,
    {
        self.artifacts = self.artifacts.add_transform_artifacts(f);
        self
    }

    #[must_use]
    pub fn with_transform_artifacts(mut self, transforms: Vec<TransformArtifactsFn>) -> Self {
        self.artifacts = self.artifacts.with_transform_artifacts(transforms);
        self
    }

    #[must_use]
    pub fn with_classpath_order(mut self, classpath_order: bool) -> Self {
        self.artifacts = self.artifacts.with_classpath_order(classpath_order);
        self
    }

    /// Resolves dependencies and downloads all matching artifacts, returning full details.
    pub async fn run_result(&self) -> Result<FetchResult, Error> {
        let resolution = self.resolve.run().await?;
        let artifacts_result = self
            .artifacts
            .run_result_for(std::slice::from_ref(&resolution))
            .await?;
        Ok(FetchResult {
            resolution,
            artifacts_result,
        })
    }

    /// Resolves dependencies and downloads all matching artifact files.
    pub async fn run(&self) -> Result<Vec<PathBuf>, Error> {
        Ok(self.run_result().await?.files())
    }

    /// Blocking wrapper around [`Self::run_result`].
    #[cfg(feature = "blocking")]
    pub fn run_result_blocking(&self) -> Result<FetchResult, Error> {
        block_on(self.run_result())
    }

    /// Blocking wrapper around [`Self::run`].
    ///
    /// ```rust no_run
    /// use rustier::{Dependency, Fetch, FileCache};
    ///
    /// fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///     let dep: Dependency = "org.slf4j:slf4j-api:2.0.16".parse()?;
    ///     let cache = FileCache::with_location("/tmp/rustier-cache");
    ///
    ///     let files = Fetch::with_cache(cache)
    ///         .add_dependency(dep)
    ///         .run_blocking()?;
    ///
    ///     println!("Fetched {} files", files.len());
    ///     Ok(())
    /// }
    /// ```
    #[cfg(feature = "blocking")]
    pub fn run_blocking(&self) -> Result<Vec<PathBuf>, Error> {
        block_on(self.run())
    }
}

/// Detailed result returned by [`Fetch::run_result`].
#[derive(Clone, Debug, Default)]
pub struct FetchResult {
    pub resolution: Resolution,
    pub artifacts_result: ArtifactsResult,
}

impl FetchResult {
    #[must_use]
    pub fn full_detailed_artifacts(
        &self,
    ) -> &[(Dependency, Publication, Artifact, Option<PathBuf>)] {
        &self.artifacts_result.full_detailed_artifacts
    }

    #[must_use]
    pub fn full_extra_artifacts(&self) -> &[(Artifact, Option<PathBuf>)] {
        &self.artifacts_result.full_extra_artifacts
    }

    #[must_use]
    pub fn full_artifacts(&self) -> Vec<(Artifact, Option<PathBuf>)> {
        self.artifacts_result.full_artifacts()
    }

    #[must_use]
    pub fn artifacts(&self) -> Vec<(Artifact, PathBuf)> {
        self.artifacts_result.artifacts()
    }

    #[must_use]
    pub fn detailed_artifacts(&self) -> Vec<(Dependency, Publication, Artifact, PathBuf)> {
        self.artifacts_result.detailed_artifacts()
    }

    #[must_use]
    pub fn extra_artifacts(&self) -> Vec<(Artifact, PathBuf)> {
        self.artifacts_result.extra_artifacts()
    }

    #[must_use]
    pub fn files(&self) -> Vec<PathBuf> {
        self.artifacts_result.files()
    }
}
