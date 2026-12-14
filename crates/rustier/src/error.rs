use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustier_core::{Dependency, Module, Resolution};
use rustier_versions::VersionConstraint;
use thiserror::Error;

use crate::print::{self, Colors, RenderModuleVersionFn};
use crate::rule::{UnsatisfiableRule, UnsatisfiedRule};

/// Errors produced by [`Resolve`](crate::Resolve).
#[non_exhaustive]
#[derive(Clone, Error)]
pub enum ResolutionError {
    #[error("Maximum number of iterations reached")]
    MaximumIterationReached { resolution: Box<Resolution> },

    #[error("{}", format_cant_download(.module, .version_constraint, .per_repository_errors))]
    CantDownloadModule {
        resolution: Box<Resolution>,
        module: Box<Module>,
        version_constraint: Box<VersionConstraint>,
        per_repository_errors: Vec<String>,
    },

    #[error("{}", print::conflicting_dependencies_error_message(.resolution, .render_module_version.as_ref(), &Colors::get(false)))]
    ConflictingDependencies {
        resolution: Box<Resolution>,
        conflicts: HashSet<Dependency>,
        render_module_version: Option<RenderModuleVersionFn>,
    },

    #[error("{0}")]
    UnsatisfiableRule(#[from] Box<UnsatisfiableRule>),

    #[error("{conflict}")]
    UnsatisfiedRule {
        resolution: Box<Resolution>,
        #[source]
        conflict: Box<UnsatisfiedRule>,
    },

    #[error("Mirror configuration error: {source}")]
    MirrorError {
        resolution: Box<Resolution>,
        #[source]
        source: MirrorError,
    },

    #[error("{}", format_several(.errors))]
    Several { errors: Vec<ResolutionError> },
}

impl fmt::Debug for ResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaximumIterationReached { resolution } => f
                .debug_struct("MaximumIterationReached")
                .field("resolution", resolution)
                .finish(),
            Self::CantDownloadModule {
                resolution,
                module,
                version_constraint,
                per_repository_errors,
            } => f
                .debug_struct("CantDownloadModule")
                .field("resolution", resolution)
                .field("module", module)
                .field("version_constraint", version_constraint)
                .field("per_repository_errors", per_repository_errors)
                .finish(),
            Self::ConflictingDependencies {
                resolution,
                conflicts,
                render_module_version,
            } => f
                .debug_struct("ConflictingDependencies")
                .field("resolution", resolution)
                .field("conflicts", conflicts)
                .field(
                    "has_render_module_version",
                    &render_module_version.is_some(),
                )
                .finish(),
            Self::UnsatisfiableRule(u) => f.debug_tuple("UnsatisfiableRule").field(u).finish(),
            Self::UnsatisfiedRule {
                resolution,
                conflict,
            } => f
                .debug_struct("UnsatisfiedRule")
                .field("resolution", resolution)
                .field("conflict", conflict)
                .finish(),
            Self::MirrorError { resolution, source } => f
                .debug_struct("MirrorError")
                .field("resolution", resolution)
                .field("source", source)
                .finish(),
            Self::Several { errors } => f.debug_struct("Several").field("errors", errors).finish(),
        }
    }
}

impl ResolutionError {
    /// Returns the underlying [`Resolution`] snapshot captured when the error occurred.
    #[must_use]
    pub fn resolution(&self) -> &Resolution {
        match self {
            Self::MaximumIterationReached { resolution }
            | Self::CantDownloadModule { resolution, .. }
            | Self::ConflictingDependencies { resolution, .. } => resolution,
            Self::UnsatisfiableRule(u) => u.resolution(),
            Self::UnsatisfiedRule { resolution, .. } | Self::MirrorError { resolution, .. } => {
                resolution
            }
            Self::Several { errors } => errors
                .first()
                .expect("ResolutionError::Several is non-empty")
                .resolution(),
        }
    }

    /// Flattens nested `Several` variants into a flat slice/vec of leaf errors.
    #[must_use]
    pub fn flatten(&self) -> Vec<Self> {
        let mut out = Vec::new();
        match self {
            Self::Several { errors } => {
                for err in errors {
                    out.extend(err.flatten());
                }
            }
            other => out.push(other.clone()),
        }
        out
    }

