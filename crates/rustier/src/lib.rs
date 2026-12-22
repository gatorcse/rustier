#![deny(unnameable_types, unreachable_pub)]

//! High-level async Maven dependency resolution and artifact fetching library
//! ported from Coursier (`Versions`, `Resolve`, `Fetch`, `Artifacts`).
//!
//! Start with [`Resolver`] to share caches and repository settings across independent requests.
//!
//! Use [`Resolver::pom_last_modified`] for one exact version or
//! [`Resolver::selected_pom_last_modified`] for a selected project's repository timestamp.
//!
//! # Choosing imports
//!
//! Import the operation builders, results and domain types from `rustier`. For example,
//! [`FetchResult`] carries a [`Resolution`] and an [`ArtifactsResult`]. Download
//! outcomes are available through [`ArtifactRecord`] and [`FileOutcome`].
//! For callbacks, store [`ExtraArtifactsFn`], [`TransformArtifactsFn`],
//! [`TreeChildrenFn`] or [`RenderModuleVersionFn`] alongside the builder.
//!
//! For advanced integrations use the public modules below.
//!
//! - [`replay`] for optional restoration of caller-projected Maven artifact lists.
//! - [`routing`] for logical source identities and selection policy.
//! - [`core`] for the Maven model, dependency filters and [`core::ResolutionProcess`].
//!   A [`BatchFetcher`] returns [`core::FetchResult`], the solver's metadata batch.
//!   [`FetchResult`] at the crate root is the high-level download result.
//! - [`cache`] for transfer errors, credentials, throttling and transport options.
//! - [`versions`] for version parsing, intervals and reconciliation.
//!
//! # Deterministic vs. Process Environment Builders
//!
//! - Use [`Resolve::new`], [`Fetch::new`], [`Versions::new`], [`Artifacts::new`],
//!   [`FileCache::new`], or `::with_cache` / [`FileCache::with_location`] for reproducible,
//!   zero-env builds (Maven Central only, no ambient mirror files or host OS/JDK reads).
//! - Use [`CoursierEnv::from_env`] (or [`Resolve::from_env`], [`Fetch::from_env`],
//!   [`Versions::from_env`], [`Artifacts::from_env`], [`FileCache::from_env`]) when you
//!   want `COURSIER_CACHE`, `COURSIER_REPOSITORIES`, `COURSIER_MIRRORS`, proxy variables, and
//!   host OS/JDK profile activation.
//!
//! # Cargo Features
//!
//! - **`blocking`** *(enabled by default)*: Enables `*_blocking` synchronous wrappers
//!   (`Resolve::run_blocking`, `Fetch::run_blocking`, `Artifacts::run_blocking`,
//!   `Versions::run_blocking`) backed by Tokio's multi-threaded runtime. Disable with
//!   `default-features = false` when using async APIs directly.
//!
//! # Examples
//!
//! Parse Java and Scala coordinates and repository specs offline:
//!
//! ```
//! use rustier::{
//!     DEFAULT_SCALA_VERSION, Dependency, JavaOrScalaModule, Module, parse_dependency,
//!     parse_java_or_scala_module, parse_repository,
//! };
//!
//! let java_dep: Dependency = "com.google.guava:guava:33.3.1-jre".parse().unwrap();
//! assert_eq!(java_dep.module.name.as_str(), "guava");
//!
//! let java_mod: Module = "org.slf4j:slf4j-api".parse().unwrap();
//! assert_eq!(java_mod.organization.as_str(), "org.slf4j");
//!
//! let scala_dep = parse_dependency("org.typelevel::cats-core:2.12.0", DEFAULT_SCALA_VERSION).unwrap();
//! assert_eq!(scala_dep.module.name.as_str(), "cats-core_2.13");
//!
//! let parsed = parse_java_or_scala_module("com.example::lib").unwrap();
//! assert!(matches!(parsed, JavaOrScalaModule::Scala { .. }));
//!
//! let central = parse_repository("central").unwrap();
//! assert_eq!(central.root_url(), "https://repo1.maven.org/maven2");
//! ```
//!
//! Resolve, fetch artifacts, and query versions asynchronously:
//!
//! ```no_run
//! use rustier::{CoursierEnv, Dependency, Fetch, FileCache, Module, Versions, parse_repository};
//!
//! # async fn run() -> Result<(), rustier::Error> {
//! let dep: Dependency = "com.google.guava:guava:33.3.1-jre".parse()?;
//! let cache = FileCache::with_location("/tmp/rustier-cache");
//!
//! let files = Fetch::with_cache(cache)
//!     .add_repository(parse_repository("google")?)
//!     .add_dependency(dep)
//!     .run()
//!     .await?.into_files();
//!
//! let module: Module = "org.slf4j:slf4j-api".parse()?;
//! let result = Versions::from_env().with_module(module).run().await?;
//! let env = CoursierEnv::from_env();
//!
//! println!("Downloaded {} artifacts", files.len());
//! if let Some(versions) = result.versions() {
//!     println!("Available slf4j versions: {:?}", versions.available);
//! } else {
//!     eprintln!("Every version lookup failed");
//! }
//! println!("Captured {} env warnings", env.warnings().len());
//! # Ok(())
//! # }
//! ```

