use std::sync::{Arc, Mutex};

use rustier::core::{ArtifactFetch, BoxFuture};
use rustier::{
    Artifact, Artifacts, Cache, CacheLogger, Fetch, FileCache, MavenRepository, MetadataCache,
    Repository, RepositoryError, ResolutionError, Resolve, Version, Versions,
};
use url::Url;

const POM: &str = "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>\
    <artifactId>root</artifactId><version>1</version></project>";

#[derive(Clone, Default)]
struct Memory<'a> {
    listing: &'a str,
    events: Arc<Mutex<Vec<String>>>,
}

impl Memory<'_> {
    fn record(&self, event: impl Into<String>) {
        self.events.lock().unwrap().push(event.into());
    }
}

impl CacheLogger for Memory<'_> {
    fn init(&self, _: Option<usize>) {
        self.record("init");
    }

    fn stop(&self) {
        self.record("stop");
    }
}

impl MetadataCache for Memory<'_> {
    fn metadata_logger(&self) -> Option<&dyn CacheLogger> {
        Some(self)
    }
}

impl ArtifactFetch for Memory<'_> {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            self.record(&artifact.url);
            if artifact.url.ends_with("/demo/root/maven-metadata.xml") {
                Ok(self.listing.to_owned())
            } else {
                Err(RepositoryError::NotFound(artifact.url))
            }
        })
    }

    fn fetch_passes(&self) -> usize {
        2
    }

    fn fetch_pass<'a>(
        &'a self,
        pass: usize,
        artifact: Artifact,
    ) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            let attempt = format!("{pass} {}", artifact.url);
            self.record(&attempt);
            if pass == 1 && artifact.url.ends_with("/second/demo/root/1/root-1.pom") {
                Ok(POM.to_owned())
            } else {
                Err(RepositoryError::NotFound(attempt))
            }
        })
    }
}

fn repo(root: &str) -> Arc<dyn Repository> {
    Arc::new(MavenRepository::new(root))
}

#[tokio::test]
async fn metadata_passes_visit_each_repository_before_retrying() {
    let memory = Memory::default();
    let base = Resolve::with_cache(memory.clone()).with_repositories([
        repo("https://example.org/first"),
        repo("https://example.org/second"),
    ]);
    let resolution = base
        .clone()
        .add_dependency("demo:root:1".parse().unwrap())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(
        resolution.retained_versions()[&"demo:root".parse().unwrap()],
        Version::new("1")
    );
    assert_eq!(
        *memory.events.lock().unwrap(),
        [
            "init",
            "0 https://example.org/first/demo/root/1/root-1.pom",
            "0 https://example.org/second/demo/root/1/root-1.pom",
            "1 https://example.org/first/demo/root/1/root-1.pom",
            "1 https://example.org/second/demo/root/1/root-1.pom",
            "stop",
        ]
    );

    memory.events.lock().unwrap().clear();
    let error = base
        .add_dependency("demo:missing:1".parse().unwrap())
        .run()
        .await
        .unwrap_err();
    let ResolutionError::CantDownloadModule {
        per_repository_errors,
        ..
    } = error
    else {
        panic!("unexpected resolution error: {error:?}");
    };
    assert_eq!(
        per_repository_errors
            .iter()
            .map(|failure| failure.error.to_string())
            .collect::<Vec<_>>(),
        [
            "not found: 1 https://example.org/first/demo/missing/1/missing-1.pom",
            "not found: 1 https://example.org/second/demo/missing/1/missing-1.pom",
        ]
    );
    let events = memory.events.lock().unwrap();
    assert_eq!(events.first().unwrap(), "init");
    assert_eq!(events.last().unwrap(), "stop");
}

#[tokio::test]
async fn versions_can_borrow_metadata_without_a_binary_cache() {
    let listing = String::from(
        "<metadata><groupId>demo</groupId><artifactId>root</artifactId>\
        <versioning><latest>2</latest><release>2</release><versions><version>1</version>\
        <version>2</version></versions></versioning></metadata>",
    );
    let memory = Memory {
        listing: &listing,
        ..Default::default()
    };
    let versions = Versions::with_cache(memory)
        .with_repositories([repo("https://example.org")])
        .with_module("demo:root".parse().unwrap());
    let result = versions.run().await.unwrap().versions().unwrap();
    assert_eq!(result.available, [Version::new("1"), Version::new("2")]);
    assert_eq!(
        *versions.cache().events.lock().unwrap(),
        [
            "init",
            "https://example.org/demo/root/maven-metadata.xml",
            "stop",
        ]
    );
}

#[tokio::test]
async fn fetch_uses_memory_for_resolution_and_file_cache_for_the_jar() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("second");
    let jar = root.join("demo/root/1/root-1.jar");
    std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
    std::fs::write(&jar, b"jar").unwrap();

    let memory = Memory::default();
    let metadata: &dyn MetadataCache = &memory;
    assert_eq!(metadata.fetch_passes(), 2);
    let resolve = Resolve::with_cache(memory.clone())
        .with_repositories([repo(Url::from_directory_path(root).unwrap().as_str())])
        .add_dependency("demo:root:1".parse().unwrap());
    let files = FileCache::with_location(tmp.path().join("cache")).with_checksums([]);
    let fetch = Fetch::from_parts(resolve, Artifacts::with_cache(files));
    let result = fetch.run().await.unwrap();
    assert_eq!(result.resolution().root_dependencies().len(), 1);
    assert_eq!(result.into_files(), [jar]);
    let events = memory.events.lock().unwrap();
    assert_eq!(events.iter().filter(|e| *e == "init").count(), 1);
    assert_eq!(events.iter().filter(|e| *e == "stop").count(), 1);
}

#[test]
fn a_full_cache_forwards_its_logger_through_dynamic_dispatch() {
    let log = Memory::default();
    let files = FileCache::new().with_logger(log.clone());
    let cache: &dyn Cache = &files;
    cache.metadata_logger().unwrap().init(None);
    cache.logger().unwrap().stop();
    assert_eq!(*log.events.lock().unwrap(), ["init", "stop"]);
}

#[tokio::test]
async fn successful_empty_listing_is_distinct_from_a_failed_lookup() {
    let memory = Memory {
        listing: "<metadata><groupId>demo</groupId><artifactId>root</artifactId><versioning><versions></versions></versioning></metadata>",
        ..Default::default()
    };
    let result = Versions::with_cache(memory)
        .with_repositories([repo("https://example.org")])
        .with_module("demo:root".parse().unwrap())
        .run()
        .await
        .unwrap();
    assert!(!result.all_failed());
    assert_eq!(result.results().len(), 1);
    assert!(
        result.results()[0]
            .result
            .as_ref()
            .unwrap()
            .available
            .is_empty()
    );
    assert!(result.versions().unwrap().available.is_empty());
}