    /// Collapses one or more errors into a single [`ResolutionError`].
    #[must_use]
    pub(crate) fn from_errors(errors: Vec<Self>) -> Self {
        let mut flat = Vec::new();
        for err in errors {
            flat.extend(err.flatten());
        }
        assert!(
            !flat.is_empty(),
            "ResolutionError::from_errors requires non-empty input"
        );
        if flat.len() == 1 {
            flat.into_iter().next().expect("len 1")
        } else {
            Self::Several { errors: flat }
        }
    }
}

fn format_cant_download(
    module: &Module,
    version_constraint: &VersionConstraint,
    per_repository_errors: &[String],
) -> String {
    let ver = if version_constraint.as_str().is_empty() {
        "\"\""
    } else {
        version_constraint.as_str()
    };
    let mut out = format!("Error downloading {}:{ver}", module.repr());
    if !per_repository_errors.is_empty() {
        out.push('\n');
        let indented: Vec<String> = per_repository_errors
            .iter()
            .map(|e| format!("  {}", e.replace('\n', "\n  ")))
            .collect();
        out.push_str(&indented.join("\n"));
    }
    out
}

fn format_several(errors: &[ResolutionError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Errors produced while downloading artifacts in [`Artifacts`](crate::Artifacts) / [`Fetch`](crate::Fetch).
#[non_exhaustive]
#[derive(Clone, Debug, Error)]
pub enum FetchError {
    #[error("no eligible repository for {} publication {publication:?}", module.repr())]
    NoEligibleSource {
        module: Box<Module>,
        publication: Box<rustier_core::Publication>,
        partial: Box<crate::ArtifactsResult>,
    },

    #[error("{}", format_downloading_artifacts(.partial))]
    DownloadingArtifacts {
        partial: Box<crate::ArtifactsResult>,
    },
}

impl FetchError {
    /// All outcomes, including successful files and omitted requests.
    #[must_use]
    pub fn partial(&self) -> &crate::ArtifactsResult {
        match self {
            Self::NoEligibleSource { partial, .. } | Self::DownloadingArtifacts { partial } => {
                partial
            }
        }
    }
}

fn format_downloading_artifacts(partial: &crate::ArtifactsResult) -> String {
    use std::fmt::Write;
    let mut message = String::from("Error fetching artifacts");
    for record in partial.records().iter().filter(|r| r.is_failure()) {
        if let Some(selection) = &record.selection {
            let _ = write!(
                message,
                "\n{}:{} ({:?})",
                selection.dependency.module.repr(),
                selection.version,
                selection.publication
            );
        } else if let Some(artifact) = &record.artifact {
            let location = url::Url::parse(&artifact.url)
                .map(|url| url.path().to_owned())
                .unwrap_or_else(|_| format!("{:?}", record.request));
            let _ = write!(message, "\n{location}");
        }
        if let Some(err) = record.outcome.error() {
            let _ = write!(message, ": {err}");
        } else {
            let _ = write!(message, ": {:?}", record.outcome);
        }
    }
    message
}

fn format_optional_path(path: Option<&Path>) -> String {
    match path {
        Some(p) => format!(" in {}", p.display()),
        None => String::new(),
    }
}

fn format_parse_errors(errors: &[ParseError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Errors produced while loading or parsing repository mirror configurations.
#[non_exhaustive]
#[derive(Clone, Debug, Error)]
pub enum MirrorError {
    #[error("failed to read mirror file {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: Arc<std::io::Error>,
    },

    #[error("invalid mirror specification '{input}': {reason}")]
    InvalidMirrorSpec { input: String, reason: String },

    #[error("invalid mirror properties{}: {reason}", format_optional_path(.path.as_deref()))]
    InvalidProperties {
        path: Option<PathBuf>,
        reason: String,
    },

    #[error("invalid Maven settings XML: {reason}")]
    InvalidMavenSettings { reason: String },
}

impl PartialEq for MirrorError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Io {
                    path: lp,
                    source: ls,
                },
                Self::Io {
                    path: rp,
                    source: rs,
                },
            ) => lp == rp && ls.kind() == rs.kind() && ls.to_string() == rs.to_string(),
            (
                Self::InvalidMirrorSpec {
                    input: li,
                    reason: lr,
                },
                Self::InvalidMirrorSpec {
                    input: ri,
                    reason: rr,
                },
            ) => li == ri && lr == rr,
            (
                Self::InvalidProperties {
                    path: lp,
                    reason: lr,
                },
                Self::InvalidProperties {
                    path: rp,
                    reason: rr,
                },
            ) => lp == rp && lr == rr,
            (
                Self::InvalidMavenSettings { reason: lr },
                Self::InvalidMavenSettings { reason: rr },
            ) => lr == rr,
            _ => false,
        }
    }
}

