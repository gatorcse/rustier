use std::error::Error as _;

use rustier::cache::ArtifactError;
use rustier::core::{ArtifactFetch, BoxFuture, PomError};
use rustier::routing::{RepositoryRouting, SourceId};
use rustier::{
    Artifact, MavenRepository, MetadataCache, MetadataOperation, RepositoryError, ResolutionError,
    Resolve, Versions,
};

#[derive(Clone)]
struct Metadata;
impl MetadataCache for Metadata {}

impl ArtifactFetch for Metadata {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            let url = artifact.url;
            if url.contains("public.example") && url.ends_with("maven-metadata.xml") {
                return Ok(
                    "<metadata><groupId>demo</groupId><artifactId>app</artifactId>
                    <versioning><versions><version>1</version><version>1.0</version>
                    </versions></versioning></metadata>"
                        .into(),
                );
            }
            if url.contains("malformed.example") || url.contains("/broken/") {
                return Ok("<wrong-root/>".into());
            }
            let source = if url.contains("private.example") {
                ArtifactError::Forbidden { file: url }
            } else if url.contains("/retry/") {
                ArtifactError::RequestTimeout {
                    url,
                    retry_after: None,
                }
            } else if url.contains("/corrupt/") {
                ArtifactError::UnexpectedChecksum {
                    file: url,
                    sum_type: "SHA-256".into(),
                    expected: "ab".into(),
                    got: "cd".into(),
                }
            } else {
                return Err(RepositoryError::NotFound(url));
            };
            Err(RepositoryError::Transfer {
                pass: None,
                source: Box::new(source),
            })
        })
    }
}

fn catalog(names: &[&str]) -> RepositoryRouting {
    RepositoryRouting::new(names.iter().map(|name| {
        (
            SourceId::new(*name),
            MavenRepository::new(format!("https://{name}.example")).with_changing(Some(true)),
        )
    }))
    .unwrap()
}

#[tokio::test]
async fn failed_modules_share_one_graph_and_retain_actionable_causes() {
    let error = Resolve::with_cache(Metadata)
        .with_routing(catalog(&["public"]))
        .add_dependencies(
            [
                "demo:broken:1",
                "demo:retry:1",
                "demo:missing:1",
                "demo:corrupt:1",
            ]
            .map(|root| root.parse().unwrap()),
        )
        .run()
        .await
        .unwrap_err();
    let failures = error.flatten();
    assert_eq!(failures.len(), 4);
    let mut retry = Vec::new();
    for failure in &failures {
        assert!(std::ptr::eq(error.resolution(), failure.resolution()));
        let ResolutionError::CantDownloadModule {
            module,
            version_constraint,
            per_repository_errors,
            ..
        } = failure
        else {
            panic!("expected failed lookup");
        };
        assert_eq!(version_constraint.as_str(), "1");
        let [lookup] = &per_repository_errors[..] else {
            panic!("expected one source");
        };
        assert_eq!(lookup.source.as_ref().unwrap().id.as_str(), "public");
        assert_eq!(lookup.operation, MetadataOperation::Project);
        assert_eq!(lookup.pass, Some(0));
        assert!(lookup.source().unwrap().is::<RepositoryError>());
        assert_ne!(lookup.to_string(), lookup.error.to_string());
        if let Some(cause) = lookup.error.source() {
            assert_ne!(lookup.error.to_string(), cause.to_string());
        }
        match &lookup.error {
            RepositoryError::Parse { location, .. } => {
                assert!(location.ends_with("/broken-1.pom"));
                assert!(lookup.error.source().unwrap().is::<PomError>());
            }
            RepositoryError::NotFound(_) => assert_eq!(module.name.as_str(), "missing"),
            RepositoryError::Transfer { source, .. } => match source.as_ref() {
                ArtifactError::RequestTimeout { .. } => retry.push(module.name.as_str()),
                ArtifactError::UnexpectedChecksum { expected, got, .. } => {
                    assert_eq!(expected, "ab");
                    assert_eq!(got, "cd");
                }
                cause => panic!("unexpected transfer failure {cause}"),
            },
            cause => panic!("unexpected lookup failure {cause}"),
        }
    }
    assert_eq!(retry, ["retry"]);
    assert_eq!(error.resolution().errors().len(), 4);
}

