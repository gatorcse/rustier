mod common;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::TestHttpServer;
use rustier::core::Authentication;
use rustier::routing::{Lookup, RepositoryRouting, Selection, SourceId};
use rustier::{
    CachePolicy, FileCache, MavenMirror, MavenRepository, Mirror, Module, PomLastModifiedError,
    Resolver, Version,
};

const HEADER: &str = "Last-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n";
const A: &str = "/a/org/example/lib/1/lib-1.pom";
const B: &str = "/b/org/example/lib/1/lib-1.pom";
const POM: &[u8] = b"<project><modelVersion>4.0.0</modelVersion><groupId>org.example</groupId><artifactId>lib</artifactId><version>1</version><packaging>pom</packaging></project>";

fn date() -> Option<SystemTime> {
    Some(UNIX_EPOCH + Duration::from_secs(1_445_412_480))
}

fn module() -> Module {
    "org.example:lib".parse().unwrap()
}

fn cache(dir: &tempfile::TempDir) -> FileCache {
    FileCache::with_location(dir.path())
        .with_checksums([None])
        .with_retry(0)
}

fn routes(server: &TestHttpServer) -> RepositoryRouting {
    RepositoryRouting::new(["a", "b"].map(|name| {
        (
            SourceId::new(name),
            MavenRepository::new(format!("{}/{name}", server.base_url)),
        )
    }))
    .unwrap()
}

#[tokio::test]
async fn lazy_head_is_shared_and_persists_without_downloading_a_pom() {
    let http = TestHttpServer::with_handler(|_, _, _| (200, HEADER.into(), POM.to_vec()));
    let dir = tempfile::tempdir().unwrap();
    let query = |cache| {
        Resolver::with_cache(cache)
            .with_routing(routes(&http))
            .pom_last_modified(module(), Version::new("1"))
    };
    let requests = (0..20).map(|_| query(cache(&dir))).collect::<Vec<_>>();
    assert!(http.requests().is_empty());
    for result in futures_util::future::join_all(requests.iter().map(|q| q.run())).await {
        assert_eq!(result.unwrap(), date());
    }
    assert_eq!(query(cache(&dir)).run().await.unwrap(), date());
    let offline = cache(&dir).with_cache_policies([CachePolicy::LocalOnly]);
    assert_eq!(query(offline.clone()).run().await.unwrap(), date());
    assert_eq!(
        query(offline.clone())
            .with_source(SourceId::new("b"))
            .run()
            .await
            .unwrap(),
        None
    );
    assert!(
        !offline
            .local_file(&format!("{}{A}", http.base_url), None)
            .unwrap()
            .exists()
    );
    assert_eq!(http.requests(), [format!("HEAD {A}")]);
    assert_eq!(
        query(cache(&dir).with_cache_policies([CachePolicy::ForceDownload]))
            .run()
            .await
            .unwrap(),
        date()
    );
    assert_eq!(http.requests().len(), 2);
}

#[tokio::test]
async fn selected_pom_only_root_reuses_winning_get_across_resolvers() {
    let http = TestHttpServer::with_handler(|_, path, _| match path {
        B => (200, HEADER.into(), POM.to_vec()),
        _ => (404, String::new(), vec![]),
    });
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::with_cache(cache(&dir)).with_routing(routes(&http));
    let result = resolver
        .resolve(["org.example:lib:1".parse().unwrap()])
        .run()
        .await
        .unwrap();
    let other = Resolver::with_cache(cache(&dir)).with_routing(routes(&http));
    assert_eq!(
        other
            .selected_pom_last_modified(result.resolution(), &module())
            .await
            .unwrap(),
        date()
    );
    assert_eq!(http.requests(), [format!("GET {A}"), format!("GET {B}")]);
    let wrong = Resolver::with_cache(cache(&dir))
        .with_routing(routes(&http).with_selector(|_, _| Selection::only([SourceId::new("a")])));
    assert!(matches!(
        wrong
            .selected_pom_last_modified(result.resolution(), &module())
            .await,
        Err(PomLastModifiedError::UnavailableSource)
    ));
    assert_eq!(http.requests().len(), 2);
}

