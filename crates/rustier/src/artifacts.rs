use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::join_all;
use rustier_cache::{ArtifactError, FileCache};
use rustier_core::{
    Artifact, Classifier, Dependency, Project, Publication, Resolution, Type, default_types,
};

#[cfg(feature = "blocking")]
use crate::blocking::block_on;
use crate::cache_ext::{Cache, with_logger};
use crate::error::FetchError;
use crate::publications::{
    ArtifactRecord, ArtifactsResult, ExtraArtifact, FileOutcome, Omission, PublicationInfo,
    RequestId, SelectedPublication, Sibling, TransferAttempt,
};
use crate::routing::{Observer, PublicationRoutes, route_publication};

type SiblingsFn = Arc<dyn Fn(&SelectedPublication) -> Vec<Sibling> + Send + Sync>;

pub type ExtraArtifactsFn = Arc<dyn Fn(&[SelectedPublication]) -> Vec<ExtraArtifact> + Send + Sync>;
pub type TransformArtifactsFn =
    Arc<dyn Fn(Vec<SelectedPublication>) -> Vec<SelectedPublication> + Send + Sync>;

/// Controls whether main (non-classifier) artifacts are fetched alongside classifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MainArtifacts {
    /// Include main artifacts only when no classifiers are requested.
    #[default]
    Auto,
    /// Always include main artifacts, even when classifiers are requested.
    Include,
    /// Exclude main artifacts.
    Exclude,
}

impl MainArtifacts {
    /// Resolves whether main artifacts should be included given `has_classifiers`.
    #[must_use]
    pub fn resolve(self, has_classifiers: bool) -> bool {
        match self {
            Self::Auto => !has_classifiers,
            Self::Include => true,
            Self::Exclude => false,
        }
    }
}

/// High-level async artifact downloader (`coursier.Artifacts`).
#[derive(Clone)]
pub struct Artifacts<C = FileCache> {
    cache: C,
    resolutions: Vec<Resolution>,
    classifiers: BTreeSet<Classifier>,
    main_artifacts: MainArtifacts,
    artifact_types: Option<BTreeSet<Type>>,
    other_caches: Vec<Arc<dyn Cache>>,
    siblings: Vec<SiblingsFn>,
    extra_artifacts: Vec<ExtraArtifactsFn>,
    transform_artifacts: Vec<TransformArtifactsFn>,
    classpath_order: bool,
}

impl<C: fmt::Debug> fmt::Debug for Artifacts<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Artifacts")
            .field("cache", &self.cache)
            .field("resolutions_len", &self.resolutions.len())
            .field("classifiers", &self.classifiers)
            .field("main_artifacts", &self.main_artifacts)
            .field("artifact_types", &self.artifact_types)
            .field("other_caches_len", &self.other_caches.len())
            .field("classpath_order", &self.classpath_order)
            .finish_non_exhaustive()
    }
}

impl Default for Artifacts<FileCache> {
    fn default() -> Self {
        Self::new()
    }
}

impl Artifacts<FileCache> {
    /// Creates an [`Artifacts`] builder backed by [`FileCache::new()`] with deterministic
    /// zero-env defaults (ignoring ambient `COURSIER_*` and proxy environment variables).
    ///
    /// Use [`Self::from_env`] to load ambient Coursier/proxy environment settings.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache(FileCache::new())
    }

    /// Creates an [`Artifacts`] builder initialized from environment defaults via
    /// [`FileCache::from_env()`].
    #[must_use]
    pub fn from_env() -> Self {
        Self::with_cache(FileCache::from_env())
    }
}

impl<C: Cache> Artifacts<C> {
    /// Creates an [`Artifacts`] builder backed by `cache` with deterministic zero-env defaults.
    #[must_use]
    pub fn with_cache(cache: C) -> Self {
        Self {
            cache,
            resolutions: Vec::new(),
            classifiers: BTreeSet::new(),
            main_artifacts: MainArtifacts::Auto,
            artifact_types: None,
            other_caches: Vec::new(),
            siblings: Vec::new(),
            extra_artifacts: Vec::new(),
            transform_artifacts: Vec::new(),
            classpath_order: true,
        }
    }

    #[must_use]
    pub fn cache(&self) -> &C {
        &self.cache
    }

    #[must_use]
    pub fn resolutions(&self) -> &[Resolution] {
        &self.resolutions
    }

