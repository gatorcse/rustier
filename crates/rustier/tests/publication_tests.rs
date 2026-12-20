//! Exercises only the public API, as a build tool or IDE would use it.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rustier::{
    Artifact, Artifacts, Cache, Classifier, Error, Extension, FileOutcome, MavenRepository,
    Omission, RepositoryError, Resolver, Sibling, Type,
    cache::ArtifactError,
    core::{ArtifactFetch, BoxFuture},
    routing::{Lookup, RepositoryRouting, Selection, SourceId},
};

#[derive(Clone, Default)]
struct Provider {
    metadata: Arc<Mutex<Vec<String>>>,
    files: Arc<Mutex<Vec<String>>>,
}

impl ArtifactFetch for Provider {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            self.metadata.lock().unwrap().push(artifact.url.clone());
            let path = artifact.url.strip_prefix("https://main/org/").unwrap();
            let (name,version)=match path {
                "a/1/a-1.pom"=>("a","1"),
                "a/2/a-2.pom"=>("a","2"),
                "b/1/b-1.pom"=>("b","1"),
                "snap/1-SNAPSHOT/maven-metadata.xml"=>return Ok(r#"<metadata><groupId>org</groupId><artifactId>snap</artifactId><version>1-SNAPSHOT</version>
                    <versioning><snapshot><timestamp>20261101.123456</timestamp><buildNumber>1</buildNumber></snapshot>
                    <snapshotVersions>
                        <snapshotVersion><extension>pom</extension><value>1-20261101.123456-1</value></snapshotVersion>
                        <snapshotVersion><extension>jar</extension><value>1-20261101.123456-1</value></snapshotVersion>
                        <snapshotVersion><classifier>linux</classifier><extension>zip</extension><value>1-20261102.123456-2</value></snapshotVersion>
                    </snapshotVersions></versioning></metadata>"#.into()),
                "snap/1-SNAPSHOT/snap-1-20261101.123456-1.pom"=>("snap","1-SNAPSHOT"),
                _=>return Err(RepositoryError::NotFound(artifact.url)),
            };
            Ok(format!(
                "<project><modelVersion>4.0.0</modelVersion><groupId>org</groupId><artifactId>{name}</artifactId><version>{version}</version><packaging>jar</packaging></project>"
            ))
        })
    }
}

impl Cache for Provider {
    fn file<'a>(&'a self, artifact: &'a Artifact) -> BoxFuture<'a, Result<PathBuf, ArtifactError>> {
        Box::pin(async move {
            let file = artifact.url.clone();
            self.files.lock().unwrap().push(file.clone());
            if file.ends_with("a-2-sources.jar") || file.ends_with("-missing.jar") {
                Err(ArtifactError::NotFound {
                    file,
                    permanent: Some(true),
                    http_status: Some(404),
                })
            } else if file.ends_with("b-1-sources.jar") {
                Err(ArtifactError::RequestTimeout {
                    url: file,
                    retry_after: None,
                })
            } else if file.ends_with("-denied.jar") {
                Err(ArtifactError::Forbidden { file })
            } else if file.ends_with("-unauthorized.jar") {
                Err(ArtifactError::Unauthorized { file, realm: None })
            } else {
                Ok(PathBuf::from(file))
            }
        })
    }
}

fn resolver(provider: Provider) -> Resolver<Provider> {
    let routes = RepositoryRouting::new([
        (SourceId::new("main"), MavenRepository::new("https://main")),
        (
            SourceId::new("native"),
            MavenRepository::new("https://native"),
        ),
    ])
    .unwrap()
    .with_selector(|_, lookup| match lookup {
        Lookup::Publication { publication, .. } if publication.classifier.as_str() == "linux" => {
            Selection::only([SourceId::new("native")])
        }
        Lookup::Publication { publication, .. } if publication.classifier.as_str() == "skip" => {
            Selection::only([])
        }
        _ => Selection::all(),
    });
    Resolver::with_cache(provider).with_routing(routes)
}