#[tokio::test]
async fn versions_keep_individual_failures_alongside_exact_merged_versions() {
    let versions = Versions::with_cache(Metadata).with_module("demo:app".parse().unwrap());
    for names in [
        &["public", "private", "malformed"][..],
        &["private", "malformed"][..],
    ] {
        let result = versions
            .clone()
            .with_routing(catalog(names))
            .run()
            .await
            .unwrap();
        assert_eq!(
            result
                .results()
                .iter()
                .map(|r| r.source.id.as_str())
                .collect::<Vec<_>>(),
            names
        );
        let denied = result
            .results()
            .iter()
            .find(|r| r.source.id.as_str() == "private")
            .unwrap();
        assert_eq!(denied.module.repr(), "demo:app");
        assert_eq!(
            denied
                .result
                .as_ref()
                .unwrap_err()
                .transfer()
                .unwrap()
                .http_status(),
            Some(403)
        );
        let malformed = result
            .results()
            .iter()
            .find(|r| r.source.id.as_str() == "malformed")
            .unwrap();
        assert!(matches!(
            &malformed.result,
            Err(RepositoryError::Parse {
                source: PomError::Xml(_),
                ..
            })
        ));
        if names.contains(&"public") {
            assert!(!result.all_failed());
            let merged = result.versions().unwrap();
            assert_eq!(
                merged
                    .available
                    .iter()
                    .map(|v| v.as_str())
                    .collect::<Vec<_>>(),
                ["1", "1.0"]
            );
        } else {
            assert!(result.all_failed());
            assert!(result.versions().is_none());
        }
    }
}

#[tokio::test]
async fn default_source_and_parse_location_hide_credentials_and_query_parameters() {
    let result = Versions::with_cache(Metadata)
        .with_module("demo:app".parse().unwrap())
        .with_repositories([MavenRepository::new(
            "https://user:password@malformed.example/repo?token=secret#fragment",
        )])
        .run()
        .await
        .unwrap();
    let record = &result.results()[0];
    assert_eq!(record.source.id.as_str(), "https://malformed.example/repo");
    let diagnostic = format!("{record:?}");
    for private in ["password", "user:", "token", "secret", "fragment"] {
        assert!(!diagnostic.contains(private));
    }
}

#[tokio::test]
async fn optional_offline_miss_is_omitted_without_claiming_remote_absence() {
    use rustier::{CachePolicy, FileCache, FileOutcome, Omission, fetch_artifacts};

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_cache_policies(vec![CachePolicy::LocalOnly]);
    let mut sources = Artifact::new("https://example.org/demo/app-1-sources.jar");
    sources.optional = true;
    let result = fetch_artifacts(&[sources.clone()], &cache, &[])
        .await
        .unwrap();
    let record = &result.records()[0];
    assert!(matches!(
        record.outcome,
        FileOutcome::Omitted(Omission::OfflineMiss(_))
    ));
    assert!(record.outcome.error().unwrap().is_offline_miss());
    assert!(!record.is_failure());
    assert_eq!(result.file_paths().count(), 0);
    sources.optional = false;
    let failure = fetch_artifacts(&[sources], &cache, &[]).await.unwrap_err();
    let required = &failure.partial().records()[0];
    assert!(matches!(
        required.outcome,
        FileOutcome::Failed(ArtifactError::OfflineMiss { .. })
    ));
    assert!(required.is_failure());
}

#[tokio::test]
async fn optional_stale_copy_still_respects_the_validity_policy() {
    use rustier::cache::Ttl;
    use rustier::{CachePolicy, FileCache, FileOutcome, fetch_artifacts};
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_ttl(Some(Ttl::Finite(Duration::ZERO)))
        .with_cache_policies(vec![CachePolicy::LocalOnlyIfValid]);
    let mut sources = Artifact::new("https://example.org/demo/app-1-SNAPSHOT-sources.jar");
    sources.optional = true;
    sources.changing = true;
    let path = cache.local_file(&sources.url, None).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"stale").unwrap();
    let failure = fetch_artifacts(&[sources], &cache, &[]).await.unwrap_err();
    let record = &failure.partial().records()[0];
    assert!(matches!(
        record.outcome,
        FileOutcome::Failed(ArtifactError::FileTooOldOrNotFound { .. })
    ));
    assert!(record.outcome.error().unwrap().is_offline_miss());
}
