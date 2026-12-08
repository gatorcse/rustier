mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use common::{MockResponse, MockServer};
use rustier_cache::{ArtifactError, CachePolicy, FileCache, FixedClock, Ttl};
use rustier_core::Artifact;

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
            .with_clock(Arc::new(FixedClock::from_epoch_millis(SEED_MILLIS)));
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
        .with_clock(Arc::new(FixedClock::from_epoch_millis(now_millis)));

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
                matches!(res, Err(ArtifactError::NotFound { .. })),
                "expected NotFound, got {res:?}"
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
        ExpectedOutcome::NotFound,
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
        ExpectedOutcome::NotFound,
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
        ExpectedOutcome::NotFound,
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
        ExpectedOutcome::NotFound,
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
