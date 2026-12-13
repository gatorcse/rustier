use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

fn format_checksum_errors(errors: &[(String, String)]) -> String {
    errors
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_retry_after(url: &str, code: u16, retry_after: Option<Duration>) -> String {
    match retry_after {
        Some(d) => format!("{url} (HTTP {code}, Retry-After: {d:?})"),
        None => format!("{url} (HTTP {code})"),
    }
}

fn format_opt_realm(file: &str, realm: Option<&str>) -> String {
    match realm {
        Some(r) => format!("{file} ({r})"),
        None => file.to_owned(),
    }
}

/// Errors produced while resolving, reading, validating, or downloading cached artifacts.
#[non_exhaustive]
#[derive(Clone, Debug, Error)]
pub enum ArtifactError {
    #[error("download error: {reason}")]
    DownloadError { reason: String, retryable: bool },

    #[error("I/O error: {source}")]
    Io {
        #[source]
        source: Arc<std::io::Error>,
        retryable: bool,
    },

    #[error("non-authoritative information: {url} (HTTP 203)")]
    NonAuthoritative { url: String },

    #[error("not found: {file}")]
    NotFound {
        file: String,
        permanent: Option<bool>,
    },

    #[error("forbidden: {file}")]
    Forbidden { file: String },

    #[error("unauthorized: {}", format_opt_realm(.file, .realm.as_deref()))]
    Unauthorized { file: String, realm: Option<String> },

    #[error("internal server error: {url} (HTTP {response_code})")]
    InternalServerError {
        url: String,
        response_code: u16,
        retry_after: Option<Duration>,
    },

    #[error("request timeout: {url} (HTTP 408)")]
    RequestTimeout {
        url: String,
        retry_after: Option<Duration>,
    },

    #[error("retryable HTTP error: {}", format_retry_after(.url, *.response_code, *.retry_after))]
    RetryableHttpError {
        url: String,
        response_code: u16,
        retry_after: Option<Duration>,
    },

    #[error("HTTP error: {url} (HTTP {response_code}: {reason})")]
    HttpError {
        url: String,
        response_code: u16,
        reason: String,
    },

    #[error("checksum not found: {file}")]
    ChecksumNotFound { sum_type: String, file: String },

    #[error("checksum errors: {}", format_checksum_errors(.errors))]
    ChecksumErrors { errors: Vec<(String, String)> },

    #[error("checksum format error: {file}")]
    ChecksumFormatError { sum_type: String, file: String },

    #[error("wrong checksum: {file} (expected {sum_type} {expected} in {sum_file}, got {got})")]
    WrongChecksum {
        sum_type: String,
        got: String,
        expected: String,
        file: String,
        sum_file: String,
    },

    #[error("wrong checksum: {file} (expected {sum_type} {expected}, got {got})")]
    UnexpectedChecksum {
        sum_type: String,
        got: String,
        expected: String,
        file: String,
    },

    #[error("wrong length: {file} (expected {expected} B, got {got} B)")]
    WrongLength {
        got: u64,
        expected: u64,
        file: String,
    },

    #[error("file in cache not found or too old: {file}")]
    FileTooOldOrNotFound { file: String },

    #[error("changing artifact found: {url}")]
    ForbiddenChangingArtifact { url: String },

    #[error(
        "missing check for other artifact: {other_url} needs to be checked before trying to use {main_url}"
    )]
    MissingOtherArtifactCheck { main_url: String, other_url: String },

    #[error("locked: {}", .file.display())]
    Locked { file: PathBuf },
}

impl ArtifactError {
    /// Constructs a non-retryable download/validation error.
    #[must_use]
    pub fn download_error(reason: impl Into<String>) -> Self {
        Self::DownloadError {
            reason: reason.into(),
            retryable: false,
        }
    }

    /// Constructs a transient download/IO error eligible for retry backoff.
    #[must_use]
    pub fn transient_download_error(reason: impl Into<String>) -> Self {
        Self::DownloadError {
            reason: reason.into(),
            retryable: true,
        }
    }

    /// Returns `true` when this error is a [`ArtifactError::NotFound`].
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound { .. })
    }

    /// Returns `true` when this error is a [`ArtifactError::Forbidden`].
    #[must_use]
    pub fn is_forbidden(&self) -> bool {
        matches!(self, Self::Forbidden { .. })
    }
}

