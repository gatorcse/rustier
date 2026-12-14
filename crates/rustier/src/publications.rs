use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustier_cache::ArtifactError;
use rustier_core::{Artifact, Classifier, Dependency, Extension, Publication, Type};
use rustier_versions::Version;

use crate::FetchError;
use crate::routing::{Observer, SourceMatch};

/// Identity of one logical request within an execution. Retained when a
/// transform reorders selections. Distinct requests may share one transfer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RequestId(pub(crate) usize);

/// A specific publication of the selected project.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PublicationInfo {
    pub dependency: Dependency,
    pub publication: Publication,
    /// Resolved coordinate, including the base `-SNAPSHOT` version.
    pub version: Version,
    /// Concrete version of this file, including classifier-specific snapshot metadata.
    pub file_version: Version,
    /// Logical repository and eligible aliases when using a routing catalog.
    pub source: Option<SourceMatch>,
}

/// A publication before transfer. Use its typed identity to request a sibling
/// or associate an extra artifact. A transform can replace the artifact.
#[derive(Clone)]
pub struct SelectedPublication {
    pub info: PublicationInfo,
    pub artifact: Artifact,
    pub(crate) request: RequestId,
    pub(crate) resolution: usize,
    pub(crate) denied: bool,
    pub(crate) observer: Option<Arc<Observer>>,
}

impl std::fmt::Debug for SelectedPublication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectedPublication")
            .field("info", &self.info)
            .field("artifact", &self.artifact)
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl SelectedPublication {
    #[must_use]
    pub fn request(&self) -> RequestId {
        self.request
    }

    /// Associates an extra file (for example a signature) with this request.
    #[must_use]
    pub fn extra(&self, artifact: Artifact) -> ExtraArtifact {
        ExtraArtifact {
            artifact,
            parent: Some(self.request),
        }
    }
}

/// Caller-selected artifact with an optional parent publication.
#[derive(Clone, Debug)]
pub struct ExtraArtifact {
    pub artifact: Artifact,
    pub parent: Option<RequestId>,
}

impl ExtraArtifact {
    #[must_use]
    pub fn new(artifact: Artifact) -> Self {
        Self {
            artifact,
            parent: None,
        }
    }
}

/// A publication next to an explicitly selected artifact. Derivation uses the
/// resolved project and honors repository routing. No automatic type filter
/// applies to this explicit request.
#[derive(Clone, Debug)]
pub struct Sibling {
    pub classifier: Classifier,
    pub ty: Type,
    pub extension: Extension,
    pub optional: bool,
}

impl Sibling {
    /// Creates a required sibling. An empty classifier or extension takes
    /// the Maven default for this type, including `tests` for `test-jar`.
    #[must_use]
    pub fn new(classifier: Classifier, ty: Type, extension: Extension) -> Self {
        Self {
            classifier,
            ty,
            extension,
            optional: false,
        }
    }

    /// Accept absence or forbidden access as an optional miss. Authentication
    /// and transport failures still fail the operation.
    #[must_use]
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}

/// Why a selected artifact was omitted.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Omission {
    /// The selection policy allowed no source for this publication.
    NoEligibleSource,
    /// The selected project source cannot derive the requested publication.
    UnsupportedPublication,
    /// The optional artifact was not in the local cache. Remote availability is unknown.
    OfflineMiss(ArtifactError),
    /// The optional artifact was forbidden by the repository.
    Forbidden(ArtifactError),
}

/// The terminal outcome for one request, including partial results on error.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum FileOutcome {
    Found(PathBuf),
    Omitted(Omission),
    Absent(ArtifactError),
    Failed(ArtifactError),
}

impl FileOutcome {
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Found(path) => Some(path),
            _ => None,
        }
    }

    /// The observed cache error, including accepted optional misses.
    #[must_use]
    pub fn error(&self) -> Option<&ArtifactError> {
        match self {
            Self::Omitted(Omission::Forbidden(e) | Omission::OfflineMiss(e))
            | Self::Absent(e)
            | Self::Failed(e) => Some(e),
            _ => None,
        }
    }
}

/// A cache invocation in actual attempt order. The primary cache has index zero.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TransferAttempt {
    pub cache_index: usize,
    pub result: Result<(), ArtifactError>,
}

/// A request and its outcome. The ordered result retains each association,
/// including extras, even when several requests share one physical download.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ArtifactRecord {
    pub request: RequestId,
    pub parent: Option<RequestId>,
    /// Absent for extras and direct transfers.
    pub selection: Option<PublicationInfo>,
    /// Absent when a provider cannot derive the requested sibling.
    pub artifact: Option<Artifact>,
    pub optional: bool,
    pub outcome: FileOutcome,
    pub attempts: Arc<[TransferAttempt]>,
}

impl ArtifactRecord {
    /// Whether this outcome causes strict execution to return an error.
    #[must_use]
    pub fn is_failure(&self) -> bool {
        match self.outcome {
            FileOutcome::Found(_) => false,
            FileOutcome::Failed(_) => true,
            FileOutcome::Absent(_) | FileOutcome::Omitted(_) => !self.optional,
        }
    }
}

/// All logical requests in publication order, followed by extras.
#[derive(Clone, Debug, Default)]
pub struct ArtifactsResult {
    pub(crate) records: Vec<ArtifactRecord>,
}

impl ArtifactsResult {
    #[must_use]
    pub fn records(&self) -> &[ArtifactRecord] {
        &self.records
    }

    #[must_use]
    pub fn record(&self, request: RequestId) -> Option<&ArtifactRecord> {
        self.records.iter().find(|r| r.request == request)
    }

    /// Each distinct downloaded artifact once, at its first successful occurrence.
    pub fn downloaded(&self) -> impl Iterator<Item = &Artifact> {
        let mut seen = HashSet::new();
        self.records
            .iter()
            .filter(|r| r.outcome.path().is_some())
            .filter_map(|r| r.artifact.as_ref())
            .filter(move |artifact| seen.insert(*artifact))
    }

    /// Unique borrowed classpath entries in first occurrence order.
    pub fn file_paths(&self) -> impl Iterator<Item = &Path> {
        let mut seen = HashSet::new();
        self.records
            .iter()
            .filter_map(|r| r.outcome.path())
            .filter(move |p| seen.insert(*p))
    }

    /// Takes ownership of the unique paths without cloning publication records.
    #[must_use]
    pub fn into_files(self) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        self.records
            .into_iter()
            .filter_map(|r| match r.outcome {
                FileOutcome::Found(path) if seen.insert(path.clone()) => Some(path),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn checked(self) -> Result<Self, FetchError> {
        if let Some(record) = self.records.iter().find(|r| r.is_failure()) {
            if let FileOutcome::Omitted(Omission::NoEligibleSource) = record.outcome
                && let Some(selection) = &record.selection
            {
                return Err(FetchError::NoEligibleSource {
                    module: Box::new(selection.dependency.module.clone()),
                    publication: Box::new(selection.publication.clone()),
                    partial: Box::new(self),
                });
            }
            Err(FetchError::DownloadingArtifacts {
                partial: Box::new(self),
            })
        } else {
            Ok(self)
        }
    }
}
