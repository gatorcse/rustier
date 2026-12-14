mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MockCache, assert_resolution_clean, dep_, mod_, version_of};
use rustier::cache::{FixedClock, Ttl};
use rustier::core::{Module, ModuleName, Organization};
use rustier::versions::Latest;
use rustier::{
    CachePolicy, FileCache, MavenRepository, Repository, ResolutionError, ResolutionParams,
    Resolve, ScalaVersionPolicy, VersionConstraint, repositories,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

fn base_resolve() -> Resolve<MockCache> {
    Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
}

#[tokio::test]
async fn resolve_simple_and_blocking() {
    let res = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &ResolutionParams::new());

    #[cfg(feature = "blocking")]
    {
        let blocking_res = base_resolve()
            .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
            .run_blocking()
            .unwrap()
            .into_resolution();
        assert_eq!(blocking_res.retained_versions(), res.retained_versions());
    }
}

#[tokio::test]
async fn resolve_simple_sttp_with_forced_scala_3() {
    let params = ResolutionParams::new().with_scala_version("3.0.0-RC1");
    let res = base_resolve()
        .add_dependencies([dep_("com.softwaremill.sttp.client3:core_3.0.0-RC1:3.1.7")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("org.scala-lang:scala3-library_3.0.0-RC1")),
        Some("3.0.0-RC1".to_owned())
    );
}

#[tokio::test]
async fn resolve_force_scala_version() {
    let params = ResolutionParams::new().with_scala_version("2.12.7");
    let res = base_resolve()
        .add_dependencies([dep_("sh.almond:scala-kernel_2.12.7:0.2.2")])
        .add_repositories([Arc::new(repositories::jitpack()) as Arc<dyn Repository>])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("org.scala-lang:scala-library")),
        Some("2.12.7".to_owned())
    );
}

#[tokio::test]
async fn resolve_typelevel_scala() {
    let params = ResolutionParams::new()
        .with_scala_version("2.11.8")
        .with_typelevel(true);
    let res = base_resolve()
        .add_dependencies([dep_("com.lihaoyi:ammonite_2.11.8:1.6.3")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("org.typelevel:scala-library")),
        Some("2.11.8".to_owned())
    );
}

#[tokio::test]
async fn resolve_add_force_version() {
    let params = ResolutionParams::new()
        .with_scala_version("2.12.8")
        .add_force_version([
            (
                mod_("com.lihaoyi:upickle_2.12"),
                VersionConstraint::new("0.7.0"),
            ),
            (
                mod_("io.get-coursier:coursier_2.12"),
                VersionConstraint::new("1.1.0-M6"),
            ),
        ]);
    let res = base_resolve()
        .add_dependencies([dep_("com.lihaoyi:ammonite_2.12.8:1.6.3")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("com.lihaoyi:upickle_2.12")),
        Some("0.7.0".to_owned())
    );
    assert_eq!(
        version_of(&res, &mod_("io.get-coursier:coursier_2.12")),
        Some("1.1.0-M6".to_owned())
    );
}