    #[must_use]
    pub fn classifiers(&self) -> &BTreeSet<Classifier> {
        &self.classifiers
    }

    #[must_use]
    pub fn main_artifacts(&self) -> MainArtifacts {
        self.main_artifacts
    }

    #[must_use]
    pub fn artifact_types(&self) -> Option<&BTreeSet<Type>> {
        self.artifact_types.as_ref()
    }

    #[must_use]
    pub fn other_caches(&self) -> &[Arc<dyn Cache>] {
        &self.other_caches
    }

    #[must_use]
    pub fn classpath_order(&self) -> bool {
        self.classpath_order
    }

    #[must_use]
    pub fn with_new_cache<C2: Cache>(self, cache: C2) -> Artifacts<C2> {
        Artifacts {
            cache,
            resolutions: self.resolutions,
            classifiers: self.classifiers,
            main_artifacts: self.main_artifacts,
            artifact_types: self.artifact_types,
            other_caches: self.other_caches,
            siblings: self.siblings,
            extra_artifacts: self.extra_artifacts,
            transform_artifacts: self.transform_artifacts,
            classpath_order: self.classpath_order,
        }
    }

    #[must_use]
    pub fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.resolutions = vec![resolution];
        self
    }

    #[must_use]
    pub fn with_resolutions<I>(mut self, resolutions: I) -> Self
    where
        I: IntoIterator<Item = Resolution>,
    {
        self.resolutions = resolutions.into_iter().collect();
        self
    }

    #[must_use]
    pub fn with_classifiers(mut self, classifiers: BTreeSet<Classifier>) -> Self {
        self.classifiers = classifiers;
        self
    }

    /// Requests a classifier from each resolved dependency. The type filter
    /// still applies after publication selection, just as in Coursier.
    ///
    /// [`MainArtifacts::Auto`] drops the main artifacts and their default types
    /// when any classifier is requested. Only `sources` and `javadoc` add their
    /// own default types. For an ordinary Maven JAR, select [`Type::test_jar`]
    /// for `tests` or [`Type::jar`] for a custom classifier like `linux`.
    /// [`Self::all_artifact_types`] disables the type filter. Use
    /// [`MainArtifacts::Include`] to request the main JAR as well.
    ///
    /// ```no_run
    /// use rustier::{Artifacts, Classifier, MainArtifacts, Resolution, Type};
    ///
    /// # async fn example(resolution: Resolution) -> Result<(), Box<dyn std::error::Error>> {
    /// let artifacts = Artifacts::new().with_resolution(resolution);
    /// let linux = artifacts.clone()
    ///     .add_classifier(Classifier::new("linux"))
    ///     .add_artifact_type(Type::jar())
    ///     .run().await?;
    /// let main_and_tests = artifacts
    ///     .add_classifier(Classifier::tests())
    ///     .with_main_artifacts(MainArtifacts::Include)
    ///     .all_artifact_types()
    ///     .run().await?;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn add_classifier(mut self, classifier: Classifier) -> Self {
        self.classifiers.insert(classifier);
        self
    }

    #[must_use]
    pub fn add_classifiers<I>(mut self, classifiers: I) -> Self
    where
        I: IntoIterator<Item = Classifier>,
    {
        self.classifiers.extend(classifiers);
        self
    }

    #[must_use]
    pub fn with_main_artifacts(mut self, main_artifacts: MainArtifacts) -> Self {
        self.main_artifacts = main_artifacts;
        self
    }

    #[must_use]
    pub fn with_artifact_types(mut self, artifact_types: Option<BTreeSet<Type>>) -> Self {
        self.artifact_types = artifact_types;
        self
    }

    /// Adds a type to the explicit filter. The first explicit type replaces
    /// all [automatic types](Self::default_types), including those for sources,
    /// Javadoc and main artifacts.
    #[must_use]
    pub fn add_artifact_type(mut self, artifact_type: Type) -> Self {
        self.artifact_types
            .get_or_insert_with(BTreeSet::new)
            .insert(artifact_type);
        self
    }

    #[must_use]
    pub fn add_artifact_types<I>(mut self, types: I) -> Self
    where
        I: IntoIterator<Item = Type>,
    {
        let set = self.artifact_types.get_or_insert_with(BTreeSet::new);
        set.extend(types);
        self
    }

    /// Disables type filtering while preserving the classifier selection
    /// and [`MainArtifacts`] policy. See [`Self::add_classifier`] for examples.
    #[must_use]
    pub fn all_artifact_types(mut self) -> Self {
        let mut set = BTreeSet::new();
        set.insert(Type::all());
        self.artifact_types = Some(set);
        self
    }

    #[must_use]
    pub fn with_other_caches(mut self, caches: Vec<Arc<dyn Cache>>) -> Self {
        self.other_caches = caches;
        self
    }

    /// Adds explicit siblings immediately after each selected publication.
    /// The callback is invoked once per eligible transformed selection and
    /// never recursively on its own results.
    ///
    /// ```no_run
    /// use rustier::{Classifier, Extension, Resolver, Sibling, Type};
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let result = Resolver::new()
    ///     .fetch(["com.example:engine:1.0".parse()?])
    ///     .add_siblings(|item| {
    ///         if item.info.dependency.module.name.as_str() == "engine"
    ///             && item.info.publication.classifier.is_empty() {
    ///             vec![Sibling::new(Classifier::new("linux"), Type::jar(), Extension::jar()).optional()]
    ///         } else {
    ///             Vec::new()
    ///         }
    ///     })
    ///     .run().await?;
    /// for record in result.artifacts().records() {
    ///     if let Some(parent) = record.parent {
    ///         assert!(result.artifacts().record(parent).is_some());
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn add_siblings(
        mut self,
        select: impl Fn(&SelectedPublication) -> Vec<Sibling> + Send + Sync + 'static,
    ) -> Self {
        self.siblings.push(Arc::new(select));
        self
    }

    #[must_use]
    pub fn add_extra_artifacts<F>(mut self, f: F) -> Self
    where
        F: Fn(&[SelectedPublication]) -> Vec<ExtraArtifact> + Send + Sync + 'static,
    {
        self.extra_artifacts.push(Arc::new(f));
        self
    }

    #[must_use]
    pub fn with_extra_artifacts(mut self, extra: Vec<ExtraArtifactsFn>) -> Self {
        self.extra_artifacts = extra;
        self
    }

    #[must_use]
    pub fn no_extra_artifacts(mut self) -> Self {
        self.extra_artifacts.clear();
        self
    }

    #[must_use]
    pub fn add_transform_artifacts<F>(mut self, f: F) -> Self
    where
        F: Fn(Vec<SelectedPublication>) -> Vec<SelectedPublication> + Send + Sync + 'static,
    {
        self.transform_artifacts.push(Arc::new(f));
        self
    }

    #[must_use]
    pub fn with_transform_artifacts(mut self, transforms: Vec<TransformArtifactsFn>) -> Self {
        self.transform_artifacts = transforms;
        self
    }

    #[must_use]
    pub fn with_classpath_order(mut self, classpath_order: bool) -> Self {
        self.classpath_order = classpath_order;
        self
    }

    /// Computes default artifact types for `classifiers` and `main_artifacts`.
    #[must_use]
    pub fn default_types(
        classifiers: &BTreeSet<Classifier>,
        main_artifacts: MainArtifacts,
    ) -> BTreeSet<Type> {
        let main0 = main_artifacts.resolve(!classifiers.is_empty());
        let mut types = if main0 {
            default_types()
        } else {
            BTreeSet::new()
        };
        for c in classifiers {
            if *c == Classifier::sources() {
                types.insert(Type::source());
            } else if *c == Classifier::javadoc() {
                types.insert(Type::doc());
            }
        }
        types
    }

    /// Derives ordered publication records for one resolution without downloading.
    /// Request IDs are scoped to this selection. A full execution also applies
    /// routing, transforms, sibling requests and extras.
    #[must_use]
    pub fn resolution_artifacts(
        resolution: &Resolution,
        classifiers: &BTreeSet<Classifier>,
        main_artifacts: MainArtifacts,
        artifact_types: Option<&BTreeSet<Type>>,
        classpath_order: bool,
    ) -> Vec<SelectedPublication> {
        let main = main_artifacts.resolve(!classifiers.is_empty());
        let types = artifact_types
            .cloned()
            .unwrap_or_else(|| Self::default_types(classifiers, main_artifacts));
        let mut combined = if main {
            resolution.dependency_artifacts(None, classpath_order)
        } else {
            Vec::new()
        };
        if !classifiers.is_empty() {
            let classifiers: Vec<_> = classifiers.iter().cloned().collect();
            combined.extend(resolution.dependency_artifacts(Some(&classifiers), classpath_order));
        }
        combined
            .into_iter()
            .filter(|(_, publication, _)| {
                types.contains(&Type::all()) || types.contains(&publication.ty)
            })
            .enumerate()
            .map(|(index, (mut dependency, publication, artifact))| {
                dependency.publication.classifier = publication.classifier.clone();
                let (_, project) =
                    &resolution.project_cache()[&dependency.module_version_constraint()];
                SelectedPublication {
                    info: PublicationInfo::new(project, dependency, publication),
                    artifact,
                    request: RequestId(index),
                    resolution: 0,
                    denied: false,
                    observer: None,
                }
            })
            .collect()
    }

    /// Partitions `artifacts` into groups with unique URLs per group so duplicate URLs are
    /// never downloaded concurrently (`coursier.Artifacts.groupArtifacts`).
    #[must_use]
    pub fn group_artifacts(artifacts: &[Artifact]) -> Vec<Vec<Artifact>> {
        group_artifact_indices(artifacts, 0..artifacts.len())
            .into_iter()
            .map(|group| group.into_iter().map(|i| artifacts[i].clone()).collect())
            .collect()
    }

    /// Computes and downloads all artifacts from [`Self::resolutions`].
    pub async fn run(&self) -> Result<ArtifactsResult, FetchError> {
        self.run_for(&self.resolutions).await
    }

    /// Computes and downloads all artifacts for an explicit slice of `resolutions`.
    pub(crate) async fn run_for(
        &self,
        resolutions: &[Resolution],
    ) -> Result<ArtifactsResult, FetchError> {
        let mut items = Vec::new();
        let mut denied = Vec::new();
        let mut next = 0;
        let mut allocate = || {
            let id = RequestId(next);
            next += 1;
            id
        };
        for (index, resolution) in resolutions.iter().enumerate() {
            for mut item in Self::resolution_artifacts(
                resolution,
                &self.classifiers,
                self.main_artifacts,
                self.artifact_types.as_ref(),
                self.classpath_order,
            ) {
                item.request = allocate();
                item.resolution = index;
                route_publication(resolution, &mut item);
                if item.denied {
                    denied.push(item)
                } else {
                    items.push(item)
                }
            }
        }
        // Denials must never reach transforms. Edited artifacts preserve their
        // logical source. A duplicated item receives its own request identity.
        if !items.is_empty() {
            for transform in &self.transform_artifacts {
                items = transform(items);
            }
        }
        let mut seen = HashSet::new();
        let mut copies = HashMap::new();
        for item in &mut items {
            if !seen.insert(item.request) {
                let copy = allocate();
                copies.insert(copy, item.request);
                item.request = copy;
            }
        }
        let extras: Vec<_> = self
            .extra_artifacts
            .iter()
            .flat_map(|f| f(&items))
            .collect();
        // Keep policy omissions at their original logical slots without
        // disturbing the transform's chosen order for eligible publications.
        if !denied.is_empty() {
            let mut merged = Vec::with_capacity(items.len() + denied.len());
            let mut omissions = denied.into_iter().peekable();
            for item in items {
                let original = copies.get(&item.request).unwrap_or(&item.request);
                while let Some(skipped) = omissions.next_if(|d| d.request.0 < original.0) {
                    merged.push(skipped);
                }
                merged.push(item);
            }
            merged.extend(omissions);
            items = merged;
        }

        let mut requests = Vec::new();
        for item in items {
            let mut children = Vec::new();
            if !item.denied {
                for select in &self.siblings {
                    for sibling in select(&item) {
                        children.push(item.sibling(
                            resolutions.get(item.resolution),
                            allocate(),
                            sibling,
                        ));
                    }
                }
            }
            requests.push(Pending::publication(item, None));
            requests.extend(children);
        }
        requests.extend(
            extras
                .into_iter()
                .map(|item| Pending::extra(allocate(), item)),
        );
        download(requests, &self.cache, &self.other_caches, true).await
    }

    /// Blocking wrapper around [`Self::run`].
    #[cfg(feature = "blocking")]
    pub fn run_blocking(&self) -> Result<ArtifactsResult, FetchError> {
        block_on(self.run())
    }
}

