#[cfg(any(test, feature = "test-util"))]
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use rustier_versions::{Latest, Version, VersionConstraint};

use crate::definitions::{Artifact, Classifier, Module, Project, Publication};
use crate::dependency::Dependency;
use crate::error::RepositoryError;
use crate::versions::{FetchedVersions, Versions};

/// Boxed future used by sans-IO [`Repository`] and [`ArtifactFetch`] traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Drives an immediately-ready sans-IO future to completion.
///
/// # Panics
/// Panics if `future` yields [`Poll::Pending`], since sans-IO synchronous
/// drivers must use [`SyncArtifactFetch`] or a real async executor.
pub(crate) fn block_on_ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("sans-IO block_on_ready received Poll::Pending"),
    }
}

/// Source capable of deriving downloadable [`Artifact`]s for resolved projects.
pub trait ArtifactSource: fmt::Debug + Send + Sync {
    /// Human-readable representation used for equality and diagnostics.
    fn repr(&self) -> String;

    /// Returns publications and artifacts for `dependency` / `project`.
    fn artifacts(
        &self,
        dependency: &Dependency,
        project: &Project,
        override_classifiers: Option<&[Classifier]>,
    ) -> Vec<(Publication, Artifact)>;
}

/// Shared handle to an [`ArtifactSource`] supporting value equality via `repr()`.
#[derive(Clone, Debug)]
pub struct ArtifactSourceRef(pub Arc<dyn ArtifactSource>);

impl ArtifactSourceRef {
    #[must_use]
    pub fn new<S: ArtifactSource + 'static>(source: S) -> Self {
        Self(Arc::new(source))
    }
}

impl Deref for ArtifactSourceRef {
    type Target = dyn ArtifactSource;

    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

impl PartialEq for ArtifactSourceRef {
    fn eq(&self, other: &Self) -> bool {
        self.0.repr() == other.0.repr()
    }
}

impl Eq for ArtifactSourceRef {}

impl std::hash::Hash for ArtifactSourceRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.repr().hash(state);
    }
}

impl From<Arc<dyn ArtifactSource>> for ArtifactSourceRef {
    fn from(value: Arc<dyn ArtifactSource>) -> Self {
        Self(value)
    }
}

/// Abstract text fetcher used by [`Repository`] and [`ResolutionProcess`](crate::ResolutionProcess).
pub trait ArtifactFetch: Send + Sync {
    /// Fetches textual metadata (POM, `maven-metadata.xml`, directory listing) for `artifact`.
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>>;

    /// Returns the number of sequential fetch passes (such as cache policy tiers) to try
    /// across repositories before failing.
    fn fetch_passes(&self) -> usize {
        1
    }

    /// Fetches `artifact` using the specific 0-based `pass` index.
    ///
    /// Fetchers that do not distinguish passes fall back to [`ArtifactFetch::fetch`].
    fn fetch_pass<'a>(
        &'a self,
        pass: usize,
        artifact: Artifact,
    ) -> BoxFuture<'a, Result<String, RepositoryError>> {
        let _ = pass;
        self.fetch(artifact)
    }
}

/// Synchronous [`ArtifactFetch`] adapter wrapping a closure.
pub struct SyncArtifactFetch<F>(pub F);

impl<F: Clone> Clone for SyncArtifactFetch<F> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<F> fmt::Debug for SyncArtifactFetch<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SyncArtifactFetch")
            .field(&"<closure>")
            .finish()
    }
}

impl<F> ArtifactFetch for SyncArtifactFetch<F>
where
    F: Fn(Artifact) -> Result<String, RepositoryError> + Send + Sync,
{
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(std::future::ready((self.0)(artifact)))
    }
}

/// Abstract dependency metadata repository.
pub trait Repository: ArtifactSource {
    /// Returns `Some(self)` if this repository is a [`MavenRepository`](crate::maven::MavenRepository).
    fn as_maven(&self) -> Option<&crate::maven::MavenRepository> {
        None
    }

    /// Looks up exact `(module, version)`.
    fn find<'a>(
        &'a self,
        module: &'a Module,
        version: &'a Version,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<(ArtifactSourceRef, Project), RepositoryError>>;

    /// Lists available versions for `module`.
    fn fetch_versions<'a>(
        &'a self,
        _module: &'a Module,
        _fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<FetchedVersions, RepositoryError>> {
        Box::pin(std::future::ready(Ok(FetchedVersions {
            versions: Versions::empty(),
            url: String::new(),
        })))
    }

    /// Resolves a [`VersionConstraint`] (preferred version, `latest.*`, or version interval).
    fn find_from_version_constraint<'a>(
        &'a self,
        module: &'a Module,
        constraint: &'a VersionConstraint,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<(ArtifactSourceRef, Project), RepositoryError>> {
        Box::pin(async move {
            if let Some(latest) = constraint.latest() {
                return from_latest(self, module, constraint, latest, fetch).await;
            }
            if let Some(preferred) = constraint.preferred() {
                return self.find(module, preferred, fetch).await;
            }
            from_interval(self, module, constraint, fetch).await
        })
    }
}

