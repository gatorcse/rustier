use std::sync::Arc;

use rustier_cache::FileCache;
use rustier_core::{ActivationOs, Repository};
use rustier_versions::Version;

use crate::cache_ext::{Cache, MetadataCache};
use crate::defaults::{
    default_mirror_conf_files, load_default_repositories_with_warnings, system_jdk_version,
    system_os_info,
};
use crate::fetch::Fetch;
use crate::mirror::MirrorConfFile;
use crate::params::ResolutionParams;
use crate::resolve::Resolve;
use crate::versions_query::Versions;

/// Explicit snapshot of ambient Coursier process configuration.
///
/// Captures `COURSIER_REPOSITORIES`, `COURSIER_MIRRORS`, `COURSIER_EXTRA_MIRRORS`,
/// `COURSIER_CONFIG_DIR`, host [`system_os_info()`], [`system_jdk_version()`], and
/// [`FileCache::from_env()`] without printing warnings to `stderr`.
#[derive(Clone, Debug)]
pub struct CoursierEnv {
    repositories: Vec<Arc<dyn Repository>>,
    mirror_conf_files: Vec<MirrorConfFile>,
    os_info: ActivationOs,
    jdk_version: Option<Version>,
    file_cache: FileCache,
    warnings: Vec<String>,
}

impl CoursierEnv {
    /// Reads Coursier environment configuration from the current process, capturing any
    /// non-fatal parse warnings in [`Self::warnings`] instead of printing to `stderr`.
    #[must_use]
    pub fn from_process() -> Self {
        let (repositories, warnings) = load_default_repositories_with_warnings();
        Self {
            repositories,
            mirror_conf_files: default_mirror_conf_files(),
            os_info: system_os_info(),
            jdk_version: system_jdk_version(),
            file_cache: FileCache::from_env(),
            warnings,
        }
    }

    /// Alias for [`Self::from_process`], matching `::from_env()` constructors across builders.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_process()
    }

    /// Configured repositories (from `COURSIER_REPOSITORIES`, or Maven Central by default).
    #[must_use]
    pub fn repositories(&self) -> &[Arc<dyn Repository>] {
        &self.repositories
    }

    /// Mirror configuration files discovered from `COURSIER_MIRRORS`, `COURSIER_CONFIG_DIR`,
    /// platform config directories, and `COURSIER_EXTRA_MIRRORS`.
    #[must_use]
    pub fn mirror_conf_files(&self) -> &[MirrorConfFile] {
        &self.mirror_conf_files
    }

    /// Captured host OS activation metadata.
    #[must_use]
    pub fn os_info(&self) -> &ActivationOs {
        &self.os_info
    }

    /// Captured JDK version from `COURSIER_JDK_VERSION` or `JAVA_VERSION`, if present.
    #[must_use]
    pub fn jdk_version(&self) -> Option<&Version> {
        self.jdk_version.as_ref()
    }

    /// Non-fatal warnings encountered while parsing ambient environment variables.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Returns a clone of the [`FileCache`] initialized from process environment settings.
    #[must_use]
    pub fn file_cache(&self) -> FileCache {
        self.file_cache.clone()
    }

    fn apply_params(&self, params: ResolutionParams) -> ResolutionParams {
        let os_info = params
            .os_info()
            .cloned()
            .unwrap_or_else(|| self.os_info.clone());
        let jdk_version = params
            .jdk_version()
            .cloned()
            .or_else(|| self.jdk_version.clone());
        params
            .with_os_info(os_info)
            .with_optional_jdk_version(jdk_version)
            .with_use_system_os_info(false)
            .with_use_system_jdk_version(false)
    }

    /// Applies this environment snapshot to an existing [`Resolve`] builder.
    #[must_use]
    pub fn apply_to_resolve<C: MetadataCache + 'static>(&self, resolve: Resolve<C>) -> Resolve<C> {
        resolve
            .with_repositories(self.repositories.clone())
            .with_mirror_conf_files(self.mirror_conf_files.clone())
            .map_resolution_params(|p| self.apply_params(p))
    }

    /// Applies this environment snapshot to an existing [`Versions`] builder.
    #[must_use]
    pub fn apply_to_versions<C: MetadataCache>(&self, versions: Versions<C>) -> Versions<C> {
        versions
            .with_repositories(self.repositories.clone())
            .with_mirror_conf_files(self.mirror_conf_files.clone())
    }

    /// Applies this environment snapshot to an existing [`Fetch`] builder.
    #[must_use]
    pub fn apply_to_fetch<RC: MetadataCache + Clone + 'static, AC: Cache>(
        &self,
        fetch: Fetch<RC, AC>,
    ) -> Fetch<RC, AC> {
        fetch
            .with_repositories(self.repositories.clone())
            .with_mirror_conf_files(self.mirror_conf_files.clone())
            .map_resolution_params(|p| self.apply_params(p))
    }

    /// Reuses this environment snapshot across independent operations.
    #[must_use]
    pub fn resolver(&self) -> crate::Resolver {
        crate::Resolver::with_cache(self.file_cache())
            .with_repositories(self.repositories.clone())
            .with_mirror_conf_files(self.mirror_conf_files.clone())
            .with_resolution_params(self.apply_params(ResolutionParams::new()))
    }

    /// Constructs a [`Resolve`] builder configured from this environment snapshot.
    #[must_use]
    pub fn resolve(&self) -> Resolve<FileCache> {
        self.apply_to_resolve(Resolve::with_cache(self.file_cache()))
    }

    /// Constructs a [`Fetch`] builder configured from this environment snapshot.
    #[must_use]
    pub fn fetch(&self) -> Fetch<FileCache, FileCache> {
        self.apply_to_fetch(Fetch::with_cache(self.file_cache()))
    }

    /// Constructs a [`Versions`] builder configured from this environment snapshot.
    #[must_use]
    pub fn versions(&self) -> Versions<FileCache> {
        self.apply_to_versions(Versions::with_cache(self.file_cache()))
    }
}
