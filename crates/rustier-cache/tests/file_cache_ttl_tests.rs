mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{MockResponse, MockServer};
use rustier_cache::test_util::ttl_file;
use rustier_cache::{ArtifactError, CachePolicy, FileCache, FixedClock, Ttl};
use rustier_core::Artifact;

const T0_MILLIS: u64 = 1_704_110_400_000;
const LAST_MOD_1: &str = "Sun, 01 Jan 2023 00:00:00 GMT";
const LAST_MOD_2: &str = "Thu, 01 Jun 2023 00:00:00 GMT";

fn hours_in(h: u64) -> u64 {
    T0_MILLIS + h * 3_600_000
}

fn mtime_millis(path: &std::path::Path) -> u64 {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap();
    u64::try_from(modified.duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

#[tokio::test]
async fn checked_file_created_refreshed_and_drives_ttl_with_fixed_clock() {
    let state = Arc::new(Mutex::new((
        "first pom".to_owned(),
        LAST_MOD_1.to_owned(),
        true,
    )));
    let st = Arc::clone(&state);

    let server = MockServer::start(move |req| {
        if req.path != "/dir/foo.pom" && req.path != "/dir/missing.pom" {
            return MockResponse::not_found();
        }
        let guard = st.lock().unwrap();
        if !guard.2 {
            return MockResponse::not_found();
        }
        MockResponse::ok(guard.0.clone()).with_header("Last-Modified", guard.1.clone())
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(FixedClock::from_epoch_millis(T0_MILLIS));
    let url = format!("{}/dir/foo.pom", server.base_url);
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_ttl(Some(Ttl::Finite(Duration::from_secs(24 * 3600))))
        .with_shared_clock(Arc::clone(&clock) as Arc<dyn rustier_cache::Clock>);

    let mut changing = Artifact::new(&url);
    changing.changing = true;

    // 1. Seed at T0
    let f = cache
        .file_per_policy(&Artifact::new(&url), CachePolicy::FetchMissing)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "first pom");
    let checked = ttl_file(&f);
    assert!(checked.exists());
    assert_eq!(std::fs::metadata(&checked).unwrap().len(), 0);
    assert_eq!(mtime_millis(&checked), T0_MILLIS);

    // 2. +25h: HEAD returns same Last-Modified -> refreshes .checked without GET
    server.reset();
    clock.set_millis(hours_in(25));
    let f = cache
        .file_per_policy(&changing, CachePolicy::LocalUpdateChanging)
        .await
        .unwrap();
    assert_eq!(server.methods(), vec!["HEAD"]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "first pom");
    assert_eq!(mtime_millis(&checked), hours_in(25));

    // 3. +26h: fresh under refreshed stamp -> 0 requests
    server.reset();
    clock.set_millis(hours_in(26));
    let _ = cache
        .file_per_policy(&changing, CachePolicy::LocalUpdateChanging)
        .await
        .unwrap();
    assert!(server.methods().is_empty());

    // 4. +50h with newer remote -> HEAD + GET + refreshed .checked
    {
        let mut g = state.lock().unwrap();
        g.0 = "second pom".to_owned();
        g.1 = LAST_MOD_2.to_owned();
    }
    server.reset();
    clock.set_millis(hours_in(50));
    let f = cache
        .file_per_policy(&changing, CachePolicy::LocalUpdateChanging)
        .await
        .unwrap();
    assert_eq!(server.methods(), vec!["HEAD", "GET"]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "second pom");
    assert_eq!(mtime_millis(&checked), hours_in(50));

    // 5. ttl = Infinite never checks remote even 1000 hours later
    server.reset();
    clock.set_millis(hours_in(1000));
    let inf_cache = cache.clone().with_ttl(Some(Ttl::Infinite));
    let _ = inf_cache
        .file_per_policy(&changing, CachePolicy::LocalUpdateChanging)
        .await
        .unwrap();
    assert!(server.methods().is_empty());

    // 6. ttl = None always checks remote
    server.reset();
    let none_ttl_cache = cache.clone().with_ttl(None);
    let _ = none_ttl_cache
        .file_per_policy(&changing, CachePolicy::LocalUpdateChanging)
        .await
        .unwrap();
    assert_eq!(server.methods(), vec!["HEAD"]);

    // 7. Negative .error cache respects TTL and clears once expired
    {
        let mut g = state.lock().unwrap();
        g.2 = false;
    }
    let missing_url = format!("{}/dir/missing.pom", server.base_url);
    let mut missing_art = Artifact::new(&missing_url);
    missing_art.changing = true;

    server.reset();
    clock.set_millis(T0_MILLIS);
    assert!(cache.file(&missing_art).await.unwrap_err().is_not_found());
    assert_eq!(server.methods(), vec!["GET"]);

    // Within TTL -> cached 404 without hitting server
    server.reset();
    clock.set_millis(hours_in(1));
    assert!(cache.file(&missing_art).await.unwrap_err().is_not_found());
    assert!(server.methods().is_empty());

    // Past TTL and now present on server -> fetches successfully
    {
        let mut g = state.lock().unwrap();
        g.2 = true;
        g.0 = "recovered".to_owned();
    }
    server.reset();
    clock.set_millis(hours_in(25));
    let recovered = cache.file(&missing_art).await.unwrap();
    assert_eq!(std::fs::read_to_string(recovered).unwrap(), "recovered");
    let _ = SystemTime::now();
}

#[tokio::test]
async fn head_error_with_old_last_modified_does_not_refresh_checked_or_keep_stale() {
    use std::sync::atomic::{AtomicU8, Ordering};

    let mode = Arc::new(AtomicU8::new(0));
    let mode_c = Arc::clone(&mode);

    let server =
        MockServer::start(
            move |req| match (mode_c.load(Ordering::SeqCst), req.method.as_str()) {
                // 0: initial seed
                (0, _) => MockResponse::ok(b"v1 content".to_vec())
                    .with_header("Last-Modified", LAST_MOD_1),
                // 1: HEAD -> 403 with stale Last-Modified; GET -> 403
                (1, _) => {
                    MockResponse::status(403, Vec::new()).with_header("Last-Modified", LAST_MOD_1)
                }
                // 2: HEAD -> 405 with stale Last-Modified; GET -> 200 v2 content
                (2, "HEAD") => {
                    MockResponse::status(405, Vec::new()).with_header("Last-Modified", LAST_MOD_1)
                }
                (2, "GET") => MockResponse::ok(b"v2 updated".to_vec())
                    .with_header("Last-Modified", LAST_MOD_2),
                _ => MockResponse::not_found(),
            },
        )
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(FixedClock::from_epoch_millis(T0_MILLIS));
    let url = format!("{}/mutable.jar", server.base_url);
    let art = Artifact::new(&url);
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_ttl(Some(Ttl::Finite(Duration::from_secs(3600))))
        .with_shared_clock(Arc::clone(&clock) as Arc<dyn rustier_cache::Clock>);

    let seeded = cache
        .file_per_policy(&art, CachePolicy::FetchMissing)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&seeded).unwrap(), b"v1 content");

    // Past TTL with HEAD returning 403 + older Last-Modified -> must not refresh .checked or return v1
    mode.store(1, Ordering::SeqCst);
    clock.set_millis(hours_in(2));
    let err = cache
        .file_per_policy(&art, CachePolicy::Update)
        .await
        .unwrap_err();
    assert!(matches!(err, ArtifactError::Forbidden { .. }));

    // Past TTL with HEAD returning 405 + older Last-Modified -> must fall back to GET and update
    mode.store(2, Ordering::SeqCst);
    clock.set_millis(hours_in(4));
    let updated = cache
        .file_per_policy(&art, CachePolicy::Update)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&updated).unwrap(), b"v2 updated");
}
