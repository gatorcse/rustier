use std::collections::HashMap;

use rustier_cache::ExpectedArtifact;
use rustier_core::{
    Classifier, Extension, Module, Publication, SourceId, Type, maven::to_base_version,
};
use rustier_versions::Version;

use super::ReplayError;

/// An exact Maven publication. This identity excludes repository hints and
/// integrity evidence. The original Maven packaging type is unnecessary.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct MavenKey {
    pub module: Module,
    /// The directory version. A timestamped constructor input is normalized
    /// into a base version and a concrete snapshot filename version.
    pub version: Version,
    pub classifier: Option<Classifier>,
    pub extension: Extension,
    pub snapshot: Option<Version>,
}

impl MavenKey {
    #[must_use]
    pub fn new(module: Module, version: Version, extension: Extension) -> Self {
        let base = to_base_version(&version);
        let (version, snapshot) = if base == version.as_str() {
            (version, None)
        } else {
            (Version::new(base), Some(version))
        };
        Self {
            module,
            version,
            classifier: None,
            extension,
            snapshot,
        }
    }

    #[must_use]
    pub fn with_classifier(mut self, classifier: Classifier) -> Self {
        self.classifier = Some(classifier);
        self
    }

    /// Provide the timestamped file version for a base `-SNAPSHOT` coordinate.
    #[must_use]
    pub fn with_snapshot(mut self, snapshot: Version) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    #[must_use]
    pub fn file_version(&self) -> &Version {
        self.snapshot.as_ref().unwrap_or(&self.version)
    }

    pub(super) fn publication(&self) -> Publication {
        Publication::new(
            self.module.name.as_str(),
            Type::empty(),
            self.extension.clone(),
            self.classifier.clone().unwrap_or_else(Classifier::empty),
        )
    }

    fn path(&self) -> Result<Vec<String>, ReplayError> {
        let invalid = |field| ReplayError::InvalidKey {
            key: Box::new(self.clone()),
            field,
        };
        if !self.module.attributes.is_empty() {
            return Err(invalid("module attributes"));
        }
        let mut path = Vec::new();
        for part in self.module.organization.as_str().split('.') {
            if !component(part) {
                return Err(invalid("organization"));
            }
            path.push(part.to_owned());
        }
        let name = self.module.name.as_str();
        if !component(name) {
            return Err(invalid("module name"));
        }
        let version = self.version.as_str();
        if !component(version)
            || version.ends_with('+')
            || version.starts_with("latest.")
            || matches!(version, "LATEST" | "RELEASE")
            || to_base_version(&self.version) != version
        {
            return Err(invalid("version"));
        }
        match &self.snapshot {
            Some(concrete)
                if !component(concrete.as_str())
                    || to_base_version(concrete) != version
                    || concrete.as_str() == version =>
            {
                return Err(invalid("concrete snapshot"));
            }
            None if version.ends_with("SNAPSHOT") => {
                return Err(invalid("missing concrete snapshot"));
            }
            _ => {}
        }
        if !component(self.extension.as_str()) {
            return Err(invalid("extension"));
        }
        let mut file = format!("{name}-{}", self.file_version());
        if let Some(classifier) = &self.classifier {
            if !component(classifier.as_str()) {
                return Err(invalid("classifier"));
            }
            file.push('-');
            file.push_str(classifier.as_str());
        }
        file.push('.');
        file.push_str(self.extension.as_str());
        path.extend([name.to_owned(), version.to_owned(), file]);
        Ok(path)
    }
}

// Literal unescaped components only. Reject ambiguous dot segments, percent
// escapes and URL delimiters before constructing any repository URL.
fn component(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.ends_with('.')
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

/// Expected bytes and optional prior source for a single publication occurrence.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReplayItem {
    pub key: MavenKey,
    pub expected: ExpectedArtifact,
    pub hint: Option<SourceId>,
}

impl ReplayItem {
    #[must_use]
    pub fn new(key: MavenKey, expected: ExpectedArtifact) -> Self {
        Self {
            key,
            expected,
            hint: None,
        }
    }

    #[must_use]
    pub fn with_hint(mut self, hint: SourceId) -> Self {
        self.hint = Some(hint);
        self
    }
}

pub(super) struct Entry {
    pub item: ReplayItem,
    pub path: Vec<String>,
    pub conflicting_hints: bool,
    pub all_hinted: bool,
}

pub(super) struct Plan {
    pub entries: Vec<Entry>,
    pub lists: Vec<Vec<usize>>,
    pub indices: HashMap<MavenKey, usize>,
}

impl Plan {
    /// Validate the full projection before loading mirror files or touching the cache.
    pub(super) fn build(input: &[Vec<ReplayItem>]) -> Result<Self, ReplayError> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut paths: HashMap<Vec<String>, usize> = HashMap::new();
        let mut indices: HashMap<MavenKey, usize> = HashMap::new();
        let mut lists = Vec::with_capacity(input.len());
        for list in input {
            let mut positions = Vec::with_capacity(list.len());
            for item in list {
                if let Some(&i) = indices.get(&item.key) {
                    let entry = &mut entries[i];
                    if entry.item.expected != item.expected {
                        return Err(ReplayError::Conflict {
                            key: Box::new(item.key.clone()),
                            first: entry.item.expected,
                            second: item.expected,
                        });
                    }
                    // A partial hint still sets preference. Size-only trust needs
                    // every occurrence to identify the same primary.
                    entry.all_hinted &= item.hint.is_some();
                    if !entry.conflicting_hints
                        && let Some(id) = &item.hint
                    {
                        if entry.item.hint.as_ref().is_some_and(|prior| prior != id) {
                            entry.item.hint = None;
                            entry.conflicting_hints = true;
                        } else {
                            entry.item.hint = Some(id.clone());
                        }
                    }
                    positions.push(i);
                    continue;
                }
                let i = entries.len();
                let path = item.key.path()?;
                if let Some(other) = paths.insert(path.clone(), i) {
                    return Err(ReplayError::AmbiguousPath {
                        first: Box::new(entries[other].item.key.clone()),
                        second: Box::new(item.key.clone()),
                    });
                }
                indices.insert(item.key.clone(), i);
                entries.push(Entry {
                    item: item.clone(),
                    path,
                    conflicting_hints: false,
                    all_hinted: item.hint.is_some(),
                });
                positions.push(i);
            }
            lists.push(positions);
        }
        Ok(Self {
            entries,
            lists,
            indices,
        })
    }
}
