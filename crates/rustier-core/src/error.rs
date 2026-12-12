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

impl DependencyError {
    #[must_use]
    pub fn message(&self) -> String {
        self.to_string()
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
