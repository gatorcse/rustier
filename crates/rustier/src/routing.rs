//! Per-request repository selection and logical source attribution.
//!
//! A project lookup covers its POM and any version or snapshot metadata needed to
//! locate it. Each parent, BOM and transitive module gets its own lookup. The
//! selected source supplies its publications unless explicitly rerouted. An
//! explicit publication list picks the first source that can derive the requested
//! publication. Network failure handling still belongs to the configured caches.
//! Denied optional publications are omitted. Denied required ones fail the fetch.
//!
//! Artifact transforms receive only eligible publications. A transform may edit
//! the artifact and keep attribution when its dependency and publication identify
//! one origin. An ambiguous rewrite has no automatic attribution.
//! Caller-added artifacts and low-level downloads have no logical origin.
//!
//! ```no_run
//! use rustier::{MavenRepository, Resolver};
//! use rustier::routing::{RepositoryRouting, Selection, SourceId};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let routes = RepositoryRouting::new([
//!     (SourceId::new("public"), MavenRepository::central()),
//!     (SourceId::new("company"), MavenRepository::new("https://repo.example/maven")),
//! ])?.with_selector(|module, _| {
//!     if module.organization.as_str() == "org.example" {
//!         Selection::only([SourceId::new("company")])
//!     } else {
//!         Selection::only([SourceId::new("public")])
//!     }
//! });
//! let graph = Resolver::new().with_routing(routes)
//!     .resolve(["org.example:app:1".parse()?]).run().await?.into_resolution();
//! # Ok(())
//! # }
//! ```

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use rustier_cache::ArtifactError;
use rustier_core::{
    Artifact, ArtifactFetch, ArtifactSource, ArtifactSourceKey, ArtifactSourceRef, BoxFuture,
    Classifier, Dependency, FetchedVersions, Module, Project, Publication, Repository,
    RepositoryError, Resolution, Versions as ModuleVersions,
};
use rustier_versions::{Version, VersionConstraint};

use crate::Mirror;
use crate::repositories::IntoRepository;

mod publication;
pub(crate) use publication::{PublicationPlan, PublicationRoutes};

/// Caller-supplied logical name, independent of URL, credentials and mirror settings.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SourceId(Arc<str>);

impl SourceId {
    #[must_use]
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self(name.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The operation being routed. A project lookup includes its nested metadata requests.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Lookup<'a> {
    Project(&'a VersionConstraint),
    Versions,
    Publication {
        version: &'a Version,
        publication: &'a Publication,
    },
}

/// An ordered set of allowed IDs. Unknown and repeated IDs are ignored.
/// A hint only affects attribution within a group of eligible, equivalent sources.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    only: Option<Vec<SourceId>>,
    hint: Option<SourceId>,
}

impl Selection {
    /// Use catalog order for metadata and the winning project source for publications.
    #[must_use]
    pub fn all() -> Self {
        Self::default()
    }

    /// Restrict this lookup to the given IDs in order. An empty list denies the lookup.
    #[must_use]
    pub fn only(ids: impl IntoIterator<Item = SourceId>) -> Self {
        Self {
            only: Some(ids.into_iter().collect()),
            hint: None,
        }
    }

    #[must_use]
    pub fn with_hint(mut self, hint: SourceId) -> Self {
        self.hint = Some(hint);
        self
    }
}

/// The source receiving credit and all its eligible aliases in policy order.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub struct SourceMatch {
    pub id: SourceId,
    pub aliases: Vec<SourceId>,
}

/// Outcome of an actual routed operation, including failed lookups preceding a success.
/// Concurrent lookups can finish in any order. The project success identifies the winner.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Attempt {
    Project {
        module: Module,
        constraint: VersionConstraint,
        source: SourceMatch,
        /// Zero-based policy pass, or `None` when the cache controls its own passes.
        pass: Option<usize>,
        result: Result<Version, RepositoryError>,
    },
    Versions {
        module: Module,
        source: SourceMatch,
        /// The pinned policy pass if the listing runs under a single pass.
        pass: Option<usize>,
        result: Result<ModuleVersions, RepositoryError>,
    },
    Publication {
        module: Module,
        version: Version,
        publication: Publication,
        source: SourceMatch,
        cache_index: usize,
        result: Result<(), ArtifactError>,
    },
}

/// Invalid catalog entry. IDs must be unique and non-blank.
#[derive(Debug, thiserror::Error)]
#[error("invalid or duplicate logical repository ID {0:?}")]
pub struct InvalidSourceId(pub SourceId);