// Each group contains at most one occurrence per URL. Keep the original
// positions because equal artifacts may succeed on different cache passes.
fn group_artifact_indices(
    artifacts: &[Artifact],
    indices: impl IntoIterator<Item = usize>,
) -> Vec<Vec<usize>> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in indices {
        let group = counts.entry(&artifacts[i].url).or_default();
        if *group == groups.len() {
            groups.push(Vec::new());
        }
        groups[*group].push(i);
        *group += 1;
    }
    groups
}

impl PublicationInfo {
    fn new(project: &Project, dependency: Dependency, publication: Publication) -> Self {
        let version = project.actual_version_or_version().clone();
        let file_version = project
            .snapshot_versioning
            .as_ref()
            .and_then(|metadata| {
                rustier_core::maven::maven_versioning(
                    metadata,
                    &publication.classifier,
                    &publication.ext,
                )
            })
            .unwrap_or_else(|| version.clone());
        Self {
            dependency,
            publication,
            version,
            file_version,
            source: None,
        }
    }
}

impl SelectedPublication {
    fn sibling(
        &self,
        resolution: Option<&Resolution>,
        request: RequestId,
        mut sibling: Sibling,
    ) -> Pending {
        if sibling.extension.is_empty() {
            sibling.extension = rustier_core::maven::type_extension(&sibling.ty);
        }
        if sibling.classifier.is_empty() {
            sibling.classifier = rustier_core::maven::type_default_classifier(&sibling.ty);
        }
        let mut dependency = self.info.dependency.clone();
        let publication = Publication::new(
            &self.info.publication.name,
            sibling.ty,
            sibling.extension,
            sibling.classifier,
        );
        dependency.publication = publication.clone();
        let project = resolution.and_then(|r| {
            r.project_cache()
                .get(&dependency.module_version_constraint())
                .map(|p| (r, p))
        });
        // Ask the selected project source for this exact publication. A missing
        // derivation has no transfer URL and is distinct from a remote 404.
        let derived = project.and_then(|(resolution, (provider, project))| {
            provider
                .artifacts(&dependency, project, None)
                .into_iter()
                .find(|(candidate, _)| candidate == &publication)
                .map(|(_, artifact)| (resolution, project, artifact))
        });
        let Some((resolution, project, mut artifact)) = derived else {
            return Pending {
                request,
                parent: Some(self.request),
                optional: sibling.optional,
                artifact: None,
                denied: false,
                observer: None,
                selection: Some(PublicationInfo {
                    version: self.info.version.clone(),
                    file_version: self.info.version.clone(),
                    source: None,
                    dependency,
                    publication,
                }),
            };
        };
        artifact.optional = sibling.optional;
        let mut item = Self {
            info: PublicationInfo::new(project, dependency, publication),
            artifact,
            request,
            resolution: self.resolution,
            denied: false,
            observer: None,
        };
        route_publication(resolution, &mut item);
        Pending::publication(item, Some(self.request))
    }
}

