use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustier::core::{ArtifactFetch, ArtifactSource, BoxFuture, TestRepository};
use rustier::{
    Artifact, Classifier, Dependency, FileCache, MavenRepository, MetadataCache, Mirror,
    MirrorConfFile, Repository, RepositoryError, ResolutionParams, Resolver, TreeMirror, Version,
    repositories,
};
use url::Url;

#[derive(Clone, Default)]
struct Metadata(Arc<AtomicUsize>);

impl MetadataCache for Metadata {}

impl ArtifactFetch for Metadata {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            if !artifact.url.starts_with("file:") {
                return Err(RepositoryError::NotFound(artifact.url));
            }
            if artifact.url.ends_with("/demo/lib/maven-metadata.xml") {
                return Ok("<metadata><groupId>demo</groupId><artifactId>lib</artifactId><versioning><latest>2</latest><release>2</release><versions><version>1</version><version>2</version></versions></versioning></metadata>".into());
            }
            for version in ["1", "2"] {
                if artifact
                    .url
                    .ends_with(&format!("/demo/lib/{version}/lib-{version}.pom"))
                {
                    return Ok(format!(
                        "<project><groupId>demo</groupId><artifactId>lib</artifactId><version>{version}</version></project>"
                    ));
                }
            }
            Err(RepositoryError::NotFound(artifact.url))
        })
    }
}

#[tokio::test]
async fn requests_share_providers_but_isolate_roots_mirrors_and_failures() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Url::from_directory_path(dir.path()).unwrap();
    let metadata = Metadata::default();
    let initial = "https://example.invalid/repo";
    let resolver = Resolver::with_caches(
        metadata.clone(),
        FileCache::with_location(dir.path().join("cache")),
    )
    .with_repositories([MavenRepository::new(initial)])
    .with_mirrors([Mirror::Tree(TreeMirror::new(repo.as_str(), [initial]))])
    .with_resolution_params(ResolutionParams::new().with_keep_optional_dependencies(true));
    let v1: Dependency = "demo:lib:1".parse().unwrap();
    let v2: Dependency = "demo:lib:2".parse().unwrap();
    let module = v1.module.clone();

    let compile = resolver.resolve([v1.clone()]);
    let test = resolver
        .resolve([v1.clone(), v2.clone()])
        .map_resolution_params(|p| p.with_keep_optional_dependencies(false));
    let missing = resolver.resolve([v1.clone()]).no_mirrors();
    let versions = resolver.versions(module.clone());
    assert_eq!(test.dependencies(), &[v1.clone(), v2]);
    assert!(compile.resolution_params().keep_optional_dependencies());
    assert!(!test.resolution_params().keep_optional_dependencies());
    let (compile_graph, test_graph, failed, listing) =
        tokio::join!(compile.run(), test.run(), missing.run(), versions.run());
    let graph = compile_graph.unwrap().into_resolution();
    assert_eq!(graph.retained_versions()[&module], Version::new("1"));
    assert_eq!(
        test_graph.unwrap().into_resolution().retained_versions()[&module],
        Version::new("2")
    );
    assert!(failed.is_err());
    assert_eq!(
        listing.unwrap().versions().unwrap().available,
        [Version::new("1"), Version::new("2")]
    );
    assert_eq!(
        resolver
            .resolve([v1.clone()])
            .run()
            .await
            .unwrap()
            .into_resolution(),
        graph
    );

    // Install only the two JARs. An accidental POM lookup through the binary
    // provider would fail, as would trying to download through Metadata.
    let path = dir.path().join("demo/lib/1");
    std::fs::create_dir_all(&path).unwrap();
    for name in ["lib-1.jar", "lib-1-sources.jar"] {
        std::fs::write(path.join(name), b"jar").unwrap();
    }
    let before = metadata.0.load(Ordering::Relaxed);
    let records = resolver.artifacts(graph).run().await.unwrap().artifacts();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].1, path.join("lib-1.jar"));
    assert_eq!(metadata.0.load(Ordering::Relaxed), before);
    let fetch = resolver
        .fetch([])
        .map_resolve(|r| r.add_dependency(v1.clone()))
        .map_artifacts(|a| a.add_classifier(Classifier::sources()));
    assert_eq!(
        fetch.run().await.unwrap().into_files(),
        [path.join("lib-1-sources.jar")]
    );
    assert_eq!(
        resolver.fetch([v1]).run().await.unwrap().into_files(),
        [path.join("lib-1.jar")]
    );
}

#[test]
fn repository_inputs_and_mirror_precedence_are_consistent() {
    let shared = Arc::new(TestRepository::new(Default::default()));
    let mixed: Vec<Arc<dyn Repository>> = vec![shared.clone(), Arc::new(repositories::google())];
    let resolver =
        Resolver::new().with_repositories([repositories::central(), repositories::google()]);
    assert_eq!(resolver.repositories().len(), 2);
    let isolated = resolver.clone().with_repositories(mixed);
    assert_eq!(isolated.repositories().len(), 2);
    assert_eq!(
        isolated.resolve([]).no_repositories().repositories().len(),
        0
    );
    assert_eq!(
        isolated
            .fetch([])
            .no_repositories()
            .add_repositories([shared])
            .repositories()
            .len(),
        1
    );
    let module = "demo:lib".parse().unwrap();
    assert!(
        isolated
            .versions(module)
            .no_repositories()
            .repositories()
            .is_empty()
    );
    assert_eq!(
        resolver.repositories()[0].repr(),
        repositories::central().repr()
    );

    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("mirror.properties");
    std::fs::write(
        &conf,
        "central.from=https://repo1.maven.org/maven2\ncentral.to=https://other.invalid/\n",
    )
    .unwrap();
    let direct = Mirror::Tree(TreeMirror::new(
        "https://first.invalid",
        [repositories::central().root_url()],
    ));
    let resolver = resolver
        .add_mirror(direct.clone())
        .add_mirror_conf_files([MirrorConfFile::new(conf, false)]);
    assert_eq!(resolver.all_mirrors().unwrap().len(), 2);
    let fetch = resolver.fetch([]);
    for repos in [
        resolver.final_repositories().unwrap(),
        resolver.resolve([]).final_repositories().unwrap(),
        resolver
            .versions("demo:lib".parse().unwrap())
            .final_repositories()
            .unwrap(),
        fetch.final_repositories().unwrap(),
    ] {
        assert_eq!(
            repos[0].as_maven().unwrap().root_url(),
            "https://first.invalid"
        );
        assert_eq!(repos[1].repr(), repositories::google().repr());
    }
    assert!(
        resolver
            .with_mirrors([direct])
            .mirror_conf_files()
            .is_empty()
    );
}

#[test]
fn customizing_environment_defaults_preserves_activation_inputs() {
    let env = rustier::CoursierEnv::from_env();
    let resolver = env
        .resolver()
        .map_resolution_params(|p| p.with_keep_optional_dependencies(true));
    let resolve = resolver.resolve([]);
    let fetch = resolver.fetch([]);
    for params in [
        resolver.resolution_params(),
        resolve.resolution_params(),
        fetch.resolution_params(),
    ] {
        assert_eq!(params.os_info(), Some(env.os_info()));
        assert_eq!(params.jdk_version(), env.jdk_version());
        assert!(params.keep_optional_dependencies());
        assert!(!params.use_system_os_info());
        assert!(!params.use_system_jdk_version());
    }
}