#[tokio::test]
async fn missing_get_header_does_not_use_local_mtime_or_another_repository() {
    let http = TestHttpServer::with_handler(|method, path, _| match (method, path) {
        ("GET", A) => (200, String::new(), POM.to_vec()),
        ("HEAD", A) => (404, String::new(), vec![]),
        _ => (200, HEADER.into(), POM.to_vec()),
    });
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::with_cache(cache(&dir)).with_routing(routes(&http));
    let result = resolver
        .resolve(["org.example:lib:1".parse().unwrap()])
        .run()
        .await
        .unwrap();
    assert_eq!(http.requests(), [format!("GET {A}")]);
    assert_eq!(
        resolver
            .selected_pom_last_modified(result.resolution(), &module())
            .await
            .unwrap(),
        None
    );
    assert_eq!(http.requests(), [format!("GET {A}"), format!("HEAD {A}")]);
}

#[tokio::test]
async fn only_confirmed_absence_allows_fallback() {
    for status in [200, 401, 403, 404, 405, 410, 500, 501] {
        let http = TestHttpServer::with_handler(move |_, path, _| match path {
            A => (status, "Last-Modified: bad\r\n".into(), vec![]),
            _ => (200, HEADER.into(), vec![]),
        });
        let dir = tempfile::tempdir().unwrap();
        let resolver = Resolver::with_cache(cache(&dir)).with_routing(routes(&http));
        let query = resolver.pom_last_modified(module(), Version::new("1"));
        let result = query.run().await;
        match status {
            404 | 410 => {
                assert_eq!(result.unwrap(), date());
                assert_eq!(http.requests(), [format!("HEAD {A}"), format!("HEAD {B}")]);
                assert_eq!(
                    query.with_source(SourceId::new("a")).run().await.unwrap(),
                    None
                );
            }
            200 | 405 | 501 => assert_eq!(result.unwrap(), None),
            _ => {
                let Err(PomLastModifiedError::Transfer { repository, source }) = result else {
                    panic!("{result:?}")
                };
                assert_eq!(repository.as_str(), "a");
                assert_eq!(source.http_status(), Some(status));
            }
        }
        if !matches!(status, 404 | 410) {
            assert_eq!(http.requests(), [format!("HEAD {A}")]);
        }
    }
}

#[tokio::test]
async fn mirror_alias_must_be_eligible_for_this_exact_project() {
    let http = TestHttpServer::with_handler(|_, _, _| (200, HEADER.into(), vec![]));
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::with_cache(cache(&dir))
        .with_routing(routes(&http).with_selector(|_, op| {
            assert!(matches!(op,Lookup::Project(v) if v.as_str()=="1"));
            Selection::only([SourceId::new("b")])
        }))
        .add_mirror(Mirror::Maven(MavenMirror::new(
            format!("{}/mirror", http.base_url),
            ["*"],
        )));
    let query = resolver.pom_last_modified(module(), Version::new("1"));
    assert!(matches!(
        query.clone().with_source(SourceId::new("a")).run().await,
        Err(PomLastModifiedError::UnavailableSource)
    ));
    assert_eq!(
        query.with_source(SourceId::new("b")).run().await.unwrap(),
        date()
    );
    assert_eq!(
        http.requests(),
        ["HEAD /mirror/org/example/lib/1/lib-1.pom"]
    );
}