/// Downloads every input independently in input order. Equal inputs retain
/// separate request IDs and independent outcomes, including fallback attempts.
pub async fn fetch_artifacts(
    artifacts: &[Artifact],
    cache: &dyn Cache,
    other_caches: &[Arc<dyn Cache>],
) -> Result<ArtifactsResult, FetchError> {
    let requests = artifacts
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, artifact)| Pending::extra(RequestId(i), ExtraArtifact::new(artifact)))
        .collect();
    download(requests, cache, other_caches, false).await
}

struct Pending {
    request: RequestId,
    parent: Option<RequestId>,
    selection: Option<PublicationInfo>,
    artifact: Option<Artifact>,
    optional: bool,
    denied: bool,
    observer: Option<Arc<Observer>>,
}

impl Pending {
    fn publication(item: SelectedPublication, parent: Option<RequestId>) -> Self {
        Self {
            request: item.request,
            parent,
            selection: Some(item.info),
            optional: item.artifact.optional,
            artifact: Some(item.artifact),
            denied: item.denied,
            observer: item.observer,
        }
    }

    fn extra(request: RequestId, item: ExtraArtifact) -> Self {
        Self {
            request,
            parent: item.parent,
            selection: None,
            optional: item.artifact.optional,
            artifact: Some(item.artifact),
            denied: false,
            observer: None,
        }
    }
}

