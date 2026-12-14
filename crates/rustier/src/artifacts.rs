use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::future::join_all;
use rustier_cache::FileCache;
use rustier_core::{
    Artifact, Classifier, Dependency, Publication, Resolution, Type, default_types,
};

#[cfg(feature = "blocking")]
use crate::blocking::block_on;
use crate::cache_ext::{Cache, with_logger};
use crate::error::FetchError;
use crate::routing::{PublicationPlan, PublicationRoutes};

pub type ExtraArtifactsFn =
    Arc<dyn Fn(&[(Dependency, Publication, Artifact)]) -> Vec<Artifact> + Send + Sync>;
pub type TransformArtifactsFn = Arc<
    dyn Fn(Vec<(Dependency, Publication, Artifact)>) -> Vec<(Dependency, Publication, Artifact)>
        + Send
        + Sync,
>;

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

    #[must_use]
    pub fn add_extra_artifacts<F>(mut self, f: F) -> Self
    where
        F: Fn(&[(Dependency, Publication, Artifact)]) -> Vec<Artifact> + Send + Sync + 'static,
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
        F: Fn(Vec<(Dependency, Publication, Artifact)>) -> Vec<(Dependency, Publication, Artifact)>
            + Send
            + Sync
            + 'static,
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

    /// Computes `(Dependency, Publication, Artifact)` triples for a single [`Resolution`].
    #[must_use]
    pub fn resolution_artifacts(
        resolution: &Resolution,
        classifiers: &BTreeSet<Classifier>,
        main_artifacts: MainArtifacts,
        artifact_types: Option<&BTreeSet<Type>>,
        classpath_order: bool,
    ) -> Vec<(Dependency, Publication, Artifact)> {
        let main0 = main_artifacts.resolve(!classifiers.is_empty());
        let types0 = artifact_types
            .cloned()
            .unwrap_or_else(|| Self::default_types(classifiers, main_artifacts));

        let mut combined = if main0 {
            resolution.dependency_artifacts(None, classpath_order)
        } else {
            Vec::new()
        };

        if !classifiers.is_empty() {
            let class_vec: Vec<Classifier> = classifiers.iter().cloned().collect();
            combined.extend(resolution.dependency_artifacts(Some(&class_vec), classpath_order));
        }

        for (dep, pub0, _) in &mut combined {
            dep.publication.classifier = pub0.classifier.clone();
        }

        if types0.contains(&Type::all()) {
            combined
        } else {
            combined
                .into_iter()
                .filter(|(_, pub0, _)| types0.contains(&pub0.ty))
                .collect()
        }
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
        let mut plan = PublicationPlan::default();
        let routed = PublicationPlan::needed(resolutions);
        for resolution in resolutions {
            let mut selected = Self::resolution_artifacts(
                resolution,
                &self.classifiers,
                self.main_artifacts,
                self.artifact_types.as_ref(),
                self.classpath_order,
            );
            if routed {
                plan.select(resolution, &mut selected)?;
            }
            items.extend(selected);
        }

        for transform in &self.transform_artifacts {
            items = transform(items);
        }

        let routes = plan.finish(&items);
        let mut by_artifact: HashMap<Artifact, Vec<(Dependency, Publication)>> = HashMap::new();
        for (dep, pub0, art) in &items {
            let list = by_artifact.entry(art.clone()).or_default();
            let pair = (dep.clone(), pub0.clone());
            if !list.contains(&pair) {
                list.push(pair);
            }
        }

        let mut all_artifacts: Vec<Artifact> = Vec::new();
        let mut seen = HashSet::new();
        for (_, _, art) in &items {
            if seen.insert(art.clone()) {
                all_artifacts.push(art.clone());
            }
        }
        for extra_fn in &self.extra_artifacts {
            for art in extra_fn(&items) {
                if seen.insert(art.clone()) {
                    all_artifacts.push(art);
                }
            }
        }

        let fetched =
            fetch_with_routes(&all_artifacts, &self.cache, &self.other_caches, &routes).await?;

        let mut full_detailed = Vec::new();
        let mut full_extra = Vec::new();
        for (art, file_opt) in fetched {
            match by_artifact.get(&art) {
                None => full_extra.push((art, file_opt)),
                Some(pairs) => {
                    for (dep, pub0) in pairs {
                        full_detailed.push((
                            dep.clone(),
                            pub0.clone(),
                            art.clone(),
                            file_opt.clone(),
                        ));
                    }
                }
            }
        }

        Ok(ArtifactsResult {
            full_detailed_artifacts: full_detailed,
            full_extra_artifacts: full_extra,
        })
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

/// Downloads `artifacts` via `cache` with fallback to `other_caches`, preserving input order.
pub async fn fetch_artifacts(
    artifacts: &[Artifact],
    cache: &dyn Cache,
    other_caches: &[Arc<dyn Cache>],
) -> Result<Vec<(Artifact, Option<PathBuf>)>, FetchError> {
    fetch_with_routes(
        artifacts,
        cache,
        other_caches,
        &PublicationRoutes::default(),
    )
    .await
}

async fn fetch_with_routes(
    artifacts: &[Artifact],
    cache: &dyn Cache,
    other_caches: &[Arc<dyn Cache>],
    routes: &PublicationRoutes,
) -> Result<Vec<(Artifact, Option<PathBuf>)>, FetchError> {
    if artifacts.is_empty() {
        return Ok(Vec::new());
    }

    let mut caches: Vec<&dyn Cache> = Vec::with_capacity(1 + other_caches.len());
    caches.push(cache);
    for c in other_caches {
        caches.push(&**c);
    }

    let mut remaining: Vec<usize> = (0..artifacts.len()).collect();
    let mut paths = vec![None; artifacts.len()];

    for (idx, current_cache) in caches.iter().enumerate() {
        let is_last = idx + 1 == caches.len();
        let grouped = group_artifact_indices(artifacts, remaining.drain(..));
        let mut errors = Vec::new();
        let mut ignored = Vec::new();
        with_logger(current_cache.logger(), None, async {
            for group in grouped {
                let futs = group
                    .into_iter()
                    .map(|i| async move { (i, current_cache.file(&artifacts[i]).await) });
                for (i, result) in join_all(futs).await {
                    routes.record(&artifacts[i], idx, result.as_ref().map(|_| ()));
                    match result {
                        Ok(path) => paths[i] = Some(path),
                        Err(err)
                            if artifacts[i].optional
                                && (err.is_not_found() || err.is_forbidden()) =>
                        {
                            ignored.push(i);
                        }
                        Err(err) if is_last => errors.push((artifacts[i].clone(), err)),
                        Err(_) => remaining.push(i),
                    }
                }
            }
        })
        .await;

        if !errors.is_empty() {
            return Err(FetchError::DownloadingArtifacts { errors });
        }
        // As before, fallback caches see required failures before optional misses.
        remaining.extend(ignored);
        if remaining.is_empty() {
            break;
        }
    }

    Ok(artifacts.iter().cloned().zip(paths).collect())
}

/// Detailed result returned by [`Artifacts::run`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ArtifactsResult {
    full_detailed_artifacts: Vec<(Dependency, Publication, Artifact, Option<PathBuf>)>,
    full_extra_artifacts: Vec<(Artifact, Option<PathBuf>)>,
}