type Selector = dyn Fn(&Module, Lookup<'_>) -> Selection + Send + Sync;
type Observer = dyn Fn(Attempt) + Send + Sync;

/// A named repository catalog with request-local policy. Clones share immutable
/// configuration. Attach a separate observer to each request for isolated traces.
#[derive(Clone)]
pub struct RepositoryRouting {
    sources: Arc<[(SourceId, Arc<dyn Repository>)]>,
    selector: Arc<Selector>,
    observer: Option<Arc<Observer>>,
}

impl fmt::Debug for RepositoryRouting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.sources.iter().map(|(id, _)| id))
            .finish()
    }
}

impl RepositoryRouting {
    /// Build a catalog with default ordering and no observer.
    pub fn new(
        sources: impl IntoIterator<Item = (SourceId, impl IntoRepository)>,
    ) -> Result<Self, InvalidSourceId> {
        let sources: Vec<_> = sources
            .into_iter()
            .map(|(id, repo)| (id, repo.into_repository()))
            .collect();
        let mut seen = HashSet::new();
        for (id, _) in &sources {
            if id.as_str().trim().is_empty() || !seen.insert(id) {
                return Err(InvalidSourceId(id.clone()));
            }
        }
        Ok(Self {
            sources: sources.into(),
            selector: Arc::new(|_, _| Selection::all()),
            observer: None,
        })
    }

    /// Select sources by module and operation before doing I/O.
    #[must_use]
    pub fn with_selector(
        mut self,
        selector: impl Fn(&Module, Lookup<'_>) -> Selection + Send + Sync + 'static,
    ) -> Self {
        self.selector = Arc::new(selector);
        self
    }

    /// Receive typed outcomes, including partial failures and cache passes.
    #[must_use]
    pub fn with_observer(mut self, observer: impl Fn(Attempt) + Send + Sync + 'static) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    pub(crate) fn mirrored(&self, mirrors: &[Mirror]) -> Self {
        let sources = self
            .sources
            .iter()
            .map(|(id, repo)| {
                let dest = mirrors
                    .iter()
                    .find_map(|m| m.matches(&**repo))
                    .unwrap_or_else(|| repo.clone());
                (id.clone(), dest)
            })
            .collect();
        Self {
            sources,
            ..self.clone()
        }
    }

    fn groups(&self, selection: Selection) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        let mut seen = HashMap::new();
        let mut append = |(id, repo): &(SourceId, Arc<dyn Repository>)| {
            let index = *seen
                .entry(ArtifactSourceRef(repo.clone()))
                .or_insert_with(|| {
                    groups.push(Group {
                        repo: repo.clone(),
                        source: SourceMatch {
                            id: id.clone(),
                            aliases: Vec::new(),
                        },
                    });
                    groups.len() - 1
                });
            let source = &mut groups[index].source;
            if selection.hint.as_ref() == Some(id) {
                source.id = id.clone();
            }
            if !source.aliases.contains(id) {
                source.aliases.push(id.clone());
            }
        };
        if let Some(ids) = &selection.only {
            for id in ids {
                if let Some(pair) = self.sources.iter().find(|(name, _)| name == id) {
                    append(pair);
                }
            }
        } else {
            self.sources.iter().for_each(append);
        }
        groups
    }

    pub(crate) fn repositories(
        &self,
        module: &Module,
        lookup: Lookup<'_>,
    ) -> Vec<Arc<dyn Repository>> {
        self.groups((self.selector)(module, lookup))
            .into_iter()
            .map(|group| {
                Arc::new(RoutedRepository {
                    routing: self.clone(),
                    group,
                }) as Arc<dyn Repository>
            })
            .collect()
    }
}

struct Group {
    repo: Arc<dyn Repository>,
    source: SourceMatch,
}

struct RoutedRepository {
    routing: RepositoryRouting,
    group: Group,
}

impl fmt::Debug for RoutedRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.group.source.fmt(f)
    }
}

impl ArtifactSource for RoutedRepository {
    fn source_key(&self) -> Option<ArtifactSourceKey<'_>> {
        self.group.repo.source_key()
    }

    fn repr(&self) -> String {
        self.group.source.id.as_str().to_owned()
    }

    fn artifacts(
        &self,
        dependency: &Dependency,
        project: &Project,
        classifiers: Option<&[Classifier]>,
    ) -> Vec<(Publication, Artifact)> {
        self.group.repo.artifacts(dependency, project, classifiers)
    }
}

type Found = Result<(ArtifactSourceRef, Project), RepositoryError>;

impl RoutedRepository {
    fn record(
        &self,
        module: &Module,
        constraint: &VersionConstraint,
        pass: Option<usize>,
        found: Found,
    ) -> Found {
        if let Some(observer) = &self.routing.observer {
            observer(Attempt::Project {
                module: module.clone(),
                constraint: constraint.clone(),
                source: self.group.source.clone(),
                pass,
                result: found
                    .as_ref()
                    .map(|(_, p)| p.actual_version_or_version().clone())
                    .map_err(Clone::clone),
            });
        }
        found.map(|(source, project)| {
            let bound = BoundSource {
                key: BoundKey {
                    inner: source,
                    group: self.group.source.clone(),
                    physical: ArtifactSourceRef(self.group.repo.clone()),
                },
                routing: self.routing.clone(),
            };
            (ArtifactSourceRef::new(bound), project)
        })
    }
}

