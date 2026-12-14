mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{MockResponse, MockServer, RecordingLogger, dir_layout};
use futures_util::future::join_all;
use rustier_cache::test_util::{temporary_file, try_acquire_file_lock, with_structure_lock_async};
use rustier_cache::{ArtifactError, CachePolicy, FileCache};
use rustier_core::maven::MavenRepository;
use rustier_core::versions_lib::{Version, VersionConstraint};
use rustier_core::{
    Artifact, Module, ModuleName, Organization, Repository, ResolutionInputs, ResolutionProcess,
};

#[tokio::test]
async fn concurrent_in_process_downloads_coalesce_to_single_get() {
    let body = "the artifact content, long enough for concurrent watchers ".repeat(16);
    let body_c = body.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/dir/foo.jar" if req.method == "HEAD" => MockResponse::ok(body_c.as_bytes().to_vec()),
        "/dir/foo.jar" => {
            MockResponse::ok(body_c.as_bytes().to_vec()).with_delay(Duration::from_millis(250))
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    let logger = Arc::new(RecordingLogger::default());
    let cache = Arc::new(
        FileCache::with_location(&cache_dir)
            .with_checksums(Vec::new())
            .with_cache_policies(vec![CachePolicy::FetchMissing])
            .with_concurrent_downloads(8)
            .with_shared_logger(Arc::clone(&logger) as Arc<dyn rustier_cache::CacheLogger>),
    );

    let url = format!("{}/dir/foo.jar", server.base_url);
    let art = Artifact::new(&url);
    let results = join_all((0..4).map(|_| cache.file(&art))).await;
    for r in results {
        let p = r.expect("concurrent download should succeed");
        assert_eq!(std::fs::read_to_string(p).unwrap(), body);
    }

    assert_eq!(server.count("GET", "/dir/foo.jar"), 1);
    assert_eq!(server.count("HEAD", "/dir/foo.jar"), 0);
    assert!(logger.removed_urls.lock().unwrap().is_empty());

    let layout = dir_layout(cache.local_file(&url, None).unwrap().parent().unwrap());
    assert!(
        !layout
            .iter()
            .any(|n| n.ends_with(".lock") || n.ends_with(".part")),
        "leftover lock or part files: {layout:?}"
    );
}

#[tokio::test]
async fn watches_external_file_lock_until_owner_finishes() {
    let content = b"externally downloaded artifact payload".to_vec();
    let c_clone = content.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/dir/ext.jar" => MockResponse::ok(c_clone.clone()),
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    let logger = Arc::new(RecordingLogger::default());
    let cache = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_shared_logger(Arc::clone(&logger) as Arc<dyn rustier_cache::CacheLogger>);

    let url = format!("{}/dir/ext.jar", server.base_url);
    let target = cache.local_file(&url, None).unwrap();
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(temporary_file(&target), &content[..8]).unwrap();

    let ext_lock = try_acquire_file_lock(&cache_dir, &target)
        .unwrap()
        .expect("external lock should be available");

    let target_c = target.clone();
    let content_c = content.clone();
    let owner_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        std::fs::write(&target_c, &content_c).unwrap();
        ext_lock.release().await;
    });

    let watched_path = cache.file(&Artifact::new(&url)).await.unwrap();
    owner_handle.await.unwrap();

    assert_eq!(std::fs::read(watched_path).unwrap(), content);
    // Must not start its own GET because external owner already wrote the file!
    assert_eq!(server.count("GET", "/dir/ext.jar"), 0);
    assert!(!logger.watched_urls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn file_urls_and_end_to_end_maven_resolution_with_file_cache() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Direct file:// URL and local_artifacts_should_be_cached = true
    let local_file_path = tmp.path().join("local-repo/example.txt");
    std::fs::create_dir_all(local_file_path.parent().unwrap()).unwrap();
    std::fs::write(&local_file_path, b"local payload").unwrap();
    let file_url = url::Url::from_file_path(&local_file_path)
        .unwrap()
        .to_string();

    let direct_cache = FileCache::with_location(tmp.path().join("cache-direct"));
    let direct = direct_cache.file(&Artifact::new(&file_url)).await.unwrap();
    assert_eq!(direct, local_file_path);

    let cached_local_cache = FileCache::with_location(tmp.path().join("cache-local"))
        .with_local_artifacts_should_be_cached(true);
    let copied = cached_local_cache
        .file(&Artifact::new(&file_url))
        .await
        .unwrap();
    assert!(copied.starts_with(cached_local_cache.location()));
    assert_eq!(std::fs::read_to_string(copied).unwrap(), "local payload");

    // 2. End-to-end ResolutionProcess over HTTP MavenRepository backed by FileCache as ArtifactFetch
    let app_pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>app</artifactId>
    <version>1.0.0</version>
    <dependencies>
        <dependency>
            <groupId>com.example</groupId>
            <artifactId>lib</artifactId>
            <version>2.0.0</version>
        </dependency>
    </dependencies>
</project>"#;
    let lib_pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>lib</artifactId>
    <version>2.0.0</version>
</project>"#;

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/maven2/com/example/app/1.0.0/app-1.0.0.pom" => MockResponse::ok(app_pom),
        "/maven2/com/example/lib/2.0.0/lib-2.0.0.pom" => MockResponse::ok(lib_pom),
        _ => MockResponse::not_found(),
    })
    .await;

    let cache = FileCache::with_location(tmp.path().join("cache-e2e")).with_checksums(vec![None]);
    let repo: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/maven2", server.base_url)));
    let repos = vec![repo];

    let root = rustier_core::Dependency::new(
        Module::new(Organization::new("com.example"), ModuleName::new("app")),
        VersionConstraint::new("1.0.0"),
    );
    let init = ResolutionInputs::new().with_root_dependencies(vec![root]);
    let done =
        ResolutionProcess::new(init)
            .run_async(
                |batch| {
                    let repos = repos.clone();
                    let cache = cache.clone();
                    async move {
                        ResolutionProcess::fetch_from_repositories(&repos, &cache, batch).await
                    }
                },
                rustier_core::DEFAULT_MAX_ITERATIONS,
            )
            .await;

    assert!(done.is_done());
    assert!(done.errors().is_empty());
    let retained = done.retained_versions();
    assert_eq!(
        retained[&Module::new(Organization::new("com.example"), ModuleName::new("app"))],
        Version::new("1.0.0")
    );
    assert_eq!(
        retained[&Module::new(Organization::new("com.example"), ModuleName::new("lib"))],
        Version::new("2.0.0")
    );
}

