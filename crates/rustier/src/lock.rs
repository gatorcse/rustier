//! Portable evidence from one completed external dependency operation.
//!
//! Enable `lock` for capture and `serde` for validated serialization. A
//! [`LockedResolution`] records decisions. A [`LockedFetch`] adds publication
//! outcomes. Neither claims that a file has been verified. Supply trusted
//! evidence separately to [`LockedFetch::replay_items`].
//!
//! Use [`LockedResolution::explain`] for bounded historical paths and
//! [`LockedFetch::diff`] to compare captures after an upgrade. Both operations
//! use only the stored graph and require no resolver, cache or runtime.

mod diff;
mod fetch;
mod graph;
mod query;

use std::collections::BTreeMap;

use crate::{Module, ModuleName, Organization, Publication};
pub use diff::{Change, EnvironmentChange, FetchDiff, ResolutionDiff};
pub use fetch::{LockedFetch, LockedPublication, Outcome, PublicationId, Source};
pub use graph::{
    Bom, Edge, Environment, Exclusion, LockedResolution, Management, ManagementOrigin, ModuleId,
    Node, NodeId, Selection,
};
pub use query::{Explanation, PathLimits, PublicationRef, Request, Requester};

/// Current format of the graph and its associated publication records.
pub const FORMAT_VERSION: u32 = 1;

/// Failures during capture, validation or conversion to a replay request.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LockError {
    #[error("a completed, successful resolution with recorded callback decisions is required")]
    IncompleteResolution,
    #[error("unsupported lock format version {0}")]
    UnsupportedVersion(u32),
    #[error("invalid locked resolution: {0}")]
    Invalid(&'static str),
    #[error("publication {0} has no portable Maven identity")]
    UnsupportedPublication(usize),
    #[error("missing trusted length and SHA-256 for publication {0}")]
    MissingIntegrity(usize),
    #[error(transparent)]
    Replay(#[from] crate::replay::ReplayError),
}

/// Maven identity, including any module attributes used during resolution.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Coordinate {
    pub organization: String,
    pub name: String,
    pub attributes: BTreeMap<String, String>,
}

impl From<&Module> for Coordinate {
    fn from(module: &Module) -> Self {
        Self {
            organization: module.organization.as_str().into(),
            name: module.name.as_str().into(),
            attributes: module.attributes.clone(),
        }
    }
}

impl Coordinate {
    fn to_module(&self) -> Result<Module, LockError> {
        for part in [&self.organization, &self.name] {
            nonempty(part)?;
        }
        for (key, value) in &self.attributes {
            label(key)?;
            label(value)?;
        }
        Module::try_new(
            Organization::new(&self.organization),
            ModuleName::new(&self.name),
            self.attributes.clone(),
        )
        .map_err(|_| LockError::Invalid("invalid module"))
    }
}

/// Publication selector or the concrete publication returned by a provider.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PublicationSpec {
    pub name: String,
    pub ty: String,
    pub extension: String,
    pub classifier: String,
}

impl From<&Publication> for PublicationSpec {
    fn from(p: &Publication) -> Self {
        Self {
            name: p.name.clone(),
            ty: p.ty.as_str().into(),
            extension: p.ext.as_str().into(),
            classifier: p.classifier.as_str().into(),
        }
    }
}

impl PublicationSpec {
    fn validate(&self) -> Result<(), LockError> {
        for field in [&self.name, &self.ty, &self.extension, &self.classifier] {
            label(field)?;
        }
        Ok(())
    }
}

// Only logical labels and coordinates belong in this format. Avoid reflecting
// rejected values in diagnostics (for example a URL used as a source ID).
fn label(value: &str) -> Result<(), LockError> {
    if value.contains(['/', '\\']) || value.chars().any(char::is_control) {
        return Err(LockError::Invalid("expected a portable label"));
    }
    Ok(())
}

fn nonempty(value: &str) -> Result<(), LockError> {
    if value.trim().is_empty() {
        return Err(LockError::Invalid("empty identifier"));
    }
    label(value)
}
