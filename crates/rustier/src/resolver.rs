//! Reusable configuration for independent operations on the caller's runtime.

use rustier_cache::FileCache;
use rustier_core::{Dependency, Module, Resolution};

use crate::repositories::RepositoryConfig;
use crate::{
    Artifacts, Cache, CoursierEnv, Fetch, MetadataCache, ResolutionParams, Resolve, Versions,
};

/// Starts independent requests with the same providers and repository defaults.
///
/// Cloning the providers shares their underlying resources when the provider
/// supports it. In particular, [`FileCache`] clones share the HTTP client and
/// host backoff. Each operation owns its roots, settings and solver state.
/// Configure an individual builder to override the defaults for one request.
///
/// ```no_run
/// use rustier::{Dependency, Resolver, repositories};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let resolver = Resolver::new().with_repositories([repositories::central()]);
/// let app: Dependency = "org.slf4j:slf4j-api:2.0.16".parse()?;
/// let files = resolver.fetch([app.clone()]).run().await?.into_files();
/// let listing = resolver.versions(app.module.clone()).run().await?;
/// let versions = listing.versions().ok_or("all version lookups failed")?;
/// let graph = resolver.resolve([app]).run().await?.into_resolution();
/// let sources = resolver.artifacts(graph)
///     .add_classifier(rustier::Classifier::sources())
///     .run().await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct Resolver<MC = FileCache, AC = MC> {
    metadata_cache: MC,
    artifact_cache: AC,
    sources: RepositoryConfig,
    params: ResolutionParams,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    /// Use the deterministic defaults of [`FileCache::new`] and Maven Central.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache(FileCache::new())
    }

    /// Capture ambient configuration once for all requests.
    /// Use [`CoursierEnv::resolver`] to also inspect configuration warnings.
    #[must_use]
    pub fn from_env() -> Self {
        CoursierEnv::from_env().resolver()
    }
}

impl<C: Cache + Clone> Resolver<C> {
    /// Use a single provider for metadata and file downloads.
    #[must_use]
    pub fn with_cache(cache: C) -> Self {
        Self::with_caches(cache.clone(), cache)
    }
}

impl<MC: MetadataCache, AC: Cache> Resolver<MC, AC> {
    /// Use separate metadata and binary providers without reading ambient settings.
    #[must_use]
    pub fn with_caches(metadata_cache: MC, artifact_cache: AC) -> Self {
        Self {
            metadata_cache,
            artifact_cache,
            sources: RepositoryConfig::default(),
            params: ResolutionParams::new(),
        }
    }

    crate::repositories::repository_methods!(sources);

    /// Returns the defaults inherited by new resolution and fetch requests.
    #[must_use]
    pub fn resolution_params(&self) -> &ResolutionParams {
        &self.params
    }

    /// Modifies the existing defaults, retaining any unchanged OS and JDK settings.
    #[must_use]
    pub fn map_resolution_params(
        mut self,
        configure: impl FnOnce(ResolutionParams) -> ResolutionParams,
    ) -> Self {
        self.params = configure(self.params);
        self
    }

    /// Replaces all resolution defaults, including any captured OS and JDK inputs.
    /// Use [`Self::map_resolution_params`] to change just one option.
    #[must_use]
    pub fn with_resolution_params(mut self, params: ResolutionParams) -> Self {
        self.params = params;
        self
    }

    /// Queries available versions using this resolver's metadata provider.
    #[must_use]
    pub fn versions(&self, module: Module) -> Versions<MC>
    where
        MC: Clone,
    {
        Versions::with_sources(self.metadata_cache.clone(), self.sources.clone())
            .with_module(module)
    }

    /// Selects files from an existing resolution without resolving again.
    #[must_use]
    pub fn artifacts(&self, resolution: Resolution) -> Artifacts<AC>
    where
        AC: Clone,
    {
        Artifacts::with_cache(self.artifact_cache.clone()).with_resolution(resolution)
    }
}

impl<MC: MetadataCache + Clone + 'static, AC: Cache> Resolver<MC, AC> {
    /// Starts a fresh metadata-only resolution with roots in declaration order.
    #[must_use]
    pub fn resolve(&self, roots: impl IntoIterator<Item = Dependency>) -> Resolve<MC> {
        Resolve::with_sources(self.metadata_cache.clone(), self.sources.clone())
            .with_resolution_params(self.params.clone())
            .with_dependencies(roots)
    }

    /// Resolves an independent set of roots and downloads its artifacts.
    /// Use [`Fetch::map_resolve`] and [`Fetch::map_artifacts`] to customize either phase.
    #[must_use]
    pub fn fetch(&self, roots: impl IntoIterator<Item = Dependency>) -> Fetch<MC, AC>
    where
        AC: Clone,
    {
        Fetch::from_parts(
            self.resolve(roots),
            Artifacts::with_cache(self.artifact_cache.clone()),
        )
    }
}

impl<AC: Cache> Resolver<FileCache, AC> {
    /// Start a lazy HTTP Last-Modified query for one exact Maven POM.
    /// This is evidence about the repository copy, never a guaranteed release date.
    #[must_use]
    pub fn pom_last_modified(
        &self,
        module: Module,
        version: crate::Version,
    ) -> crate::PomLastModified {
        crate::PomLastModified::new(
            self.metadata_cache.clone(),
            self.sources.clone(),
            module,
            version,
        )
    }

    /// Query the POM from the winning project source, including POM-only modules.
    /// Use the resolver that produced this resolution. Never substitutes a different
    /// repository, even if publication routing selected another source for the JAR.
    pub async fn selected_pom_last_modified(
        &self,
        resolution: &Resolution,
        module: &Module,
    ) -> Result<Option<std::time::SystemTime>, crate::PomLastModifiedError> {
        crate::pom_time::selected(&self.metadata_cache, &self.sources, resolution, module).await
    }
}

impl<MC: MetadataCache> Resolver<MC, FileCache> {
    /// Restores caller-projected Maven artifact lists without resolving metadata.
    /// See [`crate::replay`] for validation, fallback and offline lookup.
    #[must_use]
    pub fn replay(
        &self,
        lists: impl IntoIterator<Item = impl IntoIterator<Item = crate::replay::ReplayItem>>,
    ) -> crate::replay::Replay {
        crate::replay::Replay::new(
            self.artifact_cache.clone(),
            self.sources.clone(),
            lists
                .into_iter()
                .map(|list| list.into_iter().collect())
                .collect(),
        )
    }
}
