#![deny(unnameable_types, unreachable_pub)]

//! Pure, sans-IO port of `coursier-core` (Maven-only).
//!
//! Contains the core dependency model, lenient XML / POM / `maven-metadata.xml`
//! parsers, property interpolation, profile activations, Scala cross-version
//! coordinate parsing, and the deterministic dependency resolution state machine.
//!
//! For high-level async resolution and artifact fetching with disk caching, see the
//! `rustier` crate.
//!
//! # Examples
//!
//! Parse a Maven `pom.xml` document into a [`Project`]:
//!
//! ```
//! use rustier_core::maven::parse_pom;
//! use rustier_core::{ModuleName, Organization};
//!
//! let pom_xml = r#"
//! <project>
//!   <groupId>com.example</groupId>
//!   <artifactId>demo</artifactId>
//!   <version>1.0.0</version>
//! </project>
//! "#;
//!
//! let project = parse_pom(pom_xml).unwrap();
//! assert_eq!(project.module.organization, Organization::new("com.example"));
//! assert_eq!(project.module.name, ModuleName::new("demo"));
//! assert_eq!(project.version.as_str(), "1.0.0");
//! ```
//!
//! Parse `maven-metadata.xml` version listings:
//!
//! ```
//! use rustier_core::maven::parse_versions;
//!
//! let metadata_xml = r#"
//! <metadata>
//!   <groupId>com.example</groupId>
//!   <artifactId>demo</artifactId>
//!   <versioning>
//!     <latest>1.2.0</latest>
//!     <release>1.2.0</release>
//!     <versions>
//!       <version>1.0.0</version>
//!       <version>1.2.0</version>
//!     </versions>
//!   </versioning>
//! </metadata>
//! "#;
//!
//! let versions = parse_versions(metadata_xml).unwrap();
//! assert_eq!(versions.latest.as_str(), "1.2.0");
//! assert_eq!(versions.available.len(), 2);
//! ```

mod activation;
mod artifact_error;
mod definitions;
mod dependency;
mod dependency_set;
mod error;
mod exclusions;
mod graph;
pub mod maven;
mod orders;
pub mod parse;
mod property;
mod repository;
mod resolution;
mod resolution_process;
mod validation;
mod versions;

pub use rustier_versions as versions_lib;

pub use activation::{Activation, ActivationOs, JdkActivation};
pub use artifact_error::ArtifactError;
pub use definitions::{
    Artifact, Attributes, Authentication, Classifier, Configuration, Developer, Extension, Info,
    License, Module, ModuleName, Organization, Profile, Project, Publication, Scm, SnapshotVersion,
    SnapshotVersioning, Type,
};
pub use dependency::{
    BomDependency, Dependency, DependencyManagementKey, DependencyManagementValues, Overrides,
};
pub use dependency_set::DependencySet;
pub use error::{
    CoreError, DependencyError, MetadataOperation, ParseError, PomError, RepositoryError,
    RepositoryFailure, SourceId, SourceMatch, diagnostic_location,
};
pub use exclusions::{ExclusionData, MinimizedExclusions, PartitionedExclusions};
pub use graph::{
    Conflict, Conflicted, DependencyTreeNode, ReverseModuleTree, ReverseModuleTreeNode,
};
pub use maven::{MAVEN_CENTRAL_URL, MavenRepository};
pub use orders::{
    actual_configuration, all_configurations, parent_configurations, with_fallback_config,
};
pub use property::{
    LayeredProperties, MAX_DEPTH, MAX_EXPANDED_LENGTH, PropertyExpr, PropertyValueLookup,
    SimplePart, apply_substitution,
};
#[cfg(any(test, feature = "test-util"))]
pub use repository::TestRepository;
pub use repository::{
    ArtifactFetch, ArtifactSource, ArtifactSourceKey, ArtifactSourceRef, BoxFuture, Repository,
    SyncArtifactFetch,
};
pub use resolution::{
    DependencyEdge, DependencyFilterFn, DependencyMapFn, DependencyNode, ManagedVersion,
    ManagementSource, ModuleVersionConstraint, NodeId, ReconciliationFn, Requester, Resolution,
    ResolutionGraph, ResolutionInputs, Satisfaction, SelectedModule, SelectionSource,
    default_filter, default_types, override_full_suffix, override_scala_module, project_properties,
    resolve_properties_map,
};
pub use resolution_process::{DEFAULT_MAX_ITERATIONS, FetchResult, ResolutionProcess};
pub use versions::{DateTime, FetchedVersions, Versions};