#[tokio::test]
async fn ide_sources_remember_only_a_real_absence_and_keep_successes() {
    let resolver = resolver(Provider::default());
    let mut graphs = Vec::new();
    for coord in ["org:a:1", "org:a:2", "org:b:1"] {
        graphs.push(
            resolver
                .resolve([coord.parse().unwrap()])
                .run()
                .await
                .unwrap()
                .into_resolution(),
        );
    }
    let error = Artifacts::with_cache(Provider::default())
        .with_resolutions(graphs)
        .add_classifier(Classifier::sources())
        .run()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("org:b:1"));
    assert!(error.to_string().contains("408"));
    let partial = error.partial();
    let records = partial.records();
    assert_eq!(records.len(), 3);
    let identities: Vec<_> = records
        .iter()
        .map(|r| {
            let info = r.selection.as_ref().unwrap();
            (info.dependency.module.name.as_str(), info.version.as_str())
        })
        .collect();
    assert_eq!(identities, [("a", "1"), ("a", "2"), ("b", "1")]);
    assert!(matches!(records[0].outcome, FileOutcome::Found(_)));
    assert!(matches!(
        records[1].outcome,
        FileOutcome::Absent(ArtifactError::NotFound { .. })
    ));
    assert!(matches!(
        records[2].outcome,
        FileOutcome::Failed(ArtifactError::RequestTimeout { .. })
    ));
    assert!(!records[1].is_failure());
    assert!(records[2].is_failure());
    assert_eq!(partial.file_paths().count(), 1);
}

fn jar(classifier: &str) -> Sibling {
    Sibling::new(Classifier::new(classifier), Type::jar(), Extension::jar())
}

