mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use common::{MockResponse, MockServer};
use rustier_cache::{ArtifactError, CachePolicy, FileCache, FixedClock, Ttl};
use rustier_core::{Artifact, ArtifactFetch};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalState {
    Absent,
    Fresh,
    Stale,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteState {
    Same,
    Newer,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExpectedOutcome {
    Content(&'static str),
    NotFound,
    OfflineMiss,
    TooOld,
    Forbidden,
}

const SEED_MILLIS: u64 = 1_704_110_400_000; // 2024-01-01T12:00:00Z
const FRESH_MILLIS: u64 = SEED_MILLIS + 3_600 * 1000; // +1h
const STALE_MILLIS: u64 = SEED_MILLIS + 25 * 3600 * 1000; // +25h
const TTL: Duration = Duration::from_secs(24 * 3600);

const LAST_MOD_1: &str = "Sun, 01 Jan 2023 00:00:00 GMT";
const LAST_MOD_2: &str = "Thu, 01 Jun 2023 00:00:00 GMT";

async fn check_matrix(
    policy: CachePolicy,
    changing: bool,
    local: LocalState,
    remote: RemoteState,
    expected_requests: &[&str],
    expected_outcome: ExpectedOutcome,
) {
    let newer = Arc::new(AtomicBool::new(false));
    let found = Arc::new(AtomicBool::new(true));

    let newer_c = Arc::clone(&newer);
    let found_c = Arc::clone(&found);

    let server = MockServer::start(move |req| {
        if req.path != "/dir/foo.pom" || !found_c.load(Ordering::SeqCst) {
            return MockResponse::not_found();
        }
        let (body, lm) = if newer_c.load(Ordering::SeqCst) {
            ("second pom", LAST_MOD_2)
        } else {
            ("first pom", LAST_MOD_1)
        };
        MockResponse::ok(body).with_header("Last-Modified", lm)
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let url = format!("{}/dir/foo.pom", server.base_url);
    let base_cache = FileCache::with_location(tmp.path().join("cache"))
        .with_ttl(Some(Ttl::Finite(TTL)))
        .with_checksums(Vec::new());

    if local != LocalState::Absent {
        let seed_cache = base_cache
            .clone()
            .with_cache_policies(vec![CachePolicy::FetchMissing])
            .with_clock(FixedClock::from_epoch_millis(SEED_MILLIS));
        seed_cache.file(&Artifact::new(&url)).await.unwrap();
    }

    match remote {
        RemoteState::Same => {}
        RemoteState::Newer => newer.store(true, Ordering::SeqCst),
        RemoteState::Missing => found.store(false, Ordering::SeqCst),
    }

    server.reset();

    let now_millis = match local {
        LocalState::Absent | LocalState::Fresh => FRESH_MILLIS,
        LocalState::Stale => STALE_MILLIS,
    };

    let test_cache = base_cache
        .with_cache_policies(vec![policy])
        .with_clock(FixedClock::from_epoch_millis(now_millis));

    let mut artifact = Artifact::new(&url);
    artifact.changing = changing;

    let res = test_cache.file(&artifact).await;
    let methods = server.methods();
    let expected_methods: Vec<String> = expected_requests.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        methods, expected_methods,
        "policy={policy} changing={changing}"
    );

    match expected_outcome {
        ExpectedOutcome::Content(expected) => {
            let p = res.expect("expected cached file");
            assert_eq!(std::fs::read_to_string(p).unwrap(), expected);
        }
        ExpectedOutcome::NotFound => {
            assert!(
                matches!(
                    res,
                    Err(ArtifactError::NotFound {
                        http_status: Some(404),
                        ..
                    })
                ),
                "expected NotFound, got {res:?}"
            );
        }
        ExpectedOutcome::OfflineMiss => {
            assert!(
                matches!(res, Err(ArtifactError::OfflineMiss { .. })),
                "expected OfflineMiss, got {res:?}"
            );
        }
        ExpectedOutcome::TooOld => {
            assert!(
                matches!(res, Err(ArtifactError::FileTooOldOrNotFound { .. })),
                "expected FileTooOldOrNotFound, got {res:?}"
            );
        }
        ExpectedOutcome::Forbidden => {
            assert!(
                matches!(res, Err(ArtifactError::ForbiddenChangingArtifact { .. })),
                "expected ForbiddenChangingArtifact, got {res:?}"
            );
        }
    }
    let _ = UNIX_EPOCH;
}

#[tokio::test]
async fn policy_matrix_covers_all_12_policies() {
    // LocalOnly
    check_matrix(
        CachePolicy::LocalOnly,
        false,
        LocalState::Absent,
        RemoteState::Same,
        &[],
        ExpectedOutcome::OfflineMiss,
    )
    .await;
    check_matrix(
        CachePolicy::LocalOnly,
        false,
        LocalState::Fresh,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalOnly,
        true,
        LocalState::Stale,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;

    // LocalOnlyIfValid
    check_matrix(
        CachePolicy::LocalOnlyIfValid,
        true,
        LocalState::Absent,
        RemoteState::Same,
        &[],
        ExpectedOutcome::OfflineMiss,
    )
    .await;
    check_matrix(
        CachePolicy::LocalOnlyIfValid,
        true,
        LocalState::Fresh,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalOnlyIfValid,
        true,
        LocalState::Stale,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::TooOld,
    )
    .await;
    // Downgraded to LocalOnly for non-changing without check extra
    check_matrix(
        CachePolicy::LocalOnlyIfValid,
        false,
        LocalState::Stale,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;

    // LocalUpdateChanging
    check_matrix(
        CachePolicy::LocalUpdateChanging,
        true,
        LocalState::Absent,
        RemoteState::Same,
        &[],
        ExpectedOutcome::OfflineMiss,
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdateChanging,
        true,
        LocalState::Fresh,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdateChanging,
        true,
        LocalState::Stale,
        RemoteState::Same,
        &["HEAD"],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdateChanging,
        true,
        LocalState::Stale,
        RemoteState::Newer,
        &["HEAD", "GET"],
        ExpectedOutcome::Content("second pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdateChanging,
        false,
        LocalState::Stale,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;

    // LocalUpdate
    check_matrix(
        CachePolicy::LocalUpdate,
        false,
        LocalState::Absent,
        RemoteState::Same,
        &[],
        ExpectedOutcome::OfflineMiss,
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdate,
        false,
        LocalState::Fresh,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdate,
        false,
        LocalState::Stale,
        RemoteState::Same,
        &["HEAD"],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::LocalUpdate,
        false,
        LocalState::Stale,
        RemoteState::Newer,
        &["HEAD", "GET"],
        ExpectedOutcome::Content("second pom"),
    )
    .await;

    // UpdateChanging
    check_matrix(
        CachePolicy::UpdateChanging,
        true,
        LocalState::Absent,
        RemoteState::Same,
        &["GET"],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::UpdateChanging,
        true,
        LocalState::Fresh,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::UpdateChanging,
        true,
        LocalState::Stale,
        RemoteState::Newer,
        &["HEAD", "GET"],
        ExpectedOutcome::Content("second pom"),
    )
    .await;
    check_matrix(
        CachePolicy::UpdateChanging,
        false,
        LocalState::Stale,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;

    // Update
    check_matrix(
        CachePolicy::Update,
        false,
        LocalState::Absent,
        RemoteState::Same,
        &["GET"],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::Update,
        false,
        LocalState::Fresh,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::Update,
        false,
        LocalState::Stale,
        RemoteState::Same,
        &["HEAD"],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::Update,
        false,
        LocalState::Stale,
        RemoteState::Newer,
        &["HEAD", "GET"],
        ExpectedOutcome::Content("second pom"),
    )
    .await;

    // FetchMissing
    check_matrix(
        CachePolicy::FetchMissing,
        false,
        LocalState::Absent,
        RemoteState::Same,
        &["GET"],
        ExpectedOutcome::Content("first pom"),
    )
    .await;
    check_matrix(
        CachePolicy::FetchMissing,
        false,
        LocalState::Absent,
        RemoteState::Missing,
        &["GET"],
        ExpectedOutcome::NotFound,
    )
    .await;
    check_matrix(
        CachePolicy::FetchMissing,
        true,
        LocalState::Stale,
        RemoteState::Newer,
        &[],
        ExpectedOutcome::Content("first pom"),
    )
    .await;

    // ForceDownload
    check_matrix(
        CachePolicy::ForceDownload,
        false,
        LocalState::Fresh,
        RemoteState::Newer,
        &["GET"],
        ExpectedOutcome::Content("second pom"),
    )
    .await;

    // NoChanging*
    check_matrix(
        CachePolicy::NoChangingLocalOnly,
        true,
        LocalState::Fresh,
        RemoteState::Same,
        &[],
        ExpectedOutcome::Forbidden,
    )
    .await;
    check_matrix(
        CachePolicy::NoChangingLocalUpdate,
        true,
        LocalState::Fresh,
        RemoteState::Same,
        &[],
        ExpectedOutcome::Forbidden,
    )
    .await;
    check_matrix(
        CachePolicy::NoChangingFetchMissing,
        true,
        LocalState::Absent,
        RemoteState::Same,
        &[],
        ExpectedOutcome::Forbidden,
    )
    .await;
    check_matrix(
        CachePolicy::NoChangingForceDownload,
        true,
        LocalState::Absent,
        RemoteState::Same,
        &[],
        ExpectedOutcome::Forbidden,
    )
    .await;
}

#[tokio::test]
async fn cache_policies_and_fetch_text_per_policy_preserve_typed_errors_and_links() {
    let server = MockServer::start(|req| match req.path.as_str() {
        "/repo/ok.pom" => MockResponse::ok("<project/>").with_header("Last-Modified", LAST_MOD_1),
        "/repo/missing.pom" => MockResponse::not_found(),
        "/repo/unauth.pom" => MockResponse::status(401, "unauthorized")
            .with_header("WWW-Authenticate", "Basic realm=\"nexus\""),
        "/repo/forbidden.pom" => MockResponse::status(403, "forbidden"),
        "/repo/versions/" => MockResponse::ok(
            r#"<html><body><a href="1.0/">1.0/</a><a href="2.0/">2.0/</a></body></html>"#,
        ),
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_ttl(Some(Ttl::Finite(TTL)))
        .with_checksums(Vec::new())
        .with_clock(FixedClock::from_epoch_millis(SEED_MILLIS));

    // cache_policies() exposes defaults and custom policies
    assert_eq!(
        cache.cache_policies(),
        CachePolicy::default_policies().as_slice()
    );
    assert_eq!(cache.fetch_passes(), 2);

    let custom_policies = vec![CachePolicy::LocalOnly, CachePolicy::FetchMissing];
    let custom_cache = cache.clone().with_cache_policies(custom_policies.clone());
    assert_eq!(custom_cache.cache_policies(), custom_policies.as_slice());
    assert_eq!(custom_cache.fetch_passes(), 2);

    // 1. Local miss under LocalOnly -> OfflineMiss
    let ok_url = format!("{}/repo/ok.pom", server.base_url);
    let mut ok_art = Artifact::new(&ok_url);
    ok_art.changing = true;
    let err_local_miss = cache
        .fetch_text_per_policy(&ok_art, CachePolicy::LocalOnly)
        .await
        .expect_err("expected local miss");
    assert!(
        matches!(err_local_miss, ArtifactError::OfflineMiss { .. }),
        "expected OfflineMiss, got {err_local_miss:?}"
    );
    assert!(server.requests().is_empty());

    // 2. Remote 404 under FetchMissing -> NotFound { permanent: Some(true) }
    let missing_art = Artifact::new(format!("{}/repo/missing.pom", server.base_url));
    let err_remote_404 = cache
        .fetch_text_per_policy(&missing_art, CachePolicy::FetchMissing)
        .await
        .expect_err("expected remote 404");
    assert!(
        matches!(
            err_remote_404,
            ArtifactError::NotFound {
                permanent: Some(true),
                ..
            }
        ),
        "expected NotFound {{ permanent: Some(true) }}, got {err_remote_404:?}"
    );

    // 3. Expired local changing file under LocalOnlyIfValid -> FileTooOldOrNotFound
    let fetched = cache
        .fetch_text_per_policy(&ok_art, CachePolicy::FetchMissing)
        .await
        .expect("initial fetch should succeed");
    assert_eq!(fetched, "<project/>");

    let stale_cache = cache
        .clone()
        .with_clock(FixedClock::from_epoch_millis(STALE_MILLIS));
    let err_too_old = stale_cache
        .fetch_text_per_policy(&ok_art, CachePolicy::LocalOnlyIfValid)
        .await
        .expect_err("expected FileTooOldOrNotFound");
    assert!(
        matches!(err_too_old, ArtifactError::FileTooOldOrNotFound { .. }),
        "expected FileTooOldOrNotFound, got {err_too_old:?}"
    );

    // 4. Unauthorized (401) and Forbidden (403)
    let unauth_art = Artifact::new(format!("{}/repo/unauth.pom", server.base_url));
    let err_unauth = cache
        .fetch_text_per_policy(&unauth_art, CachePolicy::FetchMissing)
        .await
        .expect_err("expected Unauthorized");
    assert!(
        matches!(
            err_unauth,
            ArtifactError::Unauthorized {
                realm: Some(ref r),
                ..
            } if r == "nexus"
        ),
        "expected Unauthorized with realm nexus, got {err_unauth:?}"
    );

    let forbidden_art = Artifact::new(format!("{}/repo/forbidden.pom", server.base_url));
    let err_forbidden = cache
        .fetch_text_per_policy(&forbidden_art, CachePolicy::FetchMissing)
        .await
        .expect_err("expected Forbidden");
    assert!(
        matches!(err_forbidden, ArtifactError::Forbidden { .. }),
        "expected Forbidden, got {err_forbidden:?}"
    );

    // 5. /.links suffix stripping (remote HTML listing + missing .directory local error)
    let links_art = Artifact::new(format!("{}/repo/versions/.links", server.base_url));
    let err_links_local = cache
        .fetch_text_per_policy(&links_art, CachePolicy::LocalOnly)
        .await
        .expect_err("expected local miss before download");
    assert!(matches!(err_links_local, ArtifactError::OfflineMiss { .. }));

    let links_text = cache
        .fetch_text_per_policy(&links_art, CachePolicy::FetchMissing)
        .await
        .expect("/.links fetch should parse directory listing");
    assert_eq!(links_text, "1.0/\n2.0/");

    // Cached directory entry without a `.directory` file maps to OfflineMiss.
    let raw_dir_url = format!("{}/repo/raw-dir", server.base_url);
    let raw_dir_path = cache.local_file(&raw_dir_url, None).unwrap();
    std::fs::create_dir_all(&raw_dir_path).unwrap();
    let err_missing_dot_dir = cache
        .fetch_text_per_policy(&Artifact::new(&raw_dir_url), CachePolicy::LocalOnly)
        .await
        .expect_err("missing .directory should error");
    assert!(
        matches!(err_missing_dot_dir, ArtifactError::OfflineMiss { .. }),
        "expected OfflineMiss, got {err_missing_dot_dir:?}"
    );

    // 6. Local file:// directory with /.links
    let local_dir = tmp.path().join("local-versions");
    std::fs::create_dir_all(local_dir.join("1.0")).unwrap();
    std::fs::create_dir_all(local_dir.join("2.0")).unwrap();
    let local_dir_url = url::Url::from_directory_path(&local_dir)
        .unwrap()
        .to_string();
    let local_links_art = Artifact::new(format!("{local_dir_url}.links"));
    let local_links_text = cache
        .fetch_text_per_policy(&local_links_art, CachePolicy::LocalOnly)
        .await
        .expect("local file:// /.links should list entries");
    assert_eq!(local_links_text, "1.0/\n2.0/");

    // 7. FileCache::fetch_text preserves typed ArtifactError and falls back across cache policies.
    let typed_ok = cache
        .fetch_text(&ok_art)
        .await
        .expect("fetch_text should succeed across configured policies");
    assert_eq!(typed_ok, "<project/>");
    let typed_missing_err = cache
        .fetch_text(&missing_art)
        .await
        .expect_err("fetch_text should return typed ArtifactError on 404");
    assert!(
        matches!(typed_missing_err, ArtifactError::NotFound { .. }),
        "expected ArtifactError::NotFound, got {typed_missing_err:?}"
    );
    let empty_policy_cache =
        FileCache::with_location(tmp.path().join("empty-policies")).with_cache_policies(Vec::new());
    let empty_err = empty_policy_cache
        .fetch_text(&ok_art)
        .await
        .expect_err("empty cache policies should return DownloadError");
    assert!(matches!(
        empty_err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));
}

#[tokio::test]
async fn metadata_transfers_preserve_policy_and_status_without_url_credentials() {
    let server = MockServer::start(|request| match request.path.as_str() {
        "/busy.pom" => MockResponse::status(503, "busy").with_header("Retry-After", "1"),
        "/missing.pom" => MockResponse::not_found(),
        _ => MockResponse::status(403, "forbidden"),
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums([])
        .with_retry(0)
        .with_cache_policies(vec![CachePolicy::LocalOnly, CachePolicy::FetchMissing]);
    let pom = Artifact::new(format!("{}/app.pom?token=secret", server.base_url));
    let cold = cache.fetch_pass(0, pom.clone()).await.unwrap_err();
    assert_eq!(cold.pass(), Some(0));
    assert!(cold.transfer().unwrap().is_offline_miss());
    assert!(!cold.transfer().unwrap().is_not_found());
    assert!(!cold.diagnostic().contains("secret"));
    assert!(server.requests().is_empty());
    let denied = cache.fetch(pom).await.unwrap_err();
    assert_eq!(denied.pass(), Some(1));
    assert_eq!(denied.transfer().unwrap().http_status(), Some(403));
    assert!(!format!("{denied:?}").contains("secret"));

    let missing = cache
        .fetch(Artifact::new(format!("{}/missing.pom", server.base_url)))
        .await
        .unwrap_err();
    assert_eq!(missing.pass(), Some(1));
    let missing = missing.transfer().unwrap();
    assert!(missing.is_not_found());
    assert!(!missing.is_offline_miss());
    assert_eq!(missing.http_status(), Some(404));

    let busy = cache
        .fetch(Artifact::new(format!("{}/busy.pom", server.base_url)))
        .await
        .unwrap_err();
    assert_eq!(busy.pass(), Some(1));
    assert!(
        matches!(busy.transfer(), Some(ArtifactError::InternalServerError {
        response_code: 503, retry_after: Some(delay), ..
    }) if *delay == Duration::from_secs(1))
    );
}
