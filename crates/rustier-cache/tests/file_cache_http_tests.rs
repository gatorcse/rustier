mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{MockResponse, MockServer, RecordingLogger};
use rustier_cache::test_util::HoldOff;
use rustier_cache::{
    ArtifactError, CachePolicy, DirectCredentials, FileCache, FixedClock, HostThrottle, SystemClock,
};
use rustier_core::{Artifact, Authentication};

#[tokio::test]
async fn redirects_auth_challenges_203_user_agent_429_and_503() {
    let attempts_429 = Arc::new(AtomicUsize::new(0));
    let attempts_503 = Arc::new(AtomicUsize::new(0));
    let a429 = Arc::clone(&attempts_429);
    let a503 = Arc::clone(&attempts_503);

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/redir/start.jar" => {
            MockResponse::status(302, Vec::new()).with_header("Location", "/redir/final.jar")
        }
        "/redir/final.jar" => {
            if req.header("authorization").is_some() {
                MockResponse::status(400, b"leaked auth header")
            } else {
                MockResponse::ok(b"redirected ok".to_vec())
            }
        }
        "/redir/loop.jar" => {
            MockResponse::status(302, Vec::new()).with_header("Location", "/redir/loop.jar")
        }
        "/redir/to-http.jar" => MockResponse::status(302, Vec::new())
            .with_header("Location", "http://example.com/blocked.jar"),
        "/auth/protected.jar" => {
            if req.header("authorization") == Some("Basic dXNlcjpwYXNz") {
                MockResponse::ok(b"secret jar".to_vec())
            } else {
                MockResponse::status(401, Vec::new())
                    .with_header("WWW-Authenticate", r#"Basic realm="Nexus""#)
            }
        }
        "/non-auth" => MockResponse::status(203, b"sign-in page"),
        "/ua" => {
            let ua = req.header("user-agent").unwrap_or("");
            MockResponse::ok(ua.as_bytes().to_vec())
        }
        "/rate-limited.jar" => {
            if a429.fetch_add(1, Ordering::SeqCst) == 0 {
                MockResponse::status(429, Vec::new()).with_header("Retry-After", "0")
            } else {
                MockResponse::ok(b"after 429".to_vec())
            }
        }
        "/flaky-503.jar" => {
            if a503.fetch_add(1, Ordering::SeqCst) == 0 {
                MockResponse::status(503, Vec::new()).with_header("Retry-After", "0")
            } else {
                MockResponse::ok(b"after 503".to_vec())
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let logger = Arc::new(RecordingLogger::default());
    let base_cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry_backoff_initial_delay(Duration::from_millis(5))
        .with_http_retry_backoff_initial_delay(Duration::from_millis(5))
        .with_shared_logger(Arc::clone(&logger) as Arc<dyn rustier_cache::CacheLogger>);

    // 1. Redirect strips auth headers when pass_on_redirect = false
    let mut redir_art = Artifact::new(format!("{}/redir/start.jar", server.base_url));
    redir_art.authentication = Some(Authentication::from_user_pass("user", "pass"));
    let f_redir = base_cache.file(&redir_art).await.unwrap();
    assert_eq!(std::fs::read_to_string(f_redir).unwrap(), "redirected ok");

    // 2. Too many redirections triggers non-retried DownloadError
    let limited_cache = base_cache.clone().with_max_redirections(Some(2));
    let loop_err = limited_cache
        .file(&Artifact::new(format!(
            "{}/redir/loop.jar",
            server.base_url
        )))
        .await
        .unwrap_err();
    assert!(matches!(
        loop_err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));
    assert_eq!(server.count("GET", "/redir/loop.jar"), 3);

    // 3. 401 realm challenge promotes matching credentials
    let port = server
        .base_url
        .rsplit(':')
        .next()
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let auth_cache = base_cache.clone().add_credentials(
        DirectCredentials::new(format!("http://127.0.0.1:{port}"), "user", "pass")
            .with_realm("Nexus"),
    );
    let f_auth = auth_cache
        .file(&Artifact::new(format!(
            "{}/auth/protected.jar",
            server.base_url
        )))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f_auth).unwrap(), "secret jar");

    // 4. Reject HTTP 203 Non-Authoritative Responses
    let strict_203 = base_cache
        .clone()
        .with_reject_non_authoritative_responses(true);
    let err_203 = strict_203
        .file(&Artifact::new(format!("{}/non-auth", server.base_url)))
        .await
        .unwrap_err();
    assert!(matches!(err_203, ArtifactError::NonAuthoritative { .. }));

    // 5. Custom User-Agent header
    let ua_cache = base_cache.clone().with_user_agent("Rustier/0.1 (test)");
    let f_ua = ua_cache
        .file(&Artifact::new(format!("{}/ua", server.base_url)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f_ua).unwrap(), "Rustier/0.1 (test)");

    // 6. 429 HostThrottle retry (SystemClock advances while tokio sleeps)
    let fixed = Arc::new(FixedClock::from_epoch_millis(1_000_000));
    let unit_throttle = HostThrottle::new(
        Duration::from_millis(50),
        Some(Duration::from_millis(200)),
        2.0,
        Some(Duration::from_secs(5)),
        Arc::clone(&fixed) as Arc<dyn rustier_cache::Clock>,
    );
    assert_eq!(
        unit_throttle.rate_limited("https://example.com/a", None),
        Some(Duration::from_millis(50))
    );
    assert!(matches!(
        unit_throttle.hold_off("https://example.com/a"),
        HoldOff::Wait(_)
    ));
    fixed.advance(Duration::from_millis(60));
    assert_eq!(
        unit_throttle.hold_off("https://example.com/a"),
        HoldOff::Clear
    );

    let throttle = Arc::new(HostThrottle::new(
        Duration::from_millis(5),
        Some(Duration::from_millis(50)),
        2.0,
        Some(Duration::from_secs(5)),
        Arc::new(SystemClock),
    ));
    let rl_cache = base_cache
        .clone()
        .with_host_throttle(throttle)
        .with_max_throttle_wait(Some(Duration::from_secs(2)));
    let f_429 = rl_cache
        .file(&Artifact::new(format!(
            "{}/rate-limited.jar",
            server.base_url
        )))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f_429).unwrap(), "after 429");
    assert!(!logger.rate_limited.lock().unwrap().is_empty());

    // 7. 503 retry with Retry-After
    let f_503 = base_cache
        .file(&Artifact::new(format!("{}/flaky-503.jar", server.base_url)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f_503).unwrap(), "after 503");
}

