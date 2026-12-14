use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use futures_util::future::join_all;
use rustier_cache::FileCache;
use rustier_core::{
    MetadataOperation, Module, Repository, RepositoryError, RepositoryFailure, SourceMatch,
    Versions as CoreVersions,
};
use rustier_versions::Version;

#[cfg(feature = "blocking")]
use crate::blocking::block_on;
use crate::cache_ext::{MetadataCache, with_logger};
use crate::defaults::{default_mirror_conf_files, default_repositories};
use crate::error::Error;
use crate::repositories::RepositoryConfig;
use crate::routing::Lookup;

/// High-level async version-listing builder (`coursier.Versions`).
#[derive(Clone)]
pub struct Versions<C = FileCache> {
    cache: C,
    module: Option<Module>,
    sources: RepositoryConfig,
}

impl<C: fmt::Debug> fmt::Debug for Versions<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Versions")
            .field("cache", &self.cache)
            .field("module", &self.module)
            .field("sources", &self.sources)
            .finish()
    }
}

impl Default for Versions<FileCache> {
    fn default() -> Self {
        Self::new()
    }
}

impl Versions<FileCache> {
    /// Creates a [`Versions`] builder backed by [`FileCache::new()`] with deterministic
    /// zero-env defaults (Maven Central only and no ambient mirror config files).
    ///
    /// Use [`Self::from_env`] to load ambient Coursier/proxy environment settings.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache(FileCache::new())
    }

    /// Creates a [`Versions`] builder using [`FileCache::from_env()`], default repositories,
    /// and default mirror config files.
    #[must_use]
    pub fn from_env() -> Self {
        Self::with_cache(FileCache::from_env())
            .with_repositories(default_repositories())
            .add_mirror_conf_files(default_mirror_conf_files())
    }
}

impl<C: MetadataCache> Versions<C> {
    /// Creates a [`Versions`] builder using `cache` with deterministic zero-env defaults
    /// (Maven Central only and no ambient mirror config files).
    #[must_use]
    pub fn with_cache(cache: C) -> Self {
        Self::with_sources(cache, RepositoryConfig::default())
    }

    pub(crate) fn with_sources(cache: C, sources: RepositoryConfig) -> Self {
        Self {
            cache,
            module: None,
            sources,
        }
    }

    #[must_use]
    pub fn cache(&self) -> &C {
        &self.cache
    }

    #[must_use]
    pub fn module(&self) -> Option<&Module> {
        self.module.as_ref()
    }

    crate::repositories::repository_methods!(sources);

    #[must_use]
    pub fn with_new_cache<C2: MetadataCache>(self, cache: C2) -> Versions<C2> {
        Versions {
            cache,
            module: self.module,
            sources: self.sources,
        }
    }

    #[must_use]
    pub fn with_module(mut self, module: Module) -> Self {
        self.module = Some(module);
        self
    }

    /// Queries all eligible repositories concurrently and returns per-repository outcomes.
    ///
    /// Missing input and routing/configuration failures are errors. Once lookups
    /// begin, even a failure at every source produces an inspectable result.
    /// In that case [`VersionsResult::versions`] returns `None`.
    pub async fn run(&self) -> Result<VersionsResult, Error> {
        let module = self.module.as_ref().ok_or(Error::MissingModule)?;
        let repos = self.sources.prepared()?;
        let logger = self.cache.metadata_logger();
        let results = with_logger(logger, None, async {
            let repos =
                repos
                    .select(module, Lookup::Versions)
                    .map_err(|denied| Error::VersionsLookup {
                        module: Box::new(module.clone()),
                        per_repository_errors: vec![RepositoryFailure::new(
                            MetadataOperation::Versions,
                            denied,
                        )],
                    })?;
            let futs = repos.iter().map(|repo| {
                let repo = Arc::clone(repo);
                let cache = &self.cache;
                async move {
                    let res = repo.fetch_versions(module, cache).await.map(|f| f.versions);
                    VersionLookup {
                        module: module.clone(),
                        source: repo.source_match(),
                        repository: repo,
                        pass: cache
                            .current_pass()
                            .or_else(|| res.as_ref().err().and_then(RepositoryError::pass)),
                        result: res,
                    }
                }
            });
            Ok::<_, Error>(join_all(futs).await)
        })
        .await?;

        Ok(VersionsResult { results })
    }

    /// Blocking wrapper around [`Self::run`].
    #[cfg(feature = "blocking")]
    pub fn run_blocking(&self) -> Result<VersionsResult, Error> {
        block_on(self.run())
    }
}

/// A version listing keyed by module and logical source, including eligible aliases.
/// The original repository remains available for repository-specific inspection.
#[derive(Clone)]
#[non_exhaustive]
pub struct VersionLookup {
    pub module: Module,
    pub source: SourceMatch,
    pub repository: Arc<dyn Repository>,
    /// Zero-based policy pass when the metadata provider reports one.
    pub pass: Option<usize>,
    pub result: Result<CoreVersions, RepositoryError>,
}

impl fmt::Debug for VersionLookup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VersionLookup")
            .field("module", &self.module)
            .field("source", &self.source)
            .field("pass", &self.pass)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

/// Per-repository results returned by [`Versions::run`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct VersionsResult {
    results: Vec<VersionLookup>,
}

impl VersionsResult {
    /// Per-repository successes and failures in lookup order.
    #[must_use]
    pub fn results(&self) -> &[VersionLookup] {
        &self.results
    }

    /// True if at least one lookup ran and none succeeded.
    #[must_use]
    pub fn all_failed(&self) -> bool {
        !self.results.is_empty() && self.results.iter().all(|lookup| lookup.result.is_err())
    }

    /// Merges successful listings. Returns `None` if every lookup failed.
    /// An empty success or zero configured repositories yields `Some` with no versions.
    /// Inspect [`Self::results`] for individual failures even on partial success.
    #[must_use]
    pub fn versions(&self) -> Option<CoreVersions> {
        if self.all_failed() {
            return None;
        }
        let successful: Vec<&CoreVersions> = self
            .results
            .iter()
            .filter_map(|lookup| lookup.result.as_ref().ok())
            .collect();
        Some(merge_versions(&successful))
    }
}

fn merge_versions(versions: &[&CoreVersions]) -> CoreVersions {
    if versions.is_empty() {
        return CoreVersions::empty();
    }
    if versions.len() == 1 {
        return versions[0].clone();
    }

    let latest = versions
        .iter()
        .map(|v| v.latest.clone())
        .max()
        .unwrap_or_else(Version::zero);
    let release = versions
        .iter()
        .map(|v| v.release.clone())
        .max()
        .unwrap_or_else(Version::zero);

    let available_set: BTreeSet<Version> = versions
        .iter()
        .flat_map(|v| v.available.iter().cloned())
        .collect();
    let available: Vec<Version> = available_set.into_iter().collect();

    let last_updated = versions.iter().filter_map(|v| v.last_updated).max();

    CoreVersions {
        latest,
        release,
        available,
        last_updated,
    }
}
