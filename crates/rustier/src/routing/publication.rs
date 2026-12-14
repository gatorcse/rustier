use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rustier_cache::ArtifactError;
use rustier_core::{
    Artifact, ArtifactSourceRef, Dependency, Module, Project, Publication, Resolution,
};
use rustier_versions::Version;

use super::{Attempt, BoundSource, Lookup, Observer, SourceMatch, bound_source};
use crate::FetchError;

#[derive(Clone)]
struct ObservedPublication {
    module: Module,
    version: Version,
    publication: Publication,
    source: SourceMatch,
    observer: Arc<Observer>,
}

type PublicationItem = (Dependency, Publication, Artifact);

struct PlannedPublication {
    original: Artifact,
    observation: ObservedPublication,
}

/// Keep the logical identity until caller transforms finish. A transform can
/// remove a publication or edit an artifact without changing its identity.
#[derive(Default)]
pub(crate) struct PublicationPlan(HashMap<(Dependency, Publication), Vec<PlannedPublication>>);

impl PublicationPlan {
    pub(crate) fn needed(resolutions: &[Resolution]) -> bool {
        resolutions.iter().any(|r| {
            r.project_cache().values().any(|(s, _)| {
                s.context()
                    .is_some_and(|context| context.is::<BoundSource>())
            })
        })
    }

    pub(crate) fn select(
        &mut self,
        resolution: &Resolution,
        items: &mut Vec<PublicationItem>,
    ) -> Result<(), FetchError> {
        // A denied artifact must never reach a transform, which could change
        // the identity that the selector used to deny it.
        let mut error = None;
        items.retain_mut(|(dep, publication, artifact)| {
            let Some((bound, project)) = bound_source(resolution, dep) else {
                return true;
            };
            let Some(source) = bound.select_publication(dep, project, publication, artifact) else {
                if !artifact.optional && error.is_none() {
                    error = Some(FetchError::NoEligibleSource {
                        module: Box::new(dep.module.clone()),
                        publication: Box::new(publication.clone()),
                    });
                }
                return false;
            };
            if let Some(observer) = &bound.routing.observer {
                let observation = ObservedPublication {
                    module: dep.module.clone(),
                    version: project.actual_version_or_version().clone(),
                    publication: publication.clone(),
                    source,
                    observer: observer.clone(),
                };
                self.0
                    .entry((dep.clone(), publication.clone()))
                    .or_default()
                    .push(PlannedPublication {
                        original: artifact.clone(),
                        observation,
                    });
            }
            true
        });
        error.map_or(Ok(()), Err)
    }

    pub(crate) fn finish(self, items: &[PublicationItem]) -> PublicationRoutes {
        let mut routes = PublicationRoutes::default();
        if self.0.is_empty() {
            return routes;
        }
        let mut seen = HashSet::new();
        for item @ (dep, publication, artifact) in items {
            if !seen.insert(item) {
                continue;
            }
            let Some(plans) = self.0.get(&(dep.clone(), publication.clone())) else {
                continue;
            };
            // A transform may duplicate an item or edit its artifact. Do not
            // guess the origin of a rewritten transfer when multiple sources match.
            for plan in plans {
                if plans.len() == 1 || &plan.original == artifact {
                    routes
                        .0
                        .entry(artifact.clone())
                        .or_default()
                        .push(plan.observation.clone());
                }
            }
        }
        routes
    }
}

impl BoundSource {
    fn select_publication(
        &self,
        dep: &Dependency,
        project: &Project,
        publication: &Publication,
        artifact: &mut Artifact,
    ) -> Option<SourceMatch> {
        let selection = (self.routing.selector)(
            &dep.module,
            Lookup::Publication {
                version: project.actual_version_or_version(),
                publication,
            },
        );
        if selection.only.is_some() {
            // Use repository derivation for re-routing, including snapshot filenames,
            // authentication, checksums and publication optionality.
            let (source, replacement) =
                self.routing
                    .groups(selection)
                    .into_iter()
                    .find_map(|group| {
                        if ArtifactSourceRef(group.repo.clone()) == self.key.physical {
                            return Some((group.source, artifact.clone()));
                        }
                        let classifiers = (!publication.classifier.is_empty())
                            .then_some(std::slice::from_ref(&publication.classifier));
                        let mut dependency = dep.clone();
                        dependency.publication = publication.clone();
                        group
                            .repo
                            .artifacts(&dependency, project, classifiers)
                            .into_iter()
                            .find(|(p, _)| p == publication)
                            .map(|(_, a)| (group.source, a))
                    })?;
            *artifact = Artifact {
                optional: artifact.optional,
                ..replacement
            };
            Some(source)
        } else {
            let mut origin = self.key.group.clone();
            if let Some(hint) = selection.hint
                && origin.aliases.contains(&hint)
            {
                origin.id = hint;
            }
            Some(origin)
        }
    }
}

#[derive(Default)]
pub(crate) struct PublicationRoutes(HashMap<Artifact, Vec<ObservedPublication>>);

impl PublicationRoutes {
    pub(crate) fn record(
        &self,
        artifact: &Artifact,
        cache_index: usize,
        result: Result<(), &ArtifactError>,
    ) {
        if let Some(observers) = self.0.get(artifact) {
            for entry in observers {
                (entry.observer)(Attempt::Publication {
                    module: entry.module.clone(),
                    version: entry.version.clone(),
                    publication: entry.publication.clone(),
                    source: entry.source.clone(),
                    cache_index,
                    result: result.map_err(Clone::clone),
                });
            }
        }
    }
}
