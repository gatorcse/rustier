use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rustier::cache::{ArtifactError, Clock, HostThrottle};
use rustier::core::SelectionSource;
use rustier::routing::{Lookup, RepositoryRouting, Selection, SourceId};
use rustier::{
    Artifacts, Classifier, Extension, FileCache, FileOutcome, MavenRepository, ResolutionError,
    Resolver, Rule, RuleResolution, Sibling, Type, UnsatisfiedRule,
};
use unlocked_consumer::Repository;

#[derive(Debug, Default)]
struct ManualClock {
    millis: AtomicU64,
}

impl Clock for ManualClock {
    fn now_millis(&self) -> u64 {
        self.millis.load(Ordering::Relaxed)
    }
}

fn source(id: &str, repo: &Repository) -> (SourceId, MavenRepository) {
    (SourceId::new(id), MavenRepository::new(repo.url()))
}

#[tokio::test]
async fn partial_listing_throttles_an_independently_routed_cache() {
    let private = Repository::start().await;
    let public = Repository::start().await;
    private.status_once("/maven/org/shared/maven-metadata.xml", 429);
    let clock = Arc::new(ManualClock::default());
    let throttle = Arc::new(HostThrottle::new(
        Duration::from_millis(10),
        None,
        2.0,
        None,
        clock.clone(),
    ));
    let dir = tempfile::tempdir().unwrap();
    let cache = |name| {
        FileCache::with_location(dir.path().join(name))
            .with_host_throttle(throttle.clone())
            .with_max_throttle_wait(Some(Duration::ZERO))
            .with_retry(0)
    };

    let catalog = [source("public", &public), source("private", &private)];
    let versions = Resolver::with_cache(cache("workspace"))
        .with_routing(RepositoryRouting::new(catalog).unwrap())
        .versions("org:shared".parse().unwrap())
        .run()
        .await
        .unwrap();
    assert_eq!(versions.versions().unwrap().latest.as_str(), "4");
    let [available, limited] = versions.results() else {
        panic!("expected both version sources");
    };
    assert_eq!(available.source.id.as_str(), "public");
    assert_eq!(limited.source.id.as_str(), "private");
    let cause = limited.result.as_ref().unwrap_err().transfer().unwrap();
    assert_eq!(cause.http_status(), Some(429));

    // Retry-After is one second. Even a different logical alias shares this origin's deadline.
    let plugin = Resolver::with_cache(cache("plugins"))
        .with_routing(RepositoryRouting::new([source("plugins", &private)]).unwrap())
        .resolve(["org:shared:3".parse().unwrap()]);
    let before = private.requests();
    clock.millis.store(999, Ordering::Relaxed);
    let ResolutionError::CantDownloadModule {
        per_repository_errors,
        ..
    } = plugin.run().await.unwrap_err()
    else {
        panic!("expected the shared throttle to hold the plugin lookup");
    };
    let [blocked] = per_repository_errors.as_slice() else {
        panic!("expected exactly one routed source");
    };
    assert_eq!(blocked.source.as_ref().unwrap().id.as_str(), "plugins");
    let Some(ArtifactError::RetryableHttpError {
        response_code,
        retry_after,
        ..
    }) = blocked.error.transfer()
    else {
        panic!("missing rate limit");
    };
    assert_eq!(*response_code, 429);
    assert_eq!(*retry_after, Some(Duration::from_millis(1)));
    assert_eq!(private.requests(), before);

    clock.millis.store(1000, Ordering::Relaxed);
    plugin.run().await.unwrap();
    let requests = private.requests();
    assert!(requests.iter().any(|p| p.ends_with("/shared-3.pom")));
}