mod artifacts;
#[cfg(feature = "blocking")]
mod blocking;
mod cache_ext;
mod defaults;
mod env;
pub mod error;
mod fetch;
#[cfg(feature = "lock")]
pub mod lock;
pub mod mirror;
mod params;
pub mod parse;
mod pom_time;
pub mod print;
mod publications;
pub mod replay;
pub mod repositories;
mod resolve;
mod resolver;
pub mod routing;
pub mod rule;
mod tree;
mod versions_query;

pub use rustier_cache as cache;
pub use rustier_core as core;
pub use rustier_versions as versions;

pub use artifacts::{
    Artifacts, ExtraArtifactsFn, MainArtifacts, TransformArtifactsFn, fetch_artifacts,
};
pub use cache_ext::{Cache, MetadataCache};
pub use defaults::{
    DEFAULT_SCALA_VERSION, default_mirror_conf_files, default_mirrors, default_repositories,
    default_repositories_from_str, default_scala_version_constraint, os_info_for,
    system_jdk_version, system_os_info,
};
pub use env::CoursierEnv;
pub use error::{Error, FetchError, MirrorError, ParseError, ResolutionError};
pub use fetch::{Fetch, FetchResult};
pub use mirror::{
    MavenMirror, MavenSettings, MavenSettingsMirror, MavenSettingsMirrorEntry, MavenSettingsServer,
    Mirror, MirrorConfFile, TreeMirror,
};
pub use params::{ResolutionParams, ScalaVersionPolicy};
pub use parse::{
    JavaOrScalaDependency, JavaOrScalaModule, parse_dependency, parse_dependency_params,
    parse_dependency_with_config, parse_java_or_scala_dependency_params,
    parse_java_or_scala_module, parse_module, parse_module_version, parse_reconciliation,
    parse_repositories, parse_repository, parse_rule, parse_rules, scala_binary_version,
};
pub use pom_time::{PomLastModified, PomLastModifiedError};
pub use print::{Colors, RenderModuleVersionFn, TreeOptions, compatible_versions};
pub use publications::{
    ArtifactRecord, ArtifactsResult, ExtraArtifact, FileOutcome, Omission, PublicationInfo,
    RequestId, SelectedPublication, Sibling, TransferAttempt,
};
pub use resolve::{BatchFetcher, Resolve, ResolveResult};
pub use resolver::Resolver;
pub use rule::{
    AlwaysFail, DontBumpRootDependencies, Rule, RuleOutcome, RuleResolution, SameVersion, Strict,
    UnsatisfiableRule, UnsatisfiedRule,
};
pub use tree::{Tree, TreeChildrenFn, TreeRenderOptions};
pub use versions_query::{VersionLookup, Versions, VersionsResult};

pub use rustier_cache::{
    CacheLogger, CachePolicy, CertificateInput, ChecksumAlgorithm, FileCache, NopLogger,
    ProxyConfig, ProxyResolverFn, TlsConfig,
};
pub use rustier_core::{
    Artifact, BomDependency, Classifier, Configuration, Conflict, Conflicted, Dependency,
    DependencyTreeNode, Extension, FetchedVersions, MavenRepository, MetadataOperation, Module,
    ModuleName, Organization, Project, Publication, Repository, RepositoryError, RepositoryFailure,
    Resolution, ResolutionInputs, ReverseModuleTree, Type, Versions as ModuleVersions,
};
pub use rustier_versions::{
    ConstraintReconciliation, ModuleMatcher, ModuleMatchers, Version, VersionConstraint,
};

#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
mod readme_doctests {}