#[tokio::test]
async fn separate_file_cache_instances_sharing_location_coalesce_downloads() {
    let body = "shared across separate FileCache instances ".repeat(12);
    let body_c = body.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/shared/item.jar" if req.method == "HEAD" => MockResponse::ok(body_c.as_bytes().to_vec()),
        "/shared/item.jar" => {
            MockResponse::ok(body_c.as_bytes().to_vec()).with_delay(Duration::from_millis(200))
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("shared-cache");

    let c1 = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    let c2 = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);

    let url = format!("{}/shared/item.jar", server.base_url);
    let art = Artifact::new(&url);
    let (r1, r2) = tokio::join!(c1.file(&art), c2.file(&art));
    assert_eq!(std::fs::read_to_string(r1.unwrap()).unwrap(), body);
    assert_eq!(std::fs::read_to_string(r2.unwrap()).unwrap(), body);
    assert_eq!(server.count("GET", "/shared/item.jar"), 1);
    assert_eq!(server.count("HEAD", "/shared/item.jar"), 0);
}

#[tokio::test]
async fn concurrent_force_download_on_stale_grown_file_waits_for_new_body() {
    let new_body = "brand new much longer artifact payload ".repeat(10);
    let new_body_c = new_body.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/grow/lib.jar" if req.method == "HEAD" => MockResponse::ok(new_body_c.as_bytes().to_vec()),
        "/grow/lib.jar" => {
            MockResponse::ok(new_body_c.as_bytes().to_vec()).with_delay(Duration::from_millis(250))
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    let url = format!("{}/grow/lib.jar", server.base_url);
    let art = Artifact::new(&url);
    let local_path = rustier_cache::local_file(&url, &cache_dir, None, false).unwrap();
    std::fs::create_dir_all(local_path.parent().unwrap()).unwrap();
    std::fs::write(&local_path, b"old").unwrap();

    let c1 = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::ForceDownload]);
    let c2 = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::ForceDownload]);

    let (r1, r2) = tokio::join!(c1.file(&art), c2.file(&art));
    let p1 = r1.expect("owner force download should succeed");
    let p2 = r2.expect("waiter should wait for completion instead of failing WrongLength on stale");
    assert_eq!(std::fs::read_to_string(&p1).unwrap(), new_body);
    assert_eq!(std::fs::read_to_string(&p2).unwrap(), new_body);
    assert_eq!(server.count("GET", "/grow/lib.jar"), 1);
}

