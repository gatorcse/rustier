use std::collections::HashMap;
use std::sync::Arc;

use rustier_cache::ArtifactError;
use rustier_core::{
    Artifact, ArtifactSourceRef, Dependency, Module, Project, Publication, Resolution,
};
use rustier_versions::Version;

use super::{Attempt, BoundSource, Lookup, Observer, SourceMatch, bound_source};
use crate::{PublicationInfo, SelectedPublication};

#[derive(Clone)]
struct ObservedPublication {
    module: Module,
    version: Version,
    publication: Publication,
    source: SourceMatch,
    observer: Arc<Observer>,
}

pub(crate) fn route_publication(resolution: &Resolution, item: &mut SelectedPublication) {
    let Some((bound, project)) = bound_source(resolution, &item.info.dependency) else {
        return;
    };
    item.info.source = bound.select_publication(
        &item.info.dependency,
        project,
        &item.info.publication,
        &mut item.artifact,
    );
    item.denied = item.info.source.is_none();
    item.observer = bound.routing.observer.clone();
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
pub(crate) struct PublicationRoutes(HashMap<usize, Vec<ObservedPublication>>);

impl PublicationRoutes {
    pub(crate) fn observe(
        &mut self,
        index: usize,
        info: &PublicationInfo,
        observer: &Arc<Observer>,
    ) {
        let Some(source) = &info.source else { return };
        let entries = self.0.entry(index).or_default();
        if entries.iter().any(|e| {
            Arc::ptr_eq(&e.observer, observer)
                && e.module == info.dependency.module
                && e.version == info.version
                && e.publication == info.publication
                && e.source == *source
        }) {
            return;
        }
        entries.push(ObservedPublication {
            module: info.dependency.module.clone(),
            version: info.version.clone(),
            source: source.clone(),
            publication: info.publication.clone(),
            observer: observer.clone(),
        });
    }

    pub(crate) fn record(
        &self,
        index: usize,
        cache_index: usize,
        result: Result<(), &ArtifactError>,
    ) {
        if let Some(observers) = self.0.get(&index) {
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