#[tokio::test]
async fn authentication_and_exact_versions_are_part_of_cache_identity() {
    let http = TestHttpServer::with_handler(|_, _, headers| {
        if headers
            .to_ascii_lowercase()
            .contains("authorization: basic ")
        {
            (200, HEADER.into(), vec![])
        } else {
            (403, String::new(), vec![])
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mut auth = Authentication::from_user_pass("user", "pass");
    auth.https_only = false;
    let repo = MavenRepository::new(format!("{}/a", http.base_url));
    let resolver = Resolver::with_cache(cache(&dir))
        .with_repositories([repo.clone().with_authentication(Some(auth))]);
    for v in ["1", "1.0"] {
        assert_eq!(
            resolver
                .pom_last_modified(module(), Version::new(v))
                .run()
                .await
                .unwrap(),
            date()
        );
    }
    assert!(matches!(
        resolver
            .pom_last_modified(module(), Version::new("[1,2)"))
            .run()
            .await,
        Err(PomLastModifiedError::InvalidVersion)
    ));
    let public = Resolver::with_cache(cache(&dir)).with_repositories([repo]);
    assert!(matches!(
        public
            .pom_last_modified(module(), Version::new("1"))
            .run()
            .await,
        Err(PomLastModifiedError::Transfer { .. })
    ));
    assert_eq!(
        http.requests(),
        [
            format!("HEAD {A}"),
            "HEAD /a/org/example/lib/1.0/lib-1.0.pom".into(),
            format!("HEAD {A}")
        ]
    );
}

#[tokio::test]
async fn publication_rerouting_cannot_change_the_selected_pom_origin() {
    let http = TestHttpServer::with_handler(|method, path, _| match (method, path) {
        ("GET", B) => (
            200,
            String::new(),
            String::from_utf8_lossy(POM)
                .replace("packaging>pom", "packaging>jar")
                .into_bytes(),
        ),
        ("GET", "/a/org/example/lib/1/lib-1.jar") => (200, String::new(), b"jar".to_vec()),
        ("HEAD", B) => (200, HEADER.into(), vec![]),
        _ => (403, String::new(), vec![]),
    });
    let dir = tempfile::tempdir().unwrap();
    let resolver =
        Resolver::with_cache(cache(&dir)).with_routing(routes(&http).with_selector(|_, op| {
            let name = if matches!(op, Lookup::Publication { .. }) {
                "a"
            } else {
                "b"
            };
            Selection::only([SourceId::new(name)])
        }));
    let result = resolver
        .fetch(["org.example:lib:1".parse().unwrap()])
        .run()
        .await
        .unwrap();
    assert_eq!(
        http.requests(),
        [
            format!("GET {B}"),
            "GET /a/org/example/lib/1/lib-1.jar".into()
        ]
    );
    assert_eq!(
        resolver
            .selected_pom_last_modified(result.resolution(), &module())
            .await
            .unwrap(),
        date()
    );
    assert_eq!(http.requests().last().unwrap(), &format!("HEAD {B}"));
}

#[tokio::test]
async fn timestamped_snapshot_uses_the_resolved_pom_filename() {
    const PREFIX: &str = "/a/org/example/lib/1-SNAPSHOT/";
    const FILE: &str = "lib-1-20260101.000000-1.pom";
    const METADATA: &[u8] = br"<metadata>
        <groupId>org.example</groupId><artifactId>lib</artifactId><version>1-SNAPSHOT</version>
        <versioning>
          <snapshot><timestamp>20260101.000000</timestamp><buildNumber>1</buildNumber></snapshot>
          <snapshotVersions><snapshotVersion>
            <extension>pom</extension><value>1-20260101.000000-1</value>
          </snapshotVersion></snapshotVersions>
        </versioning>
    </metadata>";
    let http = TestHttpServer::with_handler(|_, path, _| match path.strip_prefix(PREFIX) {
        Some("maven-metadata.xml") => (200, String::new(), METADATA.to_vec()),
        Some(FILE) => (
            200,
            HEADER.into(),
            String::from_utf8_lossy(POM)
                .replace("<version>1<", "<version>1-SNAPSHOT<")
                .into_bytes(),
        ),
        _ => (404, String::new(), vec![]),
    });
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::with_cache(cache(&dir))
        .with_repositories([MavenRepository::new(format!("{}/a", http.base_url))]);
    let result = resolver
        .resolve(["org.example:lib:1-SNAPSHOT".parse().unwrap()])
        .run()
        .await
        .unwrap();
    let requests = http.requests();
    assert!(requests.contains(&format!("GET {PREFIX}{FILE}")));
    assert_eq!(
        resolver
            .selected_pom_last_modified(result.resolution(), &module())
            .await
            .unwrap(),
        date()
    );
    assert_eq!(http.requests(), requests);
}

#[tokio::test]
async fn listing_versions_never_probes_poms_and_local_files_have_no_http_time() {
    const LISTING: &[u8] = br"<metadata>
        <groupId>org.example</groupId><artifactId>lib</artifactId>
        <versioning><versions><version>1</version><version>2</version></versions></versioning>
    </metadata>";
    let http = TestHttpServer::with_handler(|_, _, _| (200, HEADER.into(), LISTING.to_vec()));
    let dir = tempfile::tempdir().unwrap();
    let resolver =
        Resolver::with_cache(cache(&dir)).with_repositories([MavenRepository::new(&http.base_url)]);
    let versions = resolver.versions(module()).run().await.unwrap();
    assert_eq!(versions.versions().unwrap().available.len(), 2);
    assert_eq!(http.requests(), ["GET /org/example/lib/maven-metadata.xml"]);
    let path = dir.path().join("org/example/lib/1/lib-1.pom");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, POM).unwrap();
    let local = resolver.with_repositories([MavenRepository::new(
        url::Url::from_directory_path(dir.path()).unwrap().as_str(),
    )]);
    assert_eq!(
        local
            .pom_last_modified(module(), Version::new("1"))
            .run()
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn expired_evidence_refreshes_and_a_missing_header_invalidates_it() {
    use rustier::cache::{FixedClock, Ttl};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let first = AtomicBool::new(true);
    let http = TestHttpServer::with_handler(move |_, _, _| {
        let header = if first.swap(false, Ordering::Relaxed) {
            HEADER
        } else {
            ""
        };
        (200, header.into(), vec![])
    });
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FixedClock::from_epoch_millis(1_600_000_000_000));
    let ttl = Duration::from_secs(60);
    let provider = cache(&dir)
        .with_shared_clock(clock.clone())
        .with_ttl(Some(Ttl::Finite(ttl)));
    let query = |cache| {
        Resolver::with_cache(cache)
            .with_routing(routes(&http))
            .pom_last_modified(module(), Version::new("1"))
    };
    assert_eq!(query(provider.clone()).run().await.unwrap(), date());
    clock.advance(ttl);
    assert_eq!(query(provider.clone()).run().await.unwrap(), None);
    assert_eq!(
        query(provider.with_cache_policies([CachePolicy::LocalOnly]))
            .run()
            .await
            .unwrap(),
        None
    );
    assert_eq!(http.requests(), [format!("HEAD {A}"), format!("HEAD {A}")]);
}

#[tokio::test]
async fn unsupported_head_preserves_get_evidence_offline_even_after_clock_rollback() {
    use rustier::cache::{FixedClock, Ttl};
    use std::sync::Arc;

    for status in [405, 501] {
        let http = TestHttpServer::with_handler(move |method, _, _| {
            if method == "GET" {
                (200, HEADER.into(), POM.to_vec())
            } else {
                (status, String::new(), vec![])
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FixedClock::from_epoch_millis(1_600_000_000_000));
        let ttl = Duration::from_secs(60);
        let provider = cache(&dir)
            .with_shared_clock(clock.clone())
            .with_ttl(Some(Ttl::Finite(ttl)));
        let resolver = Resolver::with_cache(provider.clone()).with_routing(routes(&http));
        let result = resolver
            .resolve(["org.example:lib:1".parse().unwrap()])
            .run()
            .await
            .unwrap();
        clock.advance(ttl);
        assert_eq!(
            resolver
                .selected_pom_last_modified(result.resolution(), &module())
                .await
                .unwrap(),
            None
        );
        let offline = Resolver::with_cache(provider.with_cache_policies([CachePolicy::LocalOnly]))
            .with_routing(routes(&http));
        let saved = offline.pom_last_modified(module(), Version::new("1"));
        assert_eq!(saved.run().await.unwrap(), date());
        clock.set_millis(1_599_999_999_000);
        assert_eq!(saved.run().await.unwrap(), date());
        assert_eq!(http.requests(), [format!("GET {A}"), format!("HEAD {A}")]);
    }
}