#[tokio::test]
async fn native_siblings_are_explicit_ordered_and_preserve_partial_failures() {
    let provider = Provider::default();
    let error = resolver(provider.clone())
        .fetch(["org:a:1".parse().unwrap()])
        .add_siblings(|_| {
            ["denied", "missing", "skip", "unauthorized", "working"]
                .map(|c| jar(c).optional())
                .to_vec()
        })
        .run()
        .await
        .unwrap_err();
    let Error::Fetch(err) = error else {
        panic!("expected a transfer failure")
    };
    let partial = err.partial();
    let [main, denied, missing, skip, auth, working] = partial.records() else {
        panic!("missing record")
    };
    for r in [denied, missing, skip, auth, working] {
        assert_eq!(r.parent, Some(main.request));
        assert_ne!(r.request, main.request);
    }
    assert!(matches!(
        denied.outcome,
        FileOutcome::Omitted(Omission::Forbidden(ArtifactError::Forbidden { .. }))
    ));
    assert!(matches!(missing.outcome, FileOutcome::Absent(_)));
    assert!(matches!(
        skip.outcome,
        FileOutcome::Omitted(Omission::NoEligibleSource)
    ));
    assert!(skip.attempts.is_empty());
    assert!(matches!(
        auth.outcome,
        FileOutcome::Failed(ArtifactError::Unauthorized { .. })
    ));
    assert!(matches!(working.outcome, FileOutcome::Found(_)));
    assert_eq!(partial.file_paths().count(), 2);
    assert_eq!(provider.files.lock().unwrap().len(), 5);
    assert_eq!(provider.metadata.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn sharing_transfers_keeps_parent_links_for_siblings_and_extras() {
    let provider = Provider::default();
    let resolver = resolver(provider.clone());
    let graph = resolver
        .resolve(["org:a:1".parse().unwrap()])
        .run()
        .await
        .unwrap()
        .into_resolution();
    let result = Artifacts::with_cache(provider.clone())
        .with_resolutions([graph.clone(), graph])
        .add_siblings(|_| vec![jar("native")])
        .add_extra_artifacts(|items| items.iter().map(|p| p.extra(p.artifact.clone())).collect())
        .run()
        .await
        .unwrap();
    let [first, a, second, b, extra1, extra2] = result.records() else {
        panic!("missing associations")
    };
    assert_ne!(first.request, second.request);
    assert_eq!(a.parent, Some(first.request));
    assert_eq!(b.parent, Some(second.request));
    assert_eq!(extra1.parent, a.parent);
    assert_eq!(extra2.parent, b.parent);
    assert!(extra1.selection.is_none());
    assert_eq!(
        result.record(extra2.parent.unwrap()).unwrap().request,
        second.request
    );
    assert_eq!(provider.files.lock().unwrap().len(), 2);
    assert_eq!(result.downloaded().count(), 2);
    let borrowed: Vec<_> = result.file_paths().map(PathBuf::from).collect();
    assert_eq!(result.into_files(), borrowed);
}

#[tokio::test]
async fn snapshot_sibling_uses_its_own_timestamp_extension_and_route() {
    let provider = Provider::default();
    let result = resolver(provider.clone())
        .fetch(["org:snap:1-SNAPSHOT".parse().unwrap()])
        .add_siblings(|main| {
            assert_eq!(main.info.file_version.as_str(), "1-20261101.123456-1");
            vec![Sibling::new(
                Classifier::new("linux"),
                Type::new("native"),
                Extension::new("zip"),
            )]
        })
        .run()
        .await
        .unwrap();
    let [main, native] = result.artifacts().records() else {
        panic!("missing sibling")
    };
    assert_eq!(native.parent, Some(main.request));
    let info = native.selection.as_ref().unwrap();
    assert_eq!(info.source.as_ref().unwrap().id.as_str(), "native");
    assert_eq!(info.version.as_str(), "1-SNAPSHOT");
    assert_eq!(info.file_version.as_str(), "1-20261102.123456-2");
    assert_eq!(info.publication.ty.as_str(), "native");
    assert_eq!(
        native.artifact.as_ref().unwrap().url,
        "https://native/org/snap/1-SNAPSHOT/snap-1-20261102.123456-2-linux.zip"
    );
    assert_eq!(provider.files.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn normalized_sibling_and_policy_omission_keep_publication_order() {
    let resolver = resolver(Provider::default());
    let result = resolver
        .fetch(["org:a:1".parse().unwrap()])
        .add_classifiers(["aaa", "skip", "zzz"].map(Classifier::new))
        .all_artifact_types()
        .add_transform_artifacts(|mut items| {
            assert_eq!(items.len(), 2);
            items.remove(0);
            items
        })
        .add_siblings(|_| {
            vec![Sibling::new(
                Classifier::empty(),
                Type::test_jar(),
                Extension::empty(),
            )]
        })
        .run()
        .await
        .unwrap();
    let [omitted, parent, child] = result.artifacts().records() else {
        panic!("missing request")
    };
    assert!(matches!(
        omitted.outcome,
        FileOutcome::Omitted(Omission::NoEligibleSource)
    ));
    assert_eq!(child.parent, Some(parent.request));
    assert_eq!(
        child.selection.as_ref().unwrap().publication.classifier,
        Classifier::tests()
    );
    assert!(child.artifact.as_ref().unwrap().url.ends_with("-tests.jar"));
}

#[tokio::test]
async fn unsupported_sibling_has_no_fabricated_artifact_or_cache_attempt() {
    use rustier::core::{ArtifactSource, ArtifactSourceRef, Dependency, Project, Publication};
    #[derive(Debug)]
    struct MainOnly;
    impl ArtifactSource for MainOnly {
        fn repr(&self) -> String {
            "main-only".into()
        }
        fn artifacts(
            &self,
            d: &Dependency,
            _: &Project,
            _: Option<&[Classifier]>,
        ) -> Vec<(Publication, Artifact)> {
            if !d.publication.classifier.is_empty() {
                return Vec::new();
            }
            vec![(
                Publication::new("a", Type::jar(), Extension::jar(), Classifier::empty()),
                Artifact::new("https://main/a.jar"),
            )]
        }
    }
    let provider = Provider::default();
    let resolver = resolver(provider.clone());
    let mut graph = resolver
        .resolve(["org:a:1".parse().unwrap()])
        .run()
        .await
        .unwrap()
        .into_resolution();
    for (source, _) in graph.project_cache_mut().values_mut() {
        *source = ArtifactSourceRef::new(MainOnly);
    }
    let result = resolver
        .artifacts(graph.clone())
        .add_siblings(|_| vec![jar("linux").optional()])
        .run()
        .await
        .unwrap();
    let [parent, child] = result.records() else {
        panic!("missing request")
    };
    assert_eq!(child.parent, Some(parent.request));
    assert!(child.artifact.is_none());
    assert!(child.selection.as_ref().unwrap().source.is_none());
    assert!(child.attempts.is_empty());
    assert!(matches!(
        child.outcome,
        FileOutcome::Omitted(Omission::UnsupportedPublication)
    ));
    assert_eq!(provider.files.lock().unwrap().len(), 1);
    let required = resolver
        .artifacts(graph)
        .add_siblings(|_| vec![jar("linux")])
        .run()
        .await
        .unwrap_err();
    assert_eq!(required.partial().file_paths().count(), 1);
    assert!(required.partial().records()[1].is_failure());
}

#[tokio::test]
async fn select_a_sibling_of_only_one_resolved_version() {
    let provider = Provider::default();
    let resolver = resolver(provider.clone());
    let mut graphs = Vec::new();
    for root in ["org:a:1", "org:a:2"] {
        graphs.push(
            resolver
                .resolve([root.parse().unwrap()])
                .run()
                .await
                .unwrap()
                .into_resolution(),
        );
    }
    let result = Artifacts::with_cache(provider.clone())
        .with_resolutions(graphs)
        .add_siblings(|p| {
            if p.info.version.as_str() == "2" {
                vec![jar("linux")]
            } else {
                Vec::new()
            }
        })
        .run()
        .await
        .unwrap();
    let [first, second, native] = result.records() else {
        panic!("expected three publication requests")
    };
    assert_eq!(native.parent, Some(second.request));
    assert_ne!(native.parent, Some(first.request));
    assert_eq!(
        native.artifact.as_ref().unwrap().url,
        "https://native/org/a/2/a-2-linux.jar"
    );
    assert_eq!(provider.metadata.lock().unwrap().len(), 2);
}

#[cfg(feature = "lock")]
mod locked {
    use super::*;
    use rustier::cache::ExpectedArtifact;
    use rustier::lock::{LockError, LockedFetch, Outcome, PublicationId};

    const EXPECTED: ExpectedArtifact = ExpectedArtifact {
        size: 12,
        sha256: [42; 32],
    };

    #[tokio::test]
    async fn capture_retains_sibling_snapshot_and_source_without_transports() {
        let result = resolver(Provider::default())
            .fetch(["org:snap:1-SNAPSHOT".parse().unwrap()])
            .add_siblings(|_| {
                vec![Sibling::new(
                    Classifier::new("linux"),
                    Type::new("native"),
                    Extension::new("zip"),
                )]
            })
            .run()
            .await
            .unwrap();
        let lock = LockedFetch::capture(&result).unwrap();
        let [main, native] = lock.publications() else {
            panic!("missing records")
        };
        assert_eq!(native.parent, Some(PublicationId(0)));
        assert_eq!(native.source.as_ref().unwrap().id, "native");
        assert_eq!(main.file_version, "1-20261101.123456-1");
        assert_eq!(native.file_version, "1-20261102.123456-2");
        assert_eq!(native.publication.ty, "native");
        assert!(matches!(
            lock.replay_items(|_, _| None),
            Err(LockError::MissingIntegrity(0))
        ));
        let items = lock.replay_items(|_, _| Some(EXPECTED)).unwrap();
        assert_eq!(items[1].key.file_version().as_str(), native.file_version);
        assert_eq!(items[1].key.classifier.as_ref().unwrap().as_str(), "linux");
        assert_eq!(items[1].hint.as_ref().unwrap().as_str(), "native");
        #[cfg(feature = "serde")]
        {
            let serialized = serde_json::to_string(&lock).unwrap();
            assert!(!serialized.contains("https:"));
            assert_eq!(lock, serde_json::from_str(&serialized).unwrap());
            let original = serde_json::to_value(lock).unwrap();
            for (path, invalid) in [
                ("/publications/1/parent", serde_json::json!(1)),
                (
                    "/publications/1/file_version",
                    serde_json::json!("2-20261102.123456-2"),
                ),
                ("/publications/0/source/id", serde_json::json!("unknown")),
                ("/publications/0/selection", serde_json::json!(99)),
            ] {
                let mut value = original.clone();
                *value.pointer_mut(path).unwrap() = invalid;
                assert!(
                    serde_json::from_value::<LockedFetch>(value).is_err(),
                    "{path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn duplicated_publications_keep_positions_and_must_agree_on_bytes() {
        let result = resolver(Provider::default())
            .fetch(["org:a:1".parse().unwrap()])
            .add_transform_artifacts(|items| vec![items[0].clone(), items[0].clone()])
            .add_siblings(|_| {
                vec![
                    jar("missing").optional(),
                    jar("denied").optional(),
                    jar("skip").optional(),
                ]
            })
            .run()
            .await
            .unwrap();
        let lock = LockedFetch::capture(&result).unwrap();
        let records = lock.publications();
        assert_eq!(records.len(), 8);
        assert_eq!(records[1].outcome, Outcome::Absent);
        assert_eq!(records[2].outcome, Outcome::Forbidden);
        assert_eq!(records[3].outcome, Outcome::NoEligibleSource);
        assert_eq!(records[5].parent, Some(PublicationId(4)));
        let mut ids = vec![];
        let replay = lock
            .replay_items(|id, _| {
                ids.push(id.0);
                Some(EXPECTED)
            })
            .unwrap();
        assert_eq!(ids, [0, 4]);
        assert_eq!(replay[0].key, replay[1].key);
        assert!(matches!(
            lock.replay_items(|id, _| Some(ExpectedArtifact {
                sha256: [id.0 as u8; 32],
                ..EXPECTED
            })),
            Err(LockError::Replay(_))
        ));
    }

    #[tokio::test]
    async fn extras_cannot_silently_disappear_or_supply_a_url_as_identity() {
        let result = resolver(Provider::default())
            .fetch(["org:a:1".parse().unwrap()])
            .add_extra_artifacts(|items| vec![items[0].extra(items[0].artifact.clone())])
            .run()
            .await
            .unwrap();
        assert!(matches!(
            LockedFetch::capture(&result),
            Err(LockError::UnsupportedPublication(1))
        ));
    }

    #[tokio::test]
    async fn publication_diffs_track_occurrences_and_parent_identity_across_reordering() {
        use rustier::lock::Change;
        async fn run(names: &[&str]) -> LockedFetch {
            let result = resolver(Provider::default())
                .fetch(
                    names
                        .iter()
                        .map(|name| format!("org:{name}:1").parse().unwrap()),
                )
                .with_classpath_order(true)
                .add_siblings(|_| vec![jar("native"), jar("missing").optional()])
                .run()
                .await
                .unwrap();
            LockedFetch::capture(&result).unwrap()
        }
        let only = run(&["b"]).await;
        let both = run(&["a", "b"]).await;
        let b = "org:b".parse().unwrap();
        let records: Vec<_> = both.publications_for(&b).collect();
        assert_eq!(records.len(), 3);
        assert_eq!(records[2].record.outcome, Outcome::Absent);
        let parent_id = records[2].record.parent.unwrap();
        assert_eq!(both.publication(parent_id), Some(records[0]));
        assert!(both.publication(PublicationId(99)).is_none());
        let diff = only.diff(&both);
        assert_eq!(diff.publications.len(), 3);
        assert!(
            diff.publications
                .iter()
                .all(|c| matches!(c, Change::Added(p) if p.selection.module.name == "a"))
        );
        let reverse = run(&["b", "a"]).await;
        let diff = both.diff(&reverse);
        assert_eq!(diff.publications.len(), 3);
        assert!(
            diff.publications
                .iter()
                .all(|c| matches!(c, Change::Changed { before, after } if before.id != after.id))
        );
        assert!(both.diff(&both).is_empty());
    }

    #[cfg(feature = "serde")]
    #[tokio::test]
    async fn offline_diff_sees_snapshot_filename_source_and_outcome_changes() {
        use rustier::lock::Change;
        let result = resolver(Provider::default())
            .fetch(["org:snap:1-SNAPSHOT".parse().unwrap()])
            .add_siblings(|_| vec![jar("missing").optional()])
            .run()
            .await
            .unwrap();
        let original = LockedFetch::capture(&result).unwrap();
        let mut value = serde_json::to_value(&original).unwrap();
        value["publications"][0]["file_version"] = serde_json::json!("1-20261103.123456-3");
        value["publications"][1]["source"] =
            serde_json::json!({"id":"replacement","aliases":["replacement"]});
        value["publications"][1]["outcome"] = serde_json::json!("Found");
        let newer: LockedFetch = serde_json::from_value(value).unwrap();
        let diff = original.diff(&newer);
        assert!(diff.resolution.is_empty());
        assert_eq!(diff.publications.len(), 2);
        let [
            Change::Changed {
                before: main,
                after: updated,
            },
            Change::Changed {
                before: sibling,
                after: found,
            },
        ] = diff.publications.as_slice()
        else {
            panic!("expected a main and a sibling change");
        };
        assert_ne!(main.record.file_version, updated.record.file_version);
        assert_ne!(sibling.record.source, found.record.source);
        assert_eq!(found.record.outcome, Outcome::Found);
    }
}
