//! High-level async Maven dependency resolution and artifact fetching library
//! ported from Coursier (`Versions`, `Resolve`, `Fetch`, `Artifacts`).

pub mod artifacts;
mod blocking;
pub mod cache_ext;
pub mod defaults;
pub mod env;
pub mod error;
pub mod fetch;
pub mod mirror;
pub mod params;
pub mod parse;
pub mod print;
pub mod repositories;
pub mod resolve;
pub mod rule;
pub mod tree;
pub mod versions_query;

pub use rustier_cache as cache;
pub use rustier_core as core;
pub use rustier_versions as versions;

pub use artifacts::{Artifacts, ArtifactsResult, MainArtifacts, fetch_artifacts};
pub use cache_ext::Cache;
pub use defaults::{
    DEFAULT_SCALA_VERSION, default_mirror_conf_files, default_mirrors, default_repositories,
    default_repositories_from_str, default_scala_version_constraint, os_info_for,
    system_jdk_version, system_os_info,
};
pub use env::CoursierEnv;
pub use error::{CoursierError, FetchError, MirrorError, ParseError, ResolutionError};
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
pub use print::{Colors, Print, RenderModuleVersionFn, TreeOptions, compatible_versions};
pub use repositories::{LocalRepositories, Repositories};
pub use resolve::{BatchFetcher, Resolve};
pub use rule::{
    AlwaysFail, DontBumpRootDependencies, Rule, RuleOutcome, RuleResolution, SameVersion, Strict,
    UnsatisfiableRule, UnsatisfiedRule,
};
pub use tree::{Tree, TreeRenderOptions};
pub use versions_query::{Versions, VersionsResult};

pub use rustier_cache::{
    CacheLogger, CachePolicy, CertificateInput, FileCache, NopLogger, ProxyConfig, ProxyResolverFn,
    TlsConfig,
};
pub use rustier_core::{
    Artifact, BomDependency, Classifier, Configuration, Conflict, Conflicted, Dependency,
    DependencyTreeNode, Extension, MavenRepository, Module, ModuleName, Organization, Project,
    Publication, Repository, Resolution, ReverseModuleTree, Type,
};
pub use rustier_versions::{
    ConstraintReconciliation, ModuleMatcher, ModuleMatchers, Version, VersionConstraint,
};