#[derive(Default)]
struct Transfer {
    attempts: Vec<TransferAttempt>,
    path: Option<PathBuf>,
}

impl Transfer {
    fn finish(self, artifact: &Artifact) -> (FileOutcome, Arc<[TransferAttempt]>) {
        let outcome = if let Some(path) = self.path {
            FileOutcome::Found(path)
        } else {
            let err = self
                .attempts
                .last()
                .and_then(|a| a.result.as_ref().err())
                .expect("each scheduled transfer has a terminal result")
                .clone();
            // Optional local misses used to be NotFound. A stale copy
            // still fails the caller's explicit freshness policy.
            if err.is_not_found() {
                FileOutcome::Absent(err)
            } else if artifact.optional && matches!(err, ArtifactError::OfflineMiss { .. }) {
                FileOutcome::Omitted(Omission::OfflineMiss(err))
            } else if artifact.optional && err.is_forbidden() {
                FileOutcome::Omitted(Omission::Forbidden(err))
            } else {
                FileOutcome::Failed(err)
            }
        };
        (outcome, self.attempts.into())
    }
}

async fn download(
    requests: Vec<Pending>,
    cache: &dyn Cache,
    other_caches: &[Arc<dyn Cache>],
    share: bool,
) -> Result<ArtifactsResult, FetchError> {
    let mut artifacts = Vec::new();
    let mut by_artifact = HashMap::new();
    let mut links = Vec::with_capacity(requests.len());
    let mut routes = PublicationRoutes::default();
    for item in &requests {
        let Some(artifact) = item.artifact.as_ref().filter(|_| !item.denied) else {
            links.push(None);
            continue;
        };
        let index = if share {
            *by_artifact.entry(artifact).or_insert_with(|| {
                artifacts.push(artifact.clone());
                artifacts.len() - 1
            })
        } else {
            artifacts.push(artifact.clone());
            artifacts.len() - 1
        };
        links.push(Some(index));
        if let (Some(info), Some(observer)) = (&item.selection, &item.observer) {
            routes.observe(index, info, observer);
        }
    }
    let transfers = transfer(&artifacts, cache, other_caches, &routes).await;
    let results: Vec<_> = transfers
        .into_iter()
        .zip(&artifacts)
        .map(|(transfer, artifact)| transfer.finish(artifact))
        .collect();
    let records = requests
        .into_iter()
        .zip(links)
        .map(|(item, index)| {
            let (outcome, attempts) = match index {
                Some(i) => results[i].clone(),
                None => (
                    FileOutcome::Omitted(if item.denied {
                        Omission::NoEligibleSource
                    } else {
                        Omission::UnsupportedPublication
                    }),
                    Arc::from([]),
                ),
            };
            ArtifactRecord {
                request: item.request,
                parent: item.parent,
                selection: item.selection,
                optional: item.optional,
                artifact: item.artifact,
                outcome,
                attempts,
            }
        })
        .collect();
    ArtifactsResult { records }.checked()
}