#[tokio::test]
async fn resolve_latest_variants_and_interval_errors() {
    let resolve_latest = base_resolve().with_repositories([
        Arc::new(repositories::sonatype("snapshots")) as Arc<dyn Repository>,
        Arc::new(repositories::central()) as Arc<dyn Repository>,
    ]);

    for coord in [
        "com.chuusai:shapeless_2.12:latest.integration",
        "com.chuusai:shapeless_2.12:latest.release",
        "com.chuusai:shapeless_2.12:LATEST",
        "com.chuusai:shapeless_2.12:RELEASE",
    ] {
        let res = resolve_latest
            .clone()
            .add_dependencies([dep_(coord)])
            .run()
            .await
            .unwrap()
            .into_resolution();
        assert_resolution_clean(&res, &ResolutionParams::new());
    }

    let res_latest = resolve_latest
        .clone()
        .add_dependencies([dep_("com.chuusai:shapeless_2.12:LATEST")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(
        res_latest
            .root_dependencies()
            .iter()
            .map(|d| d.version_constraint.latest())
            .collect::<Vec<_>>(),
        vec![Some(Latest::Integration)]
    );

    let res_release = resolve_latest
        .clone()
        .add_dependencies([dep_("com.chuusai:shapeless_2.12:RELEASE")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(
        res_release
            .root_dependencies()
            .iter()
            .map(|d| d.version_constraint.latest())
            .collect::<Vec<_>>(),
        vec![Some(Latest::Release)]
    );

    let res_stable = resolve_latest
        .clone()
        .add_dependencies([dep_("com.lihaoyi:ammonite_2.12.8:latest.stable")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    let amm_ver = version_of(&res_stable, &mod_("com.lihaoyi:ammonite_2.12.8")).unwrap();
    assert_eq!(amm_ver.split('.').count(), 3);
    assert!(!amm_ver.contains('-'));
    assert_resolution_clean(&res_stable, &ResolutionParams::new());

    let res_in = resolve_latest
        .clone()
        .add_dependencies([
            dep_("com.chuusai:shapeless_2.10:latest.release"),
            dep_("com.chuusai:shapeless_2.10:2.3+"),
        ])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res_in, &ResolutionParams::new());

    let err = resolve_latest
        .add_dependencies([
            dep_("com.chuusai:shapeless_2.10:latest.release"),
            dep_("com.chuusai:shapeless_2.10:[2.3.0,2.3.3)"),
        ])
        .run()
        .await
        .expect_err("expected interval mismatch error");

    match err {
        ResolutionError::CantDownloadModule {
            module,
            per_repository_errors,
            ..
        } => {
            assert_eq!(*module, mod_("com.chuusai:shapeless_2.10"));
            assert!(
                per_repository_errors
                    .iter()
                    .any(|failure| failure.error.to_string().trim()
                        == "not found: No version for latest.release available in [2.3.0,2.3.3)")
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn resolve_exclusions_boms_and_iteration_limit() {
    let params = ResolutionParams::new().add_exclusions([(
        Organization::new("org.scala-lang"),
        ModuleName::new("scala-reflect"),
    )]);
    let res = base_resolve()
        .add_dependencies([dep_("io.argonaut:argonaut_2.12:6.2.2")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &params);
    assert!(version_of(&res, &mod_("org.scala-lang:scala-reflect")).is_none());

    let res_bom = base_resolve()
        .add_bom(
            Module::new(
                Organization::new("org.apache.logging.log4j"),
                ModuleName::new("log4j-bom"),
            ),
            VersionConstraint::new("2.23.1"),
        )
        .add_dependencies([dep_("org.apache.logging.log4j:log4j-api")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res_bom, &ResolutionParams::new());
    assert_eq!(
        version_of(&res_bom, &mod_("org.apache.logging.log4j:log4j-api")),
        Some("2.23.1".to_owned())
    );

    let err_iter = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .map_resolution_params(|p| p.with_max_iterations(1))
        .run()
        .await
        .expect_err("expected max iteration error");
    assert!(matches!(
        err_iter,
        ResolutionError::MaximumIterationReached { .. }
    ));
}

#[derive(Clone, Debug)]
struct RepoHttpResponse {
    status: u16,
    body: String,
    last_modified: Option<String>,
}

impl RepoHttpResponse {
    fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            last_modified: None,
        }
    }

    fn with_last_modified(mut self, lm: impl Into<String>) -> Self {
        self.last_modified = Some(lm.into());
        self
    }
}

struct CountingRepoServer {
    base_url: String,
    routes: Arc<Mutex<HashMap<String, RepoHttpResponse>>>,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    task: JoinHandle<()>,
}

impl CountingRepoServer {
    async fn start(initial_routes: HashMap<String, RepoHttpResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind counting repo listener");
        let addr = listener.local_addr().expect("local_addr");
        let routes = Arc::new(Mutex::new(initial_routes));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let routes_c = Arc::clone(&routes);
        let requests_c = Arc::clone(&requests);

        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = Arc::clone(&routes_c);
                let requests = Arc::clone(&requests_c);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(4096);
                    let mut tmp = [0u8; 1024];
                    loop {
                        match stream.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buf);
                    let mut parts = text.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts
                        .next()
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/")
                        .to_owned();
                    requests
                        .lock()
                        .unwrap()
                        .push((method.clone(), path.clone()));

                    let resp = routes.lock().unwrap().get(&path).cloned();
                    match resp {
                        Some(r) => {
                            let reason = if r.status == 200 { "OK" } else { "Error" };
                            let mut head = format!("HTTP/1.1 {} {reason}\r\n", r.status);
                            if let Some(lm) = &r.last_modified {
                                head.push_str(&format!("Last-Modified: {lm}\r\n"));
                            }
                            head.push_str(&format!(
                                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                                r.body.len()
                            ));
                            let _ = stream.write_all(head.as_bytes()).await;
                            if method != "HEAD" && !r.body.is_empty() {
                                let _ = stream.write_all(r.body.as_bytes()).await;
                            }
                        }
                        None => {
                            let head = "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(head.as_bytes()).await;
                            if method != "HEAD" {
                                let _ = stream.write_all(b"not found").await;
                            }
                        }
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            routes,
            requests,
            task,
        }
    }

    fn set_route(&self, path: impl Into<String>, resp: RepoHttpResponse) {
        self.routes.lock().unwrap().insert(path.into(), resp);
    }

    fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }

    fn reset(&self) {
        self.requests.lock().unwrap().clear();
    }
}

impl Drop for CountingRepoServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn simple_pom(
    group: &str,
    artifact: &str,
    version: &str,
    dep: Option<(&str, &str, &str)>,
) -> String {
    let deps_xml = match dep {
        Some((dg, da, dv)) => format!(
            "<dependencies><dependency><groupId>{dg}</groupId><artifactId>{da}</artifactId><version>{dv}</version></dependency></dependencies>"
        ),
        None => String::new(),
    };
    format!(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>{group}</groupId>
  <artifactId>{artifact}</artifactId>
  <version>{version}</version>
  {deps_xml}
</project>"#
    )
}

#[tokio::test]
async fn multipass_cached_pom_under_repo2_makes_zero_requests_to_repo1() {
    let server1 = CountingRepoServer::start(HashMap::new()).await;
    let mut routes2 = HashMap::new();
    routes2.insert(
        "/m2/com/example/multi/1.0.0/multi-1.0.0.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom(
            "com.example",
            "multi",
            "1.0.0",
            Some(("com.example", "leaf-two", "1.0.0")),
        )),
    );
    routes2.insert(
        "/m2/com/example/leaf-two/1.0.0/leaf-two-1.0.0.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom("com.example", "leaf-two", "1.0.0", None)),
    );
    let server2 = CountingRepoServer::start(routes2).await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(vec![None])
        .with_cache_policies(vec![
            CachePolicy::LocalUpdateChanging,
            CachePolicy::FetchMissing,
        ]);

    let repo1: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/m2", server1.base_url)));
    let repo2: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/m2", server2.base_url)));

    // 1. Cold run populates cache from repo2 after repo1 misses.
    let res1 = Resolve::with_cache(cache.clone())
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo1), Arc::clone(&repo2)])
        .add_dependencies([dep_("com.example:multi:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res1, &ResolutionParams::new());
    assert!(!server1.requests().is_empty());
    assert!(!server2.requests().is_empty());

    // Even if repo1 later gains a different POM, pass 0 (LocalUpdateChanging) hits repo2 locally first.
    server1.set_route(
        "/m2/com/example/multi/1.0.0/multi-1.0.0.pom",
        RepoHttpResponse::ok(simple_pom(
            "com.example",
            "multi",
            "1.0.0",
            Some(("com.example", "leaf-one", "1.0.0")),
        )),
    );
    server1.reset();
    server2.reset();

    // 2. Warm run must hit repo2's cached POM on pass 0 and make 0 HTTP requests to repo1.
    let res2 = Resolve::with_cache(cache)
        .no_mirrors()
        .with_repositories(vec![repo1, repo2])
        .add_dependencies([dep_("com.example:multi:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res2, &ResolutionParams::new());
    assert!(
        server1.requests().is_empty(),
        "expected 0 HTTP requests to repo1, got {:?}",
        server1.requests()
    );
    assert!(
        server2.requests().is_empty(),
        "expected 0 HTTP requests to repo2, got {:?}",
        server2.requests()
    );
    assert_eq!(
        version_of(&res2, &mod_("com.example:leaf-two")),
        Some("1.0.0".to_owned())
    );
    assert!(version_of(&res2, &mod_("com.example:leaf-one")).is_none());
}

#[tokio::test]
async fn multipass_offline_local_only_multirepo_behavior() {
    let server1 = CountingRepoServer::start(HashMap::new()).await;
    let mut routes2 = HashMap::new();
    routes2.insert(
        "/m2/com/example/offline-hit/1.0.0/offline-hit-1.0.0.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom("com.example", "offline-hit", "1.0.0", None)),
    );
    let server2 = CountingRepoServer::start(routes2).await;

    let tmp = tempfile::tempdir().unwrap();
    let seed_cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(vec![None])
        .with_cache_policies(vec![CachePolicy::FetchMissing]);

    let repo1: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/m2", server1.base_url)));
    let repo2: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/m2", server2.base_url)));

    let seeded = Resolve::with_cache(seed_cache)
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo1), Arc::clone(&repo2)])
        .add_dependencies([dep_("com.example:offline-hit:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&seeded, &ResolutionParams::new());

    server1.reset();
    server2.reset();

    let offline_cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(vec![None])
        .with_cache_policies(vec![CachePolicy::LocalOnly]);

    // Cached in repo2 resolves cleanly offline with 0 HTTP requests.
    let res_ok = Resolve::with_cache(offline_cache.clone())
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo1), Arc::clone(&repo2)])
        .add_dependencies([dep_("com.example:offline-hit:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res_ok, &ResolutionParams::new());
    assert!(server1.requests().is_empty());
    assert!(server2.requests().is_empty());

    // Missing from both repos fails cleanly offline with 0 HTTP requests.
    let err = Resolve::with_cache(offline_cache)
        .no_mirrors()
        .with_repositories(vec![repo1, repo2])
        .add_dependencies([dep_("com.example:offline-miss:1.0.0")])
        .run()
        .await
        .expect_err("expected offline miss error");
    assert!(matches!(err, ResolutionError::CantDownloadModule { .. }));
    assert!(server1.requests().is_empty());
    assert!(server2.requests().is_empty());
}

#[tokio::test]
async fn multipass_update_changing_refreshes_expired_metadata_and_snapshot_pom() {
    const SEED_MILLIS: u64 = 1_704_110_400_000;
    const STALE_MILLIS: u64 = SEED_MILLIS + 25 * 3600 * 1000;
    const TTL: Duration = Duration::from_secs(24 * 3600);
    const LAST_MOD_1: &str = "Sun, 01 Jan 2023 00:00:00 GMT";
    const LAST_MOD_2: &str = "Thu, 01 Jun 2023 00:00:00 GMT";

    let server1 = CountingRepoServer::start(HashMap::new()).await;
    let mut routes2 = HashMap::new();
    routes2.insert(
        "/m2/com/example/snap/maven-metadata.xml".to_owned(),
        RepoHttpResponse::ok(
            r#"<metadata>
  <groupId>com.example</groupId>
  <artifactId>snap</artifactId>
  <versioning>
    <latest>1.0-SNAPSHOT</latest>
    <versions><version>1.0-SNAPSHOT</version></versions>
  </versioning>
</metadata>"#,
        )
        .with_last_modified(LAST_MOD_1),
    );
    routes2.insert(
        "/m2/com/example/snap/1.0-SNAPSHOT/snap-1.0-SNAPSHOT.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom(
            "com.example",
            "snap",
            "1.0-SNAPSHOT",
            Some(("com.example", "dep-a", "1.0.0")),
        ))
        .with_last_modified(LAST_MOD_1),
    );
    routes2.insert(
        "/m2/com/example/dep-a/1.0.0/dep-a-1.0.0.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom("com.example", "dep-a", "1.0.0", None)),
    );
    routes2.insert(
        "/m2/com/example/dep-b/1.0.0/dep-b-1.0.0.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom("com.example", "dep-b", "1.0.0", None)),
    );
    routes2.insert(
        "/m2/com/example/dep-c/1.0.0/dep-c-1.0.0.pom".to_owned(),
        RepoHttpResponse::ok(simple_pom("com.example", "dep-c", "1.0.0", None)),
    );
    let server2 = CountingRepoServer::start(routes2).await;

    let tmp = tempfile::tempdir().unwrap();
    let base_cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(vec![None])
        .with_ttl(Some(Ttl::Finite(TTL)))
        .with_cache_policies(vec![CachePolicy::UpdateChanging, CachePolicy::FetchMissing]);

    let repo1: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/m2", server1.base_url)));
    let repo2: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/m2", server2.base_url)));

    // 1. Seed both latest.integration (maven-metadata.xml) and 1.0-SNAPSHOT POM at SEED_MILLIS.
    let seed_cache = base_cache
        .clone()
        .with_clock(FixedClock::from_epoch_millis(SEED_MILLIS));
    let res1 = Resolve::with_cache(seed_cache)
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo1), Arc::clone(&repo2)])
        .add_dependencies([dep_("com.example:snap:latest.integration")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res1, &ResolutionParams::new());
    assert_eq!(
        version_of(&res1, &mod_("com.example:dep-a")),
        Some("1.0.0".to_owned())
    );

    // 2. Update 1.0-SNAPSHOT POM (to dep-b) and maven-metadata.xml (to 2.0-SNAPSHOT -> dep-c).
    server2.set_route(
        "/m2/com/example/snap/1.0-SNAPSHOT/snap-1.0-SNAPSHOT.pom",
        RepoHttpResponse::ok(simple_pom(
            "com.example",
            "snap",
            "1.0-SNAPSHOT",
            Some(("com.example", "dep-b", "1.0.0")),
        ))
        .with_last_modified(LAST_MOD_2),
    );
    server2.set_route(
        "/m2/com/example/snap/maven-metadata.xml",
        RepoHttpResponse::ok(
            r#"<metadata>
  <groupId>com.example</groupId>
  <artifactId>snap</artifactId>
  <versioning>
    <latest>2.0-SNAPSHOT</latest>
    <versions>
      <version>1.0-SNAPSHOT</version>
      <version>2.0-SNAPSHOT</version>
    </versions>
  </versioning>
</metadata>"#,
        )
        .with_last_modified(LAST_MOD_2),
    );
    server2.set_route(
        "/m2/com/example/snap/2.0-SNAPSHOT/snap-2.0-SNAPSHOT.pom",
        RepoHttpResponse::ok(simple_pom(
            "com.example",
            "snap",
            "2.0-SNAPSHOT",
            Some(("com.example", "dep-c", "1.0.0")),
        ))
        .with_last_modified(LAST_MOD_2),
    );

    let stale_cache = base_cache.with_clock(FixedClock::from_epoch_millis(STALE_MILLIS));
    server1.reset();
    server2.reset();

    // 3a. Expired cached -SNAPSHOT POM refreshes via HEAD + GET under UpdateChanging.
    let res_snap = Resolve::with_cache(stale_cache.clone())
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo1), Arc::clone(&repo2)])
        .add_dependencies([dep_("com.example:snap:1.0-SNAPSHOT")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res_snap, &ResolutionParams::new());
    assert_eq!(
        version_of(&res_snap, &mod_("com.example:dep-b")),
        Some("1.0.0".to_owned())
    );
    assert!(version_of(&res_snap, &mod_("com.example:dep-a")).is_none());
    let reqs_snap = server2.requests();
    assert!(reqs_snap.contains(&(
        "HEAD".to_owned(),
        "/m2/com/example/snap/1.0-SNAPSHOT/snap-1.0-SNAPSHOT.pom".to_owned()
    )));
    assert!(reqs_snap.contains(&(
        "GET".to_owned(),
        "/m2/com/example/snap/1.0-SNAPSHOT/snap-1.0-SNAPSHOT.pom".to_owned()
    )));

    server1.reset();
    server2.reset();

    // 3b. Expired cached maven-metadata.xml refreshes under UpdateChanging and picks 2.0-SNAPSHOT.
    let res_latest = Resolve::with_cache(stale_cache)
        .no_mirrors()
        .with_repositories(vec![repo1, repo2])
        .add_dependencies([dep_("com.example:snap:latest.integration")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res_latest, &ResolutionParams::new());
    assert_eq!(
        version_of(&res_latest, &mod_("com.example:snap")),
        Some("2.0-SNAPSHOT".to_owned())
    );
    assert_eq!(
        version_of(&res_latest, &mod_("com.example:dep-c")),
        Some("1.0.0".to_owned())
    );
    let reqs_latest = server2.requests();
    assert!(reqs_latest.contains(&(
        "HEAD".to_owned(),
        "/m2/com/example/snap/maven-metadata.xml".to_owned()
    )));
    assert!(reqs_latest.contains(&(
        "GET".to_owned(),
        "/m2/com/example/snap/maven-metadata.xml".to_owned()
    )));
}

#[test]
fn scala_version_policy_and_resolution_params_getters() {
    let default_params = ResolutionParams::new();
    assert_eq!(
        default_params.scala_version_policy(),
        ScalaVersionPolicy::Auto
    );
    assert!(!default_params.do_force_scala_version());
    assert!(!default_params.override_full_suffix());
    assert!(!default_params.use_system_os_info());
    assert!(!default_params.use_system_jdk_version());
    assert_eq!(default_params.keep_provided_dependencies(), None);
    assert_eq!(default_params.force_dep_mgmt_versions(), None);
    assert_eq!(default_params.enable_dependency_overrides(), None);

    let auto_with_sv = ResolutionParams::new().with_scala_version("2.13.14");
    assert_eq!(
        auto_with_sv.scala_version_policy(),
        ScalaVersionPolicy::Auto
    );
    assert!(auto_with_sv.do_force_scala_version());

    let preserved = ResolutionParams::new()
        .with_scala_version("2.13.14")
        .with_scala_version_policy(ScalaVersionPolicy::Preserve);
    assert_eq!(
        preserved.scala_version_policy(),
        ScalaVersionPolicy::Preserve
    );
    assert!(!preserved.do_force_scala_version());

    let forced_no_sv = ResolutionParams::new().with_scala_version_policy(ScalaVersionPolicy::Force);
    assert_eq!(
        forced_no_sv.scala_version_policy(),
        ScalaVersionPolicy::Force
    );
    assert!(forced_no_sv.do_force_scala_version());

    let via_bool_true = ResolutionParams::new().with_force_scala_version(true);
    assert_eq!(
        via_bool_true.scala_version_policy(),
        ScalaVersionPolicy::Force
    );
    assert!(via_bool_true.do_force_scala_version());

    let via_bool_false = ResolutionParams::new()
        .with_scala_version("2.13.14")
        .with_force_scala_version(false);
    assert_eq!(
        via_bool_false.scala_version_policy(),
        ScalaVersionPolicy::Preserve
    );
    assert!(!via_bool_false.do_force_scala_version());

    let configured = ResolutionParams::new()
        .with_keep_optional_dependencies(true)
        .with_max_iterations(42)
        .with_override_full_suffix(true)
        .with_keep_provided_dependencies(true)
        .with_force_dep_mgmt_versions(false)
        .with_enable_dependency_overrides(true)
        .with_ignore_optional_from_dep_mgmt(true);
    assert!(configured.keep_optional_dependencies());
    assert_eq!(configured.max_iterations(), 42);
    assert!(configured.override_full_suffix());
    assert_eq!(configured.keep_provided_dependencies(), Some(true));
    assert_eq!(configured.force_dep_mgmt_versions(), Some(false));
    assert_eq!(configured.enable_dependency_overrides(), Some(true));
    assert!(configured.ignore_optional_from_dep_mgmt());
    assert!(configured.force_versions().is_empty());
    assert!(configured.forced_properties().is_empty());
    assert!(configured.profiles().is_empty());
    assert!(configured.scala_version().is_none());
    assert!(!configured.typelevel());
    assert!(configured.rules().is_empty());
    assert!(configured.reconciliation().is_empty());
    assert!(configured.properties().is_empty());
    assert!(configured.exclusions().is_empty());
    assert!(configured.os_info().is_none());
    assert!(configured.jdk_version().is_none());
    assert!(configured.scala_organization_override().is_none());
    let _ = configured.default_configuration();
}
