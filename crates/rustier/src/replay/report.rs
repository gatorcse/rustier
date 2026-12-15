use std::collections::HashMap;
use std::path::Path;

use rustier_cache::{
    ExpectedArtifact, TransferStatus, Verification, VerifiedFile, VerifiedFileError,
};
use rustier_core::{SourceId, SourceMatch};

use super::MavenKey;
use crate::MirrorError;

/// Locally unavailable download configuration. This is distinct from a remote
/// denial, which always stops fallback.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Unavailable {
    #[error("credentials unavailable")]
    Credentials,
    #[error("proxy unavailable")]
    Proxy,
    #[error("local download configuration unavailable")]
    Configuration,
}

/// Terminal error for a single distinct Maven key.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReplayFailure {
    #[error("no eligible source")]
    NoEligibleSource,
    #[error("artifact absent from the eligible caches")]
    Missing,
    #[error(transparent)]
    Unavailable(#[from] Unavailable),
    #[error("configured download cache changed its root directory")]
    ChangedCacheRoot,
    #[error(transparent)]
    Transfer(#[from] VerifiedFileError),
}

/// The operation attempted for an eligible logical source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Cache,
    Download,
}

/// Actual source activity, in order. A cache miss is `Ok(None)`. A download
/// may be satisfied by a concurrent writer after acquiring the cache lock.
/// Each download attempt covers one source including configuration and any
/// transport retries. It does not count individual HTTP requests.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReplayAttempt {
    pub source: SourceMatch,
    pub operation: Operation,
    pub result: Result<Option<TransferStatus>, ReplayFailure>,
}

/// A nonterminal diagnostic. Attempt indices refer to this record's `attempts`.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum ReplayWarning {
    IneligibleHint(SourceId),
    AmbiguousHint(SourceId),
    CacheProbeFailed { attempt: usize },
    ConflictingHints,
    CorruptCopy { attempt: usize },
    Fallback { attempt: usize },
}

/// The credited logical source and the actual evidence returned by the cache.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct RestoredFile {
    pub source: SourceMatch,
    pub file: VerifiedFile,
}

/// One result per distinct key, with all cache and download attempts.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReplayRecord {
    pub key: MavenKey,
    pub expected: ExpectedArtifact,
    pub attempts: Vec<ReplayAttempt>,
    pub warnings: Vec<ReplayWarning>,
    pub result: Result<RestoredFile, ReplayFailure>,
}

impl ReplayRecord {
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.result
            .as_ref()
            .ok()
            .map(|restored| restored.file.path.as_path())
    }
}

/// Counts over unique keys. Repairs count as downloads. Verification counts
/// fresh hashes, including successful downloads, excluding reused verdicts
/// and size-only hits. Bytes count accepted artifact bodies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplayStats {
    pub present: usize,
    pub downloaded: usize,
    pub verified: usize,
    pub repaired: usize,
    pub failed: usize,
    pub bytes_downloaded: u64,
}

/// Inspect transfers once, or project them back onto any original ordered list.
#[derive(Clone, Debug)]
pub struct ReplayReport {
    pub(super) records: Vec<ReplayRecord>,
    pub(super) lists: Vec<Vec<usize>>,
    pub(super) indices: HashMap<MavenKey, usize>,
}

impl ReplayReport {
    /// Distinct keys in first occurrence order, independent of completion order.
    #[must_use]
    pub fn records(&self) -> &[ReplayRecord] {
        &self.records
    }

    #[must_use]
    pub fn record(&self, key: &MavenKey) -> Option<&ReplayRecord> {
        self.indices.get(key).map(|i| &self.records[*i])
    }

    #[must_use]
    pub fn list_count(&self) -> usize {
        self.lists.len()
    }

    /// Every input position, including repeats, misses and errors.
    pub fn list(&self, index: usize) -> Option<impl ExactSizeIterator<Item = &ReplayRecord>> {
        self.lists
            .get(index)
            .map(|positions| positions.iter().map(|i| &self.records[*i]))
    }

    #[must_use]
    pub fn stats(&self) -> ReplayStats {
        let mut stats = ReplayStats::default();
        for record in &self.records {
            let Ok(restored) = &record.result else {
                stats.failed += 1;
                continue;
            };
            match restored.file.status {
                TransferStatus::Present => stats.present += 1,
                TransferStatus::Downloaded => stats.downloaded += 1,
                TransferStatus::Repaired => {
                    stats.downloaded += 1;
                    stats.repaired += 1;
                }
            }
            stats.verified += usize::from(restored.file.verification == Verification::Hashed);
            stats.bytes_downloaded = stats
                .bytes_downloaded
                .saturating_add(restored.file.bytes_downloaded);
        }
        stats
    }
}

/// Invalid projections fail before any transfer. Unsuccessful restores retain
/// the outcomes for all keys, including files already available.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReplayError {
    #[error("invalid Maven replay key field {field}")]
    InvalidKey {
        key: Box<MavenKey>,
        field: &'static str,
    },
    #[error("conflicting artifact sizes or digests for {}:{}",key.module.repr(),key.version)]
    Conflict {
        key: Box<MavenKey>,
        first: ExpectedArtifact,
        second: ExpectedArtifact,
    },
    #[error("distinct publication keys encode the same Maven file")]
    AmbiguousPath {
        first: Box<MavenKey>,
        second: Box<MavenKey>,
    },
    #[error("unsupported Maven replay layout at {0:?}")]
    UnsupportedSource(SourceId),
    #[error(transparent)]
    Mirror(#[from] MirrorError),
    #[error("could not restore {} distinct artifact(s)",.0.stats().failed)]
    Incomplete(Box<ReplayReport>),
}

impl ReplayError {
    #[must_use]
    pub fn partial(&self) -> Option<&ReplayReport> {
        if let Self::Incomplete(report) = self {
            Some(report)
        } else {
            None
        }
    }
}
