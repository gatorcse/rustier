//! Pure, sans-IO port of `coursier-core` (Maven-only).
//!
//! Contains the core dependency model, lenient XML / POM / `maven-metadata.xml`
//! parsers, property interpolation, profile activations, Scala cross-version
//! coordinate parsing, and the deterministic dependency resolution state machine.

pub mod activation;
pub mod definitions;
pub mod dependency;
pub mod dependency_set;
pub mod error;
pub mod exclusions;
pub mod graph;
pub mod maven;
pub mod orders;
pub mod parse;
pub mod property;
pub mod repository;
pub mod resolution;
pub mod resolution_process;
pub mod validation;
pub mod versions;

pub use rustier_versions as versions_lib;

pub use activation::{Activation, ActivationOs, JdkActivation};
pub use definitions::{
    Artifact, Attributes, Authentication, Classifier, Configuration, Developer, Extension, Info,
    License, Module, ModuleName, Organization, Profile, Project, Publication, Scm, SnapshotVersion,
    SnapshotVersioning, Type,
};
pub use dependency::{
    BomDependency, Dependency, DependencyManagementKey, DependencyManagementValues, Overrides,
};
pub use dependency_set::DependencySet;
pub use error::{CoreError, DependencyError, ParseError, PomError};
pub use exclusions::{ExclusionData, MinimizedExclusions};
pub use graph::{
    Conflict, Conflicted, DependencyTreeNode, ReverseModuleTree, ReverseModuleTreeNode,
};
pub use maven::{MAVEN_CENTRAL_URL, MavenRepository};
pub use orders::{
    actual_configuration, all_configurations, parent_configurations, with_fallback_config,
};
pub use property::{LayeredProperties, PropertyExpr, PropertyValueLookup, apply_substitution};
pub use repository::{
    ArtifactFetch, ArtifactSource, ArtifactSourceRef, BoxFuture, Repository, SyncArtifactFetch,
    TestRepository, block_on_ready,
};
pub use resolution::{ModuleVersionConstraint, Resolution, default_filter, default_types};
pub use resolution_process::{DEFAULT_MAX_ITERATIONS, FetchResult, ResolutionProcess};
pub use versions::{DateTime, Versions};