#[tokio::test]
async fn nop_throttle_429_respects_backoff_and_retry_limit() {
    let server = MockServer::start(move |req| match req.path.as_str() {
        "/always-429.jar" => MockResponse::status(429, Vec::new()),
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_host_throttle(Arc::new(HostThrottle::nop()))
        .with_retry(2)
        .with_http_retry_backoff_initial_delay(Duration::from_millis(10));

    let err = cache
        .file(&Artifact::new(format!(
            "{}/always-429.jar",
            server.base_url
        )))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::RetryableHttpError {
            response_code: 429,
            ..
        }
    ));
    assert_eq!(server.count("GET", "/always-429.jar"), 3);
}

#[tokio::test]
async fn permanent_http_errors_and_refused_redirects_are_not_retried() {
    let server = MockServer::start(move |req| match req.path.as_str() {
        "/gone.jar" => MockResponse::status(410, Vec::new()),
        "/refused-redir.jar" => MockResponse::status(302, Vec::new())
            .with_header("Location", "https://example.com/target.jar"),
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry(3)
        .with_follow_http_to_https_redirections(false);

    let gone_err = cache
        .file(&Artifact::new(format!("{}/gone.jar", server.base_url)))
        .await
        .unwrap_err();
    assert!(matches!(
        gone_err,
        ArtifactError::HttpError {
            response_code: 410,
            ..
        }
    ));
    assert_eq!(server.count("GET", "/gone.jar"), 1);

    let redir_err = cache
        .file(&Artifact::new(format!(
            "{}/refused-redir.jar",
            server.base_url
        )))
        .await
        .unwrap_err();
    assert!(matches!(
        &redir_err,
        ArtifactError::HttpError {
            response_code: 302,
            reason,
            ..
        } if reason.contains("refused")
    ));
    assert_eq!(server.count("GET", "/refused-redir.jar"), 1);
}

#[test]
fn host_throttle_without_max_delay_does_not_panic_on_overflow() {
    let fixed = Arc::new(FixedClock::from_epoch_millis(0));
    let throttle = HostThrottle::new(
        Duration::from_secs(u64::MAX / 2),
        None,
        2.0,
        None,
        fixed as Arc<dyn rustier_cache::Clock>,
    );
    for _ in 0..8 {
        let _ = throttle.rate_limited("https://example.com/a", None);
    }
}

#[tokio::test]
async fn huge_retry_after_without_cap_errors_cleanly_without_panicking() {
    let server =
        MockServer::start(move |req| match req.path.as_str() {
            "/huge-429.jar" => MockResponse::status(429, Vec::new())
                .with_header("Retry-After", "18446744073709551615"),
            "/huge-503.jar" => MockResponse::status(503, Vec::new())
                .with_header("Retry-After", "18446744073709551615"),
            _ => MockResponse::not_found(),
        })
        .await;

    let tmp = tempfile::tempdir().unwrap();

    let nop_cache = FileCache::with_location(tmp.path().join("c1"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_host_throttle(Arc::new(HostThrottle::nop()))
        .with_max_http_retry_after(None)
        .with_max_throttle_wait(Some(Duration::from_secs(1)))
        .with_retry(2);

    let e429 = nop_cache
        .file(&Artifact::new(format!("{}/huge-429.jar", server.base_url)))
        .await
        .unwrap_err();
    assert!(matches!(
        e429,
        ArtifactError::RetryableHttpError {
            response_code: 429,
            ..
        }
    ));

    let e503 = nop_cache
        .file(&Artifact::new(format!("{}/huge-503.jar", server.base_url)))
        .await
        .unwrap_err();
    assert!(matches!(
        e503,
        ArtifactError::InternalServerError {
            response_code: 503,
            ..
        }
    ));

    let uncapped_throttle = Arc::new(HostThrottle::new(
        Duration::from_millis(5),
        None,
        2.0,
        None,
        Arc::new(SystemClock),
    ));
    let throttled_cache = FileCache::with_location(tmp.path().join("c2"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_host_throttle(uncapped_throttle)
        .with_max_http_retry_after(None)
        .with_max_throttle_wait(Some(Duration::from_secs(1)))
        .with_retry(2);

    let e429_throttled = throttled_cache
        .file(&Artifact::new(format!("{}/huge-429.jar", server.base_url)))
        .await
        .unwrap_err();
    assert!(matches!(
        e429_throttled,
        ArtifactError::RetryableHttpError {
            response_code: 429,
            ..
        }
    ));
}

#[tokio::test]
async fn https_only_credentials_are_not_sent_over_plain_http() {
    let saw_auth = Arc::new(AtomicUsize::new(0));
    let saw_auth_c = Arc::clone(&saw_auth);

    let server = MockServer::start(move |req| {
        if req.header("authorization").is_some() {
            saw_auth_c.fetch_add(1, Ordering::SeqCst);
            MockResponse::status(500, b"unexpected cleartext auth header")
        } else {
            MockResponse::status(401, Vec::new())
                .with_header("WWW-Authenticate", r#"Basic realm="R""#)
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);

    let mut art = Artifact::new(format!("{}/secret.jar", server.base_url));
    art.authentication = Some(Authentication::from_user_pass("user", "pass"));

    let err = cache.file(&art).await.unwrap_err();
    assert!(matches!(err, ArtifactError::Unauthorized { .. }));
    assert_eq!(saw_auth.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn host_throttle_backoff_does_not_reset_on_error_responses() {
    let a_attempts = Arc::new(AtomicUsize::new(0));
    let b_attempts = Arc::new(AtomicUsize::new(0));
    let a_c = Arc::clone(&a_attempts);
    let b_c = Arc::clone(&b_attempts);

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/a.jar" => match a_c.fetch_add(1, Ordering::SeqCst) {
            0 => MockResponse::status(429, Vec::new()),
            1 => MockResponse::status(503, Vec::new()),
            2 => MockResponse::status(429, Vec::new()),
            _ => MockResponse::ok(b"ok-a"),
        },
        "/b.jar" => match b_c.fetch_add(1, Ordering::SeqCst) {
            0 => MockResponse::status(429, Vec::new()),
            _ => MockResponse::ok(b"ok-b"),
        },
        _ => MockResponse::not_found(),
    })
    .await;

    let logger = Arc::new(RecordingLogger::default());
    let throttle = Arc::new(HostThrottle::new(
        Duration::from_millis(10),
        Some(Duration::from_millis(200)),
        2.0,
        Some(Duration::from_secs(5)),
        Arc::new(SystemClock),
    ));

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_host_throttle(throttle)
        .with_max_throttle_wait(Some(Duration::from_secs(2)))
        .with_retry(4)
        .with_http_retry_backoff_initial_delay(Duration::from_millis(1))
        .with_shared_logger(Arc::clone(&logger) as Arc<dyn rustier_cache::CacheLogger>);

    let fa = cache
        .file(&Artifact::new(format!("{}/a.jar", server.base_url)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(fa).unwrap(), "ok-a");

    let fb = cache
        .file(&Artifact::new(format!("{}/b.jar", server.base_url)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(fb).unwrap(), "ok-b");

    let delays: Vec<Duration> = logger
        .rate_limited
        .lock()
        .unwrap()
        .iter()
        .map(|(_, d)| *d)
        .collect();
    assert_eq!(
        delays,
        vec![
            Duration::from_millis(10),
            Duration::from_millis(20),
            Duration::from_millis(10),
        ]
    );
}

#[tokio::test]
async fn shared_throttle_holds_only_the_rate_limited_origin_until_its_deadline() {
    let server = MockServer::start(|req| match req.path.as_str() {
        "/limited" => MockResponse::status(429, Vec::new()).with_header("Retry-After", "3"),
        _ => MockResponse::ok(req.header("user-agent").unwrap_or("").as_bytes()),
    })
    .await;
    let other = MockServer::start(|_| MockResponse::ok(b"other")).await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = |name: &str| {
        FileCache::with_location(tmp.path().join(name))
            .with_checksums([])
            .with_cache_policies([CachePolicy::FetchMissing])
            .with_user_agent(name)
            // Fail fast while held so the test needs no wall-clock sleeps.
            .with_max_throttle_wait(Some(Duration::ZERO))
    };
    let clock = Arc::new(FixedClock::from_epoch_millis(0));
    let throttle = Arc::new(HostThrottle::new(
        Duration::from_secs(1),
        None,
        2.0,
        None,
        clock.clone(),
    ));
    let a = cache("a").with_host_throttle(Arc::clone(&throttle));
    let b = cache("b").with_host_throttle(throttle);
    let b = b
        .clone()
        .with_clock(SystemClock)
        .with_max_http_retry_after(Some(Duration::ZERO))
        .with_concurrent_downloads(1);
    let limited = Artifact::new(format!("{}/limited", server.base_url));
    let sibling = Artifact::new(format!("{}/sibling", server.base_url));
    let elsewhere = Artifact::new(format!("{}/available", other.base_url));

    assert!(matches!(
        a.file(&limited).await,
        Err(ArtifactError::RetryableHttpError {
            response_code: 429,
            ..
        })
    ));
    clock.advance(Duration::from_secs(2));
    let held = b.file(&sibling).await.unwrap_err();
    assert!(matches!(
        held,
        ArtifactError::RetryableHttpError {
            response_code: 429,
            retry_after: Some(left),
            ..
        } if left == Duration::from_secs(1)
    ));
    assert_eq!(server.count("GET", "/sibling"), 0);

    let independent = cache("independent");
    assert_eq!(
        std::fs::read(independent.file(&sibling).await.unwrap()).unwrap(),
        b"independent"
    );
    assert_eq!(
        std::fs::read(b.file(&elsewhere).await.unwrap()).unwrap(),
        b"other"
    );

    clock.advance(Duration::from_secs(1));
    assert_eq!(
        std::fs::read(b.file(&sibling).await.unwrap()).unwrap(),
        b"b"
    );
    assert_eq!(server.count("GET", "/sibling"), 2);
}
