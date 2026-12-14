use std::sync::Arc;

use rustier_versions::{Version, VersionConstraint};
use thiserror::Error;

use crate::ArtifactError;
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

/// Caller-supplied logical name, independent of URL, credentials and mirror settings.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SourceId(Arc<str>);

impl SourceId {
    #[must_use]
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self(name.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The source receiving credit and all its eligible aliases in policy order.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub struct SourceMatch {
    pub id: SourceId,
    pub aliases: Vec<SourceId>,
}

impl SourceMatch {
    #[must_use]
    pub fn new(id: SourceId) -> Self {
        Self {
            aliases: vec![id.clone()],
            id,
        }
    }
}

/// A project lookup includes its nested metadata requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MetadataOperation {
    Project,
    Versions,
    Graph,
}

/// A failed lookup, keyed by the enclosing module and requested constraint.
/// Sources are absent for solver errors and requests denied before any lookup.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{operation:?} lookup failed{}", .source.as_ref().map(|source| format!(" at {}", source.id.as_str())).unwrap_or_default())]
#[non_exhaustive]
pub struct RepositoryFailure {
    pub source: Option<SourceMatch>,
    pub operation: MetadataOperation,
    /// Zero-based policy pass. None if no policy ran or the provider controls its own passes.
    pub pass: Option<usize>,
    #[source]
    pub error: RepositoryError,
}

impl RepositoryFailure {
    /// A failure with no known source or cache pass.
    #[must_use]
    pub fn new(operation: MetadataOperation, error: RepositoryError) -> Self {
        Self {
            source: None,
            operation,
            pass: error.pass(),
            error,
        }
    }

    #[must_use]
    pub fn at(mut self, source: SourceMatch, pass: Option<usize>) -> Self {
        self.source = Some(source);
        self.pass = pass.or(self.pass);
        self
    }
}

impl From<RepositoryError> for RepositoryFailure {
    fn from(error: RepositoryError) -> Self {
        Self::new(MetadataOperation::Project, error)
    }
}

impl From<&str> for RepositoryFailure {
    fn from(message: &str) -> Self {
        RepositoryError::from(message).into()
    }
}

/// Remove userinfo, query and fragment from a diagnostic location. Do not use
/// this representation as an artifact URL or a cache key.
#[must_use]
pub fn diagnostic_location(url: &str) -> String {
    let location = url.split(['?', '#']).next().unwrap_or_default();
    if let Some((scheme, rest)) = location.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        if let Some((_, host)) = authority.rsplit_once('@') {
            return format!("{scheme}://{host}{}", &rest[authority.len()..]);
        }
    }
    location.to_owned()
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
    #[error("failed to parse {location}")]
    Parse {
        location: String,
        #[source]
        source: PomError,
    },
    #[error("metadata transfer failed")]
    Transfer {
        pass: Option<usize>,
        #[source]
        source: Box<ArtifactError>,
    },
    #[error(transparent)]
    Graph(#[from] DependencyError),
    #[error("routing policy selected no eligible repository for {0}")]
    NoEligibleSource(String),
    #[error("{}", .0.iter().map(|(version, cause)| format!("{}: {}", version.as_str(), cause.diagnostic())).collect::<Vec<_>>().join("\n"))]
    Candidates(Vec<(Version, RepositoryError)>),
    #[error("{0}")]
    Other(String),
}

impl RepositoryError {
    /// Include the parser or transfer cause when rendering a standalone diagnostic.
    /// Error-chain reporters can use `Display` and `Error::source` separately.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        match self {
            Self::Parse { source, .. } => format!("{self}: {source}"),
            Self::Transfer { source, .. } => source.to_string(),
            _ => self.to_string(),
        }
    }

    /// Policy pass reported by the transfer, if known.
    #[must_use]
    pub fn pass(&self) -> Option<usize> {
        match self {
            Self::Transfer { pass, .. } => *pass,
            _ => None,
        }
    }

    /// The original cache error, including status, retry information and checksums.
    #[must_use]
    pub fn transfer(&self) -> Option<&ArtifactError> {
        match self {
            Self::Transfer { source, .. } => Some(source),
            _ => None,
        }
    }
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