async fn from_latest<R: Repository + ?Sized>(
    repo: &R,
    module: &Module,
    constraint: &VersionConstraint,
    latest: Latest,
    fetch: &dyn ArtifactFetch,
) -> Result<(ArtifactSourceRef, Project), RepositoryError> {
    let fetched = repo.fetch_versions(module, fetch).await?;
    let candidate = fetched
        .versions
        .latest_for(latest)
        .filter(|v| constraint.interval().contains(v));
    match candidate {
        Some(ver) => repo.find(module, &ver, fetch).await,
        None => Err(RepositoryError::NotFound(format!(
            "No version for {} available in {}",
            latest.as_str(),
            constraint.interval().repr()
        ))),
    }
}

async fn from_interval<R: Repository + ?Sized>(
    repo: &R,
    module: &Module,
    constraint: &VersionConstraint,
    fetch: &dyn ArtifactFetch,
) -> Result<(ArtifactSourceRef, Project), RepositoryError> {
    let fetched = repo.fetch_versions(module, fetch).await?;
    let candidates = fetched
        .versions
        .candidates_in_interval(constraint.interval());
    if candidates.is_empty() {
        return Err(RepositoryError::NotFound(format!(
            "No version available in {}",
            constraint.interval().repr()
        )));
    }

    let mut last_err = None;
    let mut messages = Vec::with_capacity(candidates.len());
    for version in candidates {
        match repo.find(module, &version, fetch).await {
            Ok(found) => return Ok(found),
            Err(err) => {
                messages.push(err.to_string());
                last_err = Some(err);
            }
        }
    }
    if messages.len() == 1
        && let Some(err) = last_err
    {
        Err(err)
    } else {
        Err(RepositoryError::Other(messages.join("\n")))
    }
}

/// In-memory repository mapping `(Module, VersionConstraint)` to [`Project`]s for unit tests.
#[cfg(any(test, feature = "test-util"))]
#[derive(Clone, Debug)]
pub struct TestRepository {
    projects: Arc<HashMap<(Module, VersionConstraint), Project>>,
    versions_by_module: Arc<HashMap<Module, Vec<Version>>>,
    name: String,
}

#[cfg(any(test, feature = "test-util"))]
impl TestRepository {
    /// Creates a [`TestRepository`] from a map of `(Module, VersionConstraint) -> Project`.
    #[must_use]
    pub fn new(projects: HashMap<(Module, VersionConstraint), Project>) -> Self {
        Self::with_name("test-repository", projects)
    }

    /// Creates a named [`TestRepository`].
    #[must_use]
    pub fn with_name(
        name: impl Into<String>,
        projects: HashMap<(Module, VersionConstraint), Project>,
    ) -> Self {
        let mut grouped: BTreeMap<Module, Vec<Version>> = BTreeMap::new();
        for (module, constraint) in projects.keys() {
            if let Some(pref) = constraint.preferred() {
                grouped
                    .entry(module.clone())
                    .or_default()
                    .push(pref.clone());
            }
        }
        let mut versions_by_module = HashMap::with_capacity(grouped.len());
        for (module, mut vers) in grouped {
            vers.sort();
            vers.dedup();
            versions_by_module.insert(module, vers);
        }
        Self {
            projects: Arc::new(projects),
            versions_by_module: Arc::new(versions_by_module),
            name: name.into(),
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl ArtifactSource for TestRepository {
    fn repr(&self) -> String {
        self.name.clone()
    }

    fn artifacts(
        &self,
        _dependency: &Dependency,
        _project: &Project,
        _override_classifiers: Option<&[Classifier]>,
    ) -> Vec<(Publication, Artifact)> {
        Vec::new()
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Repository for TestRepository {
    fn find<'a>(
        &'a self,
        module: &'a Module,
        version: &'a Version,
        _fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<(ArtifactSourceRef, Project), RepositoryError>> {
        let key = (
            module.clone(),
            VersionConstraint::from_version(version.clone()),
        );
        let res = self
            .projects
            .get(&key)
            .cloned()
            .map(|proj| (ArtifactSourceRef::new(self.clone()), proj))
            .ok_or_else(|| RepositoryError::NotFound("Not found".to_owned()));
        Box::pin(std::future::ready(res))
    }

    fn fetch_versions<'a>(
        &'a self,
        module: &'a Module,
        _fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<FetchedVersions, RepositoryError>> {
        let res = match self.versions_by_module.get(module) {
            Some(available) if !available.is_empty() => {
                let latest = available.last().expect("non-empty").clone();
                let versions = Versions {
                    latest: latest.clone(),
                    release: latest,
                    available: available.clone(),
                    last_updated: None,
                };
                Ok(FetchedVersions {
                    versions,
                    url: format!("test:{}", module.repr()),
                })
            }
            _ => Err(RepositoryError::NotFound(format!(
                "{} not found",
                module.repr()
            ))),
        };
        Box::pin(std::future::ready(res))
    }
}