impl ArtifactsResult {
    /// Selected publications, including those with no file.
    #[must_use]
    pub fn full_detailed_artifacts(
        &self,
    ) -> &[(Dependency, Publication, Artifact, Option<PathBuf>)] {
        &self.full_detailed_artifacts
    }

    /// Extra artifacts, including those with no file.
    #[must_use]
    pub fn full_extra_artifacts(&self) -> &[(Artifact, Option<PathBuf>)] {
        &self.full_extra_artifacts
    }

    #[must_use]
    pub fn full_artifacts(&self) -> Vec<(Artifact, Option<PathBuf>)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (_, _, art, path_opt) in &self.full_detailed_artifacts {
            let item = (art.clone(), path_opt.clone());
            if seen.insert(item.clone()) {
                out.push(item);
            }
        }
        for item in &self.full_extra_artifacts {
            if seen.insert(item.clone()) {
                out.push(item.clone());
            }
        }
        out
    }

    #[must_use]
    pub fn artifacts(&self) -> Vec<(Artifact, PathBuf)> {
        self.full_artifacts()
            .into_iter()
            .filter_map(|(a, p)| p.map(|path| (a, path)))
            .collect()
    }

    #[must_use]
    pub fn detailed_artifacts(&self) -> Vec<(Dependency, Publication, Artifact, PathBuf)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (dep, pub0, art, path_opt) in &self.full_detailed_artifacts {
            if let Some(path) = path_opt {
                let item = (dep.clone(), pub0.clone(), art.clone(), path.clone());
                if seen.insert(item.clone()) {
                    out.push(item);
                }
            }
        }
        out
    }

    #[must_use]
    pub fn extra_artifacts(&self) -> Vec<(Artifact, PathBuf)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (art, path_opt) in &self.full_extra_artifacts {
            if let Some(path) = path_opt {
                let item = (art.clone(), path.clone());
                if seen.insert(item.clone()) {
                    out.push(item);
                }
            }
        }
        out
    }

    /// Borrow each downloaded path once, in order of first appearance.
    pub fn file_paths(&self) -> impl Iterator<Item = &Path> {
        let mut seen = HashSet::new();
        self.full_detailed_artifacts
            .iter()
            .filter_map(|item| item.3.as_deref())
            .chain(
                self.full_extra_artifacts
                    .iter()
                    .filter_map(|item| item.1.as_deref()),
            )
            .filter(move |path| seen.insert(*path))
    }

    /// Take each downloaded path once, in order of first appearance.
    #[must_use]
    pub fn into_files(self) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        self.full_detailed_artifacts
            .into_iter()
            .filter_map(|item| item.3)
            .chain(
                self.full_extra_artifacts
                    .into_iter()
                    .filter_map(|item| item.1),
            )
            .filter(|path| seen.insert(path.clone()))
            .collect()
    }
}
