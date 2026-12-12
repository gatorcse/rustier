use rustier_versions::VersionConstraint;
use thiserror::Error;

use crate::definitions::Module;

/// Top-level error type for `rustier-core`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    #[error(transparent)]
    Pom(#[from] PomError),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    Dependency(#[from] DependencyError),
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}

/// Errors encountered while resolving dependencies or parent POM chains.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DependencyError {
    #[error("{}", format_parent_cycle(.0))]
    ParentCycle(Vec<(Module, VersionConstraint)>),
    #[error("Invalid coordinate: {0}")]
    InvalidCoordinate(String),
}

fn format_parent_cycle(chain: &[(Module, VersionConstraint)]) -> String {
    let mut out = String::from("Cycle in parent POMs: ");
    for (idx, (module, ver)) in chain.iter().enumerate() {
        if idx > 0 {
            out.push_str(" -> ");
        }
        out.push_str(&format!("{}:{}", module.repr(), ver.as_str()));
    }
    out
}

/// Errors returned by [`Repository`](crate::Repository) and [`ArtifactFetch`](crate::ArtifactFetch).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RepositoryError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error(transparent)]
    Pom(#[from] PomError),
    #[error("{0}")]
    Other(String),
}

impl From<String> for RepositoryError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

impl From<&str> for RepositoryError {
    fn from(s: &str) -> Self {
        Self::Other(s.to_owned())
    }
}

/// Errors encountered while parsing Maven XML, POMs, or repository metadata.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PomError {
    #[error("Invalid coordinate: {0}")]
    InvalidCoordinate(String),
    #[error("XML parse error: {0}")]
    Xml(String),
    #[error("Unresolved XML entity: {0}")]
    UnresolvedEntity(String),
    #[error("Missing required POM field: {0}")]
    MissingField(String),
    #[error("{0}")]
    Other(String),
}

impl From<String> for PomError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

/// Errors encountered while parsing module or dependency coordinates.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("{0}")]
    Message(String),
}

impl From<String> for ParseError {
    fn from(s: String) -> Self {
        Self::Message(s)
    }
}