impl Eq for MirrorError {}

/// Errors produced while parsing coordinates, repository specs, reconciliation rules, or resolution rules.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error(transparent)]
    Coordinate(#[from] rustier_core::ParseError),

    #[error("Ivy repositories are not supported: {input}")]
    UnsupportedRepository { input: String },

    #[error("invalid repository '{input}': {reason}")]
    InvalidRepository { input: String, reason: String },

    #[error("invalid module reconciliation '{input}': {reason}")]
    InvalidReconciliation { input: String, reason: String },

    #[error("invalid rule at '{input}': {reason}")]
    InvalidRule { input: String, reason: String },

    #[error("{}", format_parse_errors(.errors))]
    Multiple { errors: Vec<ParseError> },
}

impl ParseError {
    /// Collapses one or more parse errors into a single [`ParseError`].
    #[must_use]
    pub(crate) fn from_errors(errors: Vec<Self>) -> Self {
        assert!(
            !errors.is_empty(),
            "ParseError::from_errors requires non-empty input"
        );
        if errors.len() == 1 {
            errors.into_iter().next().expect("len 1")
        } else {
            Self::Multiple { errors }
        }
    }

    /// Flattens nested `Multiple` errors into leaf [`ParseError`] values.
    #[must_use]
    pub fn flatten(&self) -> Vec<Self> {
        let mut out = Vec::new();
        match self {
            Self::Multiple { errors } => {
                for err in errors {
                    out.extend(err.flatten());
                }
            }
            other => out.push(other.clone()),
        }
        out
    }
}

fn format_versions_lookup(module: &Module, per_repository_errors: &[String]) -> String {
    let mut out = format!("Error fetching versions for {}", module.repr());
    if !per_repository_errors.is_empty() {
        out.push('\n');
        let indented: Vec<String> = per_repository_errors
            .iter()
            .map(|e| format!("  {}", e.replace('\n', "\n  ")))
            .collect();
        out.push_str(&indented.join("\n"));
    }
    out
}

/// Top-level error returned by high-level [`Fetch`](crate::Fetch) and [`Versions`](crate::Versions) operations.
#[non_exhaustive]
#[derive(Clone, Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Resolution(#[from] Box<ResolutionError>),
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Mirror(#[from] MirrorError),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error("no module specified for versions query")]
    MissingModule,
    #[error("{}", format_versions_lookup(.module, .per_repository_errors))]
    VersionsLookup {
        module: Box<Module>,
        per_repository_errors: Vec<String>,
    },
    #[error("{0}")]
    Other(String),
}

impl From<rustier_core::ParseError> for Error {
    fn from(value: rustier_core::ParseError) -> Self {
        Self::Parse(ParseError::Coordinate(value))
    }
}

impl From<ResolutionError> for Error {
    fn from(value: ResolutionError) -> Self {
        Self::Resolution(Box::new(value))
    }
}

impl From<UnsatisfiableRule> for Error {
    fn from(value: UnsatisfiableRule) -> Self {
        Self::Resolution(Box::new(ResolutionError::UnsatisfiableRule(Box::new(
            value,
        ))))
    }
}

pub(crate) fn _assert_error_is_send_sync() {
    fn assert_ss<T: Send + Sync + fmt::Display>() {}
    assert_ss::<ResolutionError>();
    assert_ss::<FetchError>();
    assert_ss::<MirrorError>();
    assert_ss::<ParseError>();
    assert_ss::<Error>();
}