impl Repository for RoutedRepository {
    fn as_maven(&self) -> Option<&rustier_core::MavenRepository> {
        self.group.repo.as_maven()
    }

    fn find<'a>(
        &'a self,
        module: &'a Module,
        version: &'a Version,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Found> {
        Box::pin(async move {
            let result = self.group.repo.find(module, version, fetch).await;
            self.record(
                module,
                &VersionConstraint::from_version(version.clone()),
                fetch.current_pass(),
                result,
            )
        })
    }

    fn find_from_version_constraint<'a>(
        &'a self,
        module: &'a Module,
        constraint: &'a VersionConstraint,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Found> {
        Box::pin(async move {
            let result = self
                .group
                .repo
                .find_from_version_constraint(module, constraint, fetch)
                .await;
            self.record(module, constraint, fetch.current_pass(), result)
        })
    }

    fn fetch_versions<'a>(
        &'a self,
        module: &'a Module,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<FetchedVersions, RepositoryError>> {
        Box::pin(async move {
            let result = self.group.repo.fetch_versions(module, fetch).await;
            if let Some(observer) = &self.routing.observer {
                observer(Attempt::Versions {
                    pass: fetch.current_pass(),
                    module: module.clone(),
                    source: self.group.source.clone(),
                    result: result
                        .as_ref()
                        .map(|v| v.versions.clone())
                        .map_err(Clone::clone),
                });
            }
            result
        })
    }
}

#[derive(Eq, PartialEq, Hash)]
struct BoundKey {
    inner: ArtifactSourceRef,
    physical: ArtifactSourceRef,
    group: SourceMatch,
}

struct BoundSource {
    key: BoundKey,
    routing: RepositoryRouting,
}

impl fmt::Debug for BoundSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.key.group.fmt(f)
    }
}

impl ArtifactSource for BoundSource {
    fn repr(&self) -> String {
        self.key.group.id.as_str().to_owned()
    }

    fn source_key(&self) -> Option<ArtifactSourceKey<'_>> {
        Some(ArtifactSourceKey::new(&self.key))
    }

    fn context(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        Some(self)
    }

    fn artifacts(
        &self,
        dependency: &Dependency,
        project: &Project,
        classifiers: Option<&[Classifier]>,
    ) -> Vec<(Publication, Artifact)> {
        self.key.inner.artifacts(dependency, project, classifiers)
    }
}

fn bound_source<'a>(
    resolution: &'a Resolution,
    dep: &Dependency,
) -> Option<(&'a BoundSource, &'a Project)> {
    let (source, project) = resolution
        .project_cache()
        .get(&dep.module_version_constraint())?;
    Some((source.context()?.downcast_ref()?, project))
}

/// Logical origin of a resolved dependency. Use a dependency from the completed graph.
#[must_use]
pub fn source_for<'a>(resolution: &'a Resolution, dep: &Dependency) -> Option<&'a SourceMatch> {
    bound_source(resolution, dep).map(|(bound, _)| &bound.key.group)
}

pub(crate) type Repositories = Vec<Arc<dyn Repository>>;

/// Resolve mirrors once per operation, preserving logical aliases until policy runs.
#[derive(Clone)]
pub(crate) enum Prepared {
    Default(Repositories),
    Routed(RepositoryRouting),
}

impl Prepared {
    pub(crate) fn new(
        repositories: &[Arc<dyn Repository>],
        mirrors: &[Mirror],
        routing: Option<&RepositoryRouting>,
    ) -> Self {
        match routing {
            Some(routes) => Self::Routed(routes.mirrored(mirrors)),
            None => Self::Default(Mirror::replace(repositories, mirrors)),
        }
    }

    pub(crate) fn select(
        &self,
        module: &Module,
        lookup: Lookup<'_>,
    ) -> Result<Repositories, RepositoryError> {
        match self {
            Self::Default(repos) => Ok(repos.clone()),
            Self::Routed(routes) => {
                let repos = routes.repositories(module, lookup);
                if repos.is_empty() {
                    return Err(RepositoryError::Other(format!(
                        "routing policy selected no eligible repository for {}",
                        module.repr()
                    )));
                }
                Ok(repos)
            }
        }
    }

    pub(crate) fn candidates(self) -> Repositories {
        match self {
            Self::Default(repos) => repos,
            Self::Routed(routes) => routes
                .groups(Selection::all())
                .into_iter()
                .map(|g| g.repo)
                .collect(),
        }
    }
}