#[tokio::test]
async fn forced_selection_drives_warnings_and_routed_siblings() {
    let primary = Repository::start().await;
    let natives = Repository::start().await;
    natives.publish("/maven/org/shared/2/shared-2-linux.jar", "native");
    let routes = RepositoryRouting::new([source("primary", &primary), source("native", &natives)])
        .unwrap()
        .with_selector(|_, lookup| match lookup {
            Lookup::Publication { publication, .. }
                if publication.classifier.as_str() == "linux" =>
            {
                Selection::only([SourceId::new("native")])
            }
            _ => Selection::only([SourceId::new("primary")]),
        });
    let dir = tempfile::tempdir().unwrap();
    let shared = "org:shared".parse::<rustier::Module>().unwrap();
    let result = Resolver::with_cache(FileCache::with_location(dir.path()))
        .with_routing(routes)
        .fetch(["org:shared:1".parse().unwrap()])
        .map_resolution_params(|params| {
            params
                .add_force_version([(shared.clone(), "2".parse().unwrap())])
                .add_rule(
                    Rule::DontBumpRootDependencies(Default::default()),
                    RuleResolution::Warn,
                )
        })
        .add_siblings(|_| {
            [Classifier::new("linux"), Classifier::sources()]
                .map(|c| Sibling::new(c, Type::jar(), Extension::jar()).optional())
                .to_vec()
        })
        .run()
        .await
        .unwrap();
    let graph = result.resolution().graph();
    let selection = &graph.selected_modules()[&shared];
    assert_eq!(selection.source, SelectionSource::ConfiguredForce);
    assert_eq!(selection.version.as_str(), "2");
    let eviction = graph.evictions().next().unwrap();
    assert_eq!(eviction.requested.version_constraint.as_str(), "1");
    assert!(matches!(
        result.warnings(),
        [UnsatisfiedRule::BumpedRootDependencies { .. }]
    ));
    let [main, native, sources] = result.artifacts().records() else {
        panic!("expected main and two siblings")
    };
    let main_info = main.selection.as_ref().unwrap();
    assert_eq!(main_info.version, selection.version);
    assert_eq!(main_info.source.as_ref().unwrap().id.as_str(), "primary");
    assert_eq!(native.parent, Some(main.request));
    let native_info = native.selection.as_ref().unwrap();
    assert_eq!(native_info.source.as_ref().unwrap().id.as_str(), "native");
    let native_file = native.outcome.path().unwrap();
    assert_eq!(std::fs::read(native_file).unwrap(), b"native");
    assert_eq!(sources.parent, Some(main.request));
    assert!(matches!(sources.outcome, FileOutcome::Absent(_)));
    assert_eq!(result.file_paths().count(), 2);
}

#[tokio::test]
async fn ide_source_lookup_keeps_success_absence_and_timeout_separate() {
    let repo = Repository::start().await;
    repo.publish("/maven/org/shared/1/shared-1-sources.jar", "sources");
    repo.status("/maven/org/shared/3/shared-3-sources.jar", 408);
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path()).with_retry(0);
    let resolver =
        Resolver::with_cache(cache.clone()).with_repositories([MavenRepository::new(repo.url())]);
    let mut graphs = Vec::new();
    for root in ["org:shared:1", "org:shared:2", "org:shared:3"] {
        let solve = resolver.resolve([root.parse().unwrap()]);
        graphs.push(solve.run().await.unwrap().into_resolution());
    }
    let error = Artifacts::with_cache(cache)
        .with_resolutions(graphs)
        .add_classifier(Classifier::sources())
        .run()
        .await
        .unwrap_err();
    let observed: Vec<_> = error
        .partial()
        .records()
        .iter()
        .map(|record| {
            let info = record.selection.as_ref().unwrap();
            (info.version.as_str(), &record.outcome)
        })
        .collect();
    assert!(matches!(
        observed.as_slice(),
        [
            ("1", FileOutcome::Found(_)),
            (
                "2",
                FileOutcome::Absent(ArtifactError::NotFound {
                    http_status: Some(404),
                    ..
                })
            ),
            (
                "3",
                FileOutcome::Failed(ArtifactError::RequestTimeout { .. })
            ),
        ]
    ));
}