impl PartialEq for ArtifactError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::DownloadError {
                    reason: l_reason,
                    retryable: l_retryable,
                },
                Self::DownloadError {
                    reason: r_reason,
                    retryable: r_retryable,
                },
            ) => l_reason == r_reason && l_retryable == r_retryable,
            (
                Self::Io {
                    source: l_source,
                    retryable: l_retryable,
                },
                Self::Io {
                    source: r_source,
                    retryable: r_retryable,
                },
            ) => {
                l_retryable == r_retryable
                    && l_source.kind() == r_source.kind()
                    && l_source.to_string() == r_source.to_string()
            }
            (Self::NonAuthoritative { url: l }, Self::NonAuthoritative { url: r }) => l == r,
            (
                Self::NotFound {
                    file: l_file,
                    permanent: l_perm,
                },
                Self::NotFound {
                    file: r_file,
                    permanent: r_perm,
                },
            ) => l_file == r_file && l_perm == r_perm,
            (Self::Forbidden { file: l }, Self::Forbidden { file: r }) => l == r,
            (
                Self::Unauthorized {
                    file: l_file,
                    realm: l_realm,
                },
                Self::Unauthorized {
                    file: r_file,
                    realm: r_realm,
                },
            ) => l_file == r_file && l_realm == r_realm,
            (
                Self::InternalServerError {
                    url: l_url,
                    response_code: l_code,
                    retry_after: l_after,
                },
                Self::InternalServerError {
                    url: r_url,
                    response_code: r_code,
                    retry_after: r_after,
                },
            ) => l_url == r_url && l_code == r_code && l_after == r_after,
            (
                Self::RequestTimeout {
                    url: l_url,
                    retry_after: l_after,
                },
                Self::RequestTimeout {
                    url: r_url,
                    retry_after: r_after,
                },
            ) => l_url == r_url && l_after == r_after,
            (
                Self::RetryableHttpError {
                    url: l_url,
                    response_code: l_code,
                    retry_after: l_after,
                },
                Self::RetryableHttpError {
                    url: r_url,
                    response_code: r_code,
                    retry_after: r_after,
                },
            ) => l_url == r_url && l_code == r_code && l_after == r_after,
            (
                Self::HttpError {
                    url: l_url,
                    response_code: l_code,
                    reason: l_reason,
                },
                Self::HttpError {
                    url: r_url,
                    response_code: r_code,
                    reason: r_reason,
                },
            ) => l_url == r_url && l_code == r_code && l_reason == r_reason,
            (
                Self::ChecksumNotFound {
                    sum_type: l_sum,
                    file: l_file,
                },
                Self::ChecksumNotFound {
                    sum_type: r_sum,
                    file: r_file,
                },
            ) => l_sum == r_sum && l_file == r_file,
            (Self::ChecksumErrors { errors: l }, Self::ChecksumErrors { errors: r }) => l == r,
            (
                Self::ChecksumFormatError {
                    sum_type: l_sum,
                    file: l_file,
                },
                Self::ChecksumFormatError {
                    sum_type: r_sum,
                    file: r_file,
                },
            ) => l_sum == r_sum && l_file == r_file,
            (
                Self::WrongChecksum {
                    sum_type: l_sum,
                    got: l_got,
                    expected: l_exp,
                    file: l_file,
                    sum_file: l_sf,
                },
                Self::WrongChecksum {
                    sum_type: r_sum,
                    got: r_got,
                    expected: r_exp,
                    file: r_file,
                    sum_file: r_sf,
                },
            ) => {
                l_sum == r_sum
                    && l_got == r_got
                    && l_exp == r_exp
                    && l_file == r_file
                    && l_sf == r_sf
            }
            (
                Self::UnexpectedChecksum {
                    sum_type: l_sum,
                    got: l_got,
                    expected: l_exp,
                    file: l_file,
                },
                Self::UnexpectedChecksum {
                    sum_type: r_sum,
                    got: r_got,
                    expected: r_exp,
                    file: r_file,
                },
            ) => l_sum == r_sum && l_got == r_got && l_exp == r_exp && l_file == r_file,
            (
                Self::WrongLength {
                    got: l_got,
                    expected: l_exp,
                    file: l_file,
                },
                Self::WrongLength {
                    got: r_got,
                    expected: r_exp,
                    file: r_file,
                },
            ) => l_got == r_got && l_exp == r_exp && l_file == r_file,
            (Self::FileTooOldOrNotFound { file: l }, Self::FileTooOldOrNotFound { file: r }) => {
                l == r
            }
            (
                Self::ForbiddenChangingArtifact { url: l },
                Self::ForbiddenChangingArtifact { url: r },
            ) => l == r,
            (
                Self::MissingOtherArtifactCheck {
                    main_url: l_main,
                    other_url: l_other,
                },
                Self::MissingOtherArtifactCheck {
                    main_url: r_main,
                    other_url: r_other,
                },
            ) => l_main == r_main && l_other == r_other,
            (Self::Locked { file: l }, Self::Locked { file: r }) => l == r,
            _ => false,
        }
    }
}

impl Eq for ArtifactError {}

fn is_retryable_io_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::ResourceBusy
            | std::io::ErrorKind::Deadlock
            | std::io::ErrorKind::StaleNetworkFileHandle
    )
}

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

/// Converts standard I/O errors, preserving transient vs permanent retryability and [`std::error::Error::source`].
impl From<std::io::Error> for ArtifactError {
    fn from(err: std::io::Error) -> Self {
        let retryable = is_retryable_io_error(&err);
        Self::Io {
            source: Arc::new(err),
            retryable,
        }
    }
}
