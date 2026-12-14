use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use futures_util::future::join_all;
use rustier_cache::FileCache;
use rustier_core::{Module, Repository, RepositoryError, Versions as CoreVersions};
use rustier_versions::Version;

#[cfg(feature = "blocking")]
use crate::blocking::block_on;
use crate::cache_ext::{MetadataCache, with_logger};
use crate::defaults::{default_mirror_conf_files, default_repositories};
use crate::error::{Error, MirrorError};
use crate::mirror::{Mirror, MirrorConfFile};
use crate::repositories;

/// High-level async version-listing builder (`coursier.Versions`).
#[derive(Clone)]
pub struct Versions<C = FileCache> {
    cache: C,
    module: Option<Module>,
    repositories: Vec<Arc<dyn Repository>>,
    mirror_conf_files: Vec<MirrorConfFile>,
    mirrors: Vec<Mirror>,
}

impl<C: fmt::Debug> fmt::Debug for Versions<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let repos: Vec<String> = self.repositories.iter().map(|r| r.repr()).collect();
        f.debug_struct("Versions")
            .field("cache", &self.cache)
            .field("module", &self.module)
            .field("repositories", &repos)
            .field("mirror_conf_files", &self.mirror_conf_files)
            .field("mirrors", &self.mirrors)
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
        Self {
            cache,
            module: None,
            repositories: repositories::hard_coded_default_repositories(),
            mirror_conf_files: Vec::new(),
            mirrors: Vec::new(),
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
    pub fn with_new_cache<C2: MetadataCache>(self, cache: C2) -> Versions<C2> {
        Versions {
            cache,
            module: self.module,
            repositories: self.repositories,
            mirror_conf_files: self.mirror_conf_files,
            mirrors: self.mirrors,
        }
    }

    #[must_use]
    pub fn with_module(mut self, module: Module) -> Self {
        self.module = Some(module);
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

    /// Queries all [`Self::final_repositories`] concurrently and returns per-repository outcomes.
    pub async fn run_result(&self) -> Result<VersionsResult, Error> {
        let repos = self.final_repositories()?;
        let logger = self.cache.metadata_logger();
        let results = with_logger(logger, None, async {
            let Some(module) = self.module.as_ref() else {
                return Vec::new();
            };
            let futs = repos.iter().map(|repo| {
                let repo = Arc::clone(repo);
                let cache = &self.cache;
                async move {
                    let res = repo.fetch_versions(module, cache).await.map(|f| f.versions);
                    (repo, res)
                }
            });
            join_all(futs).await
        })
        .await;

        Ok(VersionsResult { results })
    }

    /// Queries all [`Self::final_repositories`] and merges available versions.
    ///
    /// Returns [`Error::MissingModule`] if no module was configured via
    /// [`Self::with_module`], or [`Error::VersionsLookup`] if repositories were
    /// queried and every repository failed.
    pub async fn run(&self) -> Result<CoreVersions, Error> {
        let Some(module) = self.module.as_ref() else {
            return Err(Error::MissingModule);
        };
        let res = self.run_result().await?;
        if !res.results.is_empty() && res.results.iter().all(|(_, r)| r.is_err()) {
            let per_repository_errors = res
                .results
                .into_iter()
                .filter_map(|(repo, r)| r.err().map(|err| format!("{}: {err}", repo.repr())))
                .collect();
            return Err(Error::VersionsLookup {
                module: Box::new(module.clone()),
                per_repository_errors,
            });
        }
        Ok(res.versions())
    }

    /// Alias for [`Self::run_result`].
    pub async fn result(&self) -> Result<VersionsResult, Error> {
        self.run_result().await
    }

    /// Alias for [`Self::run`].
    pub async fn versions(&self) -> Result<CoreVersions, Error> {
        self.run().await
    }

    /// Blocking wrapper around [`Self::run_result`].
    #[cfg(feature = "blocking")]
    pub fn run_result_blocking(&self) -> Result<VersionsResult, Error> {
        block_on(self.run_result())
    }

    /// Blocking wrapper around [`Self::run`].
    #[cfg(feature = "blocking")]
    pub fn run_blocking(&self) -> Result<CoreVersions, Error> {
        block_on(self.run())
    }
}

/// Per-repository results returned by [`Versions::result`].
#[derive(Clone, Debug)]
pub struct VersionsResult {
    pub results: Vec<(Arc<dyn Repository>, Result<CoreVersions, RepositoryError>)>,
}

impl VersionsResult {
    /// Merges all successful repository version listings into a single [`CoreVersions`].
    #[must_use]
    pub fn versions(&self) -> CoreVersions {
        let successful: Vec<&CoreVersions> = self
            .results
            .iter()
            .filter_map(|(_, r)| r.as_ref().ok())
            .collect();
        merge_versions(&successful)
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