#[tokio::test]
async fn concurrent_structure_locks_preserve_mutual_exclusion() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("lock-cache");
    let counter_path = tmp.path().join("counter.txt");

    let tasks = (0..16).map(|_| {
        let dir = cache_dir.clone();
        let counter = counter_path.clone();
        tokio::spawn(async move {
            with_structure_lock_async(dir, move || {
                let prev: u32 = std::fs::read_to_string(&counter)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                std::thread::sleep(Duration::from_millis(2));
                std::fs::write(&counter, (prev + 1).to_string())?;
                Ok(())
            })
            .await
        })
    });

    for res in join_all(tasks).await {
        res.unwrap().unwrap();
    }
    let final_val: u32 = std::fs::read_to_string(&counter_path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(final_val, 16);
}

#[tokio::test]
async fn concurrent_in_process_404_coalesces_to_single_get() {
    let server = MockServer::start(move |req| match req.path.as_str() {
        "/missing/delayed.pom" => MockResponse::not_found().with_delay(Duration::from_millis(200)),
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);

    let url = format!("{}/missing/delayed.pom", server.base_url);
    let art = Artifact::new(&url);
    let results = join_all((0..4).map(|_| cache.file(&art))).await;
    for res in results {
        let err = res.expect_err("all callers should fail with permanent NotFound");
        assert!(matches!(
            err,
            ArtifactError::NotFound {
                permanent: Some(true),
                ..
            }
        ));
    }
    assert_eq!(server.count("GET", "/missing/delayed.pom"), 1);
}

#[tokio::test]
async fn concurrent_unauthenticated_401_does_not_leak_to_authenticated_caller() {
    let payload = b"authenticated secret jar".to_vec();
    let payload_c = payload.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/private/secret.jar" => {
            if req.header("authorization") == Some("Basic dXNlcjpzZWNyZXQ=") {
                MockResponse::ok(payload_c.clone()).with_delay(Duration::from_millis(120))
            } else {
                MockResponse::status(401, Vec::new()).with_delay(Duration::from_millis(200))
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);

    let url = format!("{}/private/secret.jar", server.base_url);
    let unauth_art = Artifact::new(&url);
    let mut auth_art = Artifact::new(&url);
    let mut auth = rustier_core::Authentication::from_user_pass("user", "secret");
    auth.https_only = false;
    auth_art.authentication = Some(auth);

    let (unauth_res, auth_res) = tokio::join!(cache.file(&unauth_art), cache.file(&auth_art));
    assert!(matches!(
        unauth_res,
        Err(ArtifactError::Unauthorized { .. })
    ));
    let auth_path = auth_res.expect("authenticated caller should not receive leaked 401");
    assert_eq!(std::fs::read(auth_path).unwrap(), payload);
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_cache_location_coalesces_downloads_and_locks() {
    let body = "shared through symlinked cache root ".repeat(12);
    let body_c = body.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/sym/item.jar" => {
            MockResponse::ok(body_c.as_bytes().to_vec()).with_delay(Duration::from_millis(200))
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let real_dir = tmp.path().join("real-cache");
    std::fs::create_dir_all(&real_dir).unwrap();
    let link_dir = tmp.path().join("link-cache");
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();

    let c1 = FileCache::with_location(&real_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    let c2 = FileCache::with_location(&link_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);

    let url = format!("{}/sym/item.jar", server.base_url);
    let art = Artifact::new(&url);
    let (r1, r2) = tokio::join!(c1.file(&art), c2.file(&art));
    assert_eq!(std::fs::read_to_string(r1.unwrap()).unwrap(), body);
    assert_eq!(std::fs::read_to_string(r2.unwrap()).unwrap(), body);
    assert_eq!(server.count("GET", "/sym/item.jar"), 1);
}

#[test]
fn dropped_file_lock_during_runtime_shutdown_does_not_leak_lock_key() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    let target = cache_dir.join("https/example.com/item.jar");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let guard = try_acquire_file_lock(&cache_dir, &target)
            .unwrap()
            .expect("initial lock acquisition should succeed");
        tokio::spawn(async move {
            let _held = guard;
            futures_util::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
    });

    rt.shutdown_timeout(Duration::from_secs(1));

    let reacquired = try_acquire_file_lock(&cache_dir, &target)
        .unwrap()
        .expect("lock key should be cleaned up after runtime shutdown");
    drop(reacquired);
}
