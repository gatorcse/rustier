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
pub use error::{CoreError, DependencyError, ParseError, PomError, RepositoryError};
pub use exclusions::{ExclusionData, MinimizedExclusions};
pub use graph::{
    Conflict, Conflicted, DependencyTreeNode, ReverseModuleTree, ReverseModuleTreeNode,
};
pub use maven::{MAVEN_CENTRAL_URL, MavenRepository};
pub use orders::{
    actual_configuration, all_configurations, parent_configurations, with_fallback_config,
};
pub use property::{LayeredProperties, PropertyExpr, PropertyValueLookup, apply_substitution};
#[cfg(any(test, feature = "test-util"))]
pub use repository::TestRepository;
pub use repository::{
    ArtifactFetch, ArtifactSource, ArtifactSourceRef, BoxFuture, Repository, SyncArtifactFetch,
};
pub use resolution::{ModuleVersionConstraint, Resolution, default_filter, default_types};
pub use resolution_process::{DEFAULT_MAX_ITERATIONS, FetchResult, ResolutionProcess};
pub use versions::{DateTime, Versions};
