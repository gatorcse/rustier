use thiserror::Error;

pub use rustier_core::ArtifactError;

fn format_parse_errors(errors: &[CacheParseError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Errors produced when parsing cache policies, durations, or credentials.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum CacheParseError {
    #[error("unrecognized cache policy: {value}")]
    InvalidCachePolicy { value: String },

    #[error("invalid duration '{input}': {reason}")]
    InvalidDuration { input: String, reason: String },

    #[error("unrecognized checksum algorithm: {value}")]
    InvalidChecksumAlgorithm { value: String },

    #[error("malformed credentials: {reason}")]
    MalformedCredentials { reason: String },

    #[error("{}", format_parse_errors(.errors))]
    Multiple { errors: Vec<CacheParseError> },
}

impl CacheParseError {
    /// Collapses one or more parse errors into a single [`CacheParseError`].
    #[must_use]
    pub(crate) fn from_errors(errors: Vec<Self>) -> Self {
        assert!(
            !errors.is_empty(),
            "CacheParseError::from_errors requires non-empty input"
        );
        if errors.len() == 1 {
            errors.into_iter().next().expect("len 1")
        } else {
            Self::Multiple { errors }
        }
    }

    /// Flattens nested `Multiple` errors into leaf [`CacheParseError`] values.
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
