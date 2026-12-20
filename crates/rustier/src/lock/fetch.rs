use std::collections::{HashMap, HashSet};

use super::{Coordinate, LockError, LockedResolution, ModuleId, PublicationSpec, nonempty};
use crate::cache::ExpectedArtifact;
use crate::replay::{MavenKey, ReplayItem};
use crate::routing::SourceId;
use crate::{Classifier, Extension, FetchResult, FileOutcome, Omission, Version};

/// Zero-based position in [`LockedFetch::publications`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PublicationId(pub usize);

/// Logical repository identity and eligible aliases in policy order.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Source {
    pub id: String,
    pub aliases: Vec<String>,
}

/// Portable outcomes deliberately omit paths, transport errors and credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Outcome {
    Found,
    Absent,
    NoEligibleSource,
    UnsupportedPublication,
    OfflineMiss,
    Forbidden,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LockedPublication {
    pub selection: ModuleId,
    pub publication: PublicationSpec,
    /// Concrete filename version, including classifier-specific snapshots.
    pub file_version: String,
    pub source: Option<Source>,
    pub parent: Option<PublicationId>,
    pub optional: bool,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
struct FetchData {
    resolution: LockedResolution,
    publications: Vec<LockedPublication>,
}

/// A graph and the ordered logical publication outcomes from the same fetch.
/// Its embedded resolution carries the format version.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "FetchData"))]
pub struct LockedFetch(FetchData);

impl LockedFetch {
    /// Capture without opening files. Extras lacking Maven identities are
    /// rejected rather than silently dropping entries from the classpath.
    pub fn capture(fetch: &FetchResult) -> Result<Self, LockError> {
        let resolution = LockedResolution::capture(fetch.resolution())?;
        let mut publications = Vec::new();
        let mut requests = HashMap::new();
        for (index, record) in fetch.artifacts().records().iter().enumerate() {
            let info = record
                .selection
                .as_ref()
                .ok_or(LockError::UnsupportedPublication(index))?;
            let module = Coordinate::from(&info.dependency.module);
            let selection = resolution
                .selections()
                .binary_search_by(|s| s.module.cmp(&module))
                .map_err(|_| LockError::Invalid("publication outside resolution"))?;
            if resolution.selections()[selection].version != info.version.as_str() {
                return Err(LockError::Invalid(
                    "publication version differs from selection",
                ));
            }
            let parent = record
                .parent
                .map(|id| {
                    requests
                        .get(&id)
                        .copied()
                        .ok_or(LockError::Invalid("missing parent"))
                })
                .transpose()?;
            requests.insert(record.request, PublicationId(index));
            let source = info.source.as_ref().map(|s| Source {
                id: s.id.as_str().into(),
                aliases: s.aliases.iter().map(|a| a.as_str().into()).collect(),
            });
            let outcome = match &record.outcome {
                FileOutcome::Found(_) => Outcome::Found,
                FileOutcome::Absent(_) => Outcome::Absent,
                FileOutcome::Failed(_) => return Err(LockError::Invalid("failed publication")),
                FileOutcome::Omitted(omission) => match omission {
                    Omission::NoEligibleSource => Outcome::NoEligibleSource,
                    Omission::UnsupportedPublication => Outcome::UnsupportedPublication,
                    Omission::OfflineMiss(_) => Outcome::OfflineMiss,
                    Omission::Forbidden(_) => Outcome::Forbidden,
                },
            };
            publications.push(LockedPublication {
                selection: ModuleId(selection),
                publication: (&info.publication).into(),
                file_version: info.file_version.as_str().into(),
                optional: record.optional,
                parent,
                source,
                outcome,
            });
        }
        FetchData {
            resolution,
            publications,
        }
        .try_into()
    }

    #[must_use]
    pub fn resolution(&self) -> &LockedResolution {
        &self.0.resolution
    }

    /// Includes omissions and repeated requests that shared one transfer.
    #[must_use]
    pub fn publications(&self) -> &[LockedPublication] {
        &self.0.publications
    }

    /// Project successful occurrences into a replay list. Supply trusted
    /// length and digest for each occurrence, including duplicates. This
    /// validates identity and consistency. Replay verifies the actual bytes.
    pub fn replay_items(
        &self,
        mut expected: impl FnMut(PublicationId, &MavenKey) -> Option<ExpectedArtifact>,
    ) -> Result<Vec<ReplayItem>, LockError> {
        let mut items = Vec::new();
        for (i, record) in self.publications().iter().enumerate() {
            if record.outcome != Outcome::Found {
                continue;
            }
            let selection = &self.resolution().selections()[record.selection.0];
            let spec = &record.publication;
            if spec.name != selection.module.name {
                return Err(LockError::UnsupportedPublication(i));
            }
            let mut key = MavenKey::new(
                selection.module.to_module()?,
                Version::new(&selection.version),
                Extension::new(&spec.extension),
            );
            if !spec.classifier.is_empty() {
                key = key.with_classifier(Classifier::new(&spec.classifier));
            }
            if record.file_version != selection.version {
                key = key.with_snapshot(Version::new(&record.file_version));
            }
            let evidence =
                expected(PublicationId(i), &key).ok_or(LockError::MissingIntegrity(i))?;
            let mut item = ReplayItem::new(key, evidence);
            if let Some(source) = &record.source {
                item = item.with_hint(SourceId::new(source.id.as_str()));
            }
            items.push(item);
        }
        crate::replay::validate_items(std::slice::from_ref(&items))?;
        Ok(items)
    }
}

impl TryFrom<FetchData> for LockedFetch {
    type Error = LockError;
    fn try_from(data: FetchData) -> Result<Self, LockError> {
        for (index, record) in data.publications.iter().enumerate() {
            let selection = data
                .resolution
                .selections()
                .get(record.selection.0)
                .ok_or(LockError::Invalid("unknown publication selection"))?;
            record.publication.validate()?;
            nonempty(&record.file_version)?;
            if record.file_version != selection.version
                && crate::core::maven::to_base_version(&Version::new(&record.file_version))
                    != selection.version
            {
                return Err(LockError::Invalid("inconsistent snapshot version"));
            }
            if !record.optional && record.outcome != Outcome::Found {
                return Err(LockError::Invalid("missing required publication"));
            }
            if let Some(parent) = record.parent {
                let main = data.publications[..index]
                    .get(parent.0)
                    .ok_or(LockError::Invalid("invalid sibling parent"))?;
                if main.parent.is_some() || main.selection != record.selection {
                    return Err(LockError::Invalid("inconsistent sibling identity"));
                }
            }
            if let Some(source) = &record.source {
                let mut seen = HashSet::new();
                for alias in &source.aliases {
                    nonempty(alias)?;
                    if !seen.insert(alias) {
                        return Err(LockError::Invalid("duplicate source alias"));
                    }
                }
                if !seen.contains(&source.id) {
                    return Err(LockError::Invalid("unknown source alias"));
                }
            }
        }
        Ok(Self(data))
    }
}