async fn transfer(
    artifacts: &[Artifact],
    cache: &dyn Cache,
    other_caches: &[Arc<dyn Cache>],
    routes: &PublicationRoutes,
) -> Vec<Transfer> {
    let mut transfers: Vec<_> = artifacts.iter().map(|_| Transfer::default()).collect();
    let mut remaining: Vec<_> = (0..artifacts.len()).collect();
    for (cache_index, current) in std::iter::once(cache)
        .chain(other_caches.iter().map(AsRef::as_ref))
        .enumerate()
    {
        if remaining.is_empty() {
            break;
        }
        let grouped = group_artifact_indices(artifacts, remaining.drain(..));
        let mut ignored = Vec::new();
        with_logger(current.logger(), None, async {
            for group in grouped {
                let futs = group
                    .into_iter()
                    .map(|i| async move { (i, current.file(&artifacts[i]).await) });
                for (i, result) in join_all(futs).await {
                    routes.record(i, cache_index, result.as_ref().map(|_| ()));
                    let status = match result {
                        Ok(path) => {
                            transfers[i].path = Some(path);
                            Ok(())
                        }
                        Err(err) => {
                            if artifacts[i].optional
                                && (err.is_not_found()
                                    || err.is_forbidden()
                                    || matches!(err, ArtifactError::OfflineMiss { .. }))
                            {
                                ignored.push(i);
                            } else {
                                remaining.push(i);
                            }
                            Err(err)
                        }
                    };
                    transfers[i].attempts.push(TransferAttempt {
                        cache_index,
                        result: status,
                    });
                }
            }
        })
        .await;
        // Coursier retries required failures before optional misses.
        remaining.extend(ignored);
    }
    transfers
}
