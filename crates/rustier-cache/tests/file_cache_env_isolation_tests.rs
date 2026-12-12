mod common;

use std::env;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{MockResponse, MockServer};
use rustier_cache::{ArtifactError, CachePolicy, FileCache, default_user_agent};
use rustier_core::Artifact;

static ENV_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, val) in vars {
            saved.push((key, env::var(key).ok()));
            unsafe {
                match val {
                    Some(v) => env::set_var(key, v),
                    None => env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..).rev() {
            unsafe {
                match prev {
                    Some(v) => env::set_var(key, v),
                    None => env::remove_var(key),
                }
            }
        }
    }
}

fn cache_dir_for(base: &std::path::Path, name: &str) -> std::path::PathBuf {
    base.join(name)
}

#[tokio::test]
async fn with_location_ignores_hostile_env_at_construction_and_http_request_time() {
    let server = MockServer::start(|req| match req.path.as_str() {
        "/ua" => {
            let ua = req.header("user-agent").unwrap_or("");
            MockResponse::ok(ua.as_bytes().to_vec())
        }
        "/artifact.jar" => MockResponse::ok(b"isolated payload".to_vec()),
        "/no-auth.jar" => {
            if req.header("authorization").is_some() {
                MockResponse::status(400, b"unexpected ambient authorization")
            } else {
                MockResponse::ok(b"no auth leaked".to_vec())
            }
        }
        "/rate-limited.jar" => {
            MockResponse::status(429, Vec::new()).with_header("Retry-After", "6")
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("hostile-config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("credentials.properties"),
        format!(
            "bad.host={}\nbad.user=alice\nbad.password=secret\n",
            server.base_url
        ),
    )
    .unwrap();
    let hostile_cache_dir = tmp.path().join("hostile-env-cache");
    let isolated_cache_dir = cache_dir_for(tmp.path(), "isolated-cache");
    let hostile_creds = format!("{} alice:secret", server.base_url);

    let _lock = ENV_LOCK.write().await;
    let _env = EnvGuard::set(&[
        ("COURSIER_CACHE", Some(hostile_cache_dir.to_str().unwrap())),
        ("COURSIER_CONFIG_DIR", Some(config_dir.to_str().unwrap())),
        ("COURSIER_MODE", Some("offline")),
        ("COURSIER_TTL", Some("0s")),
        ("COURSIER_CHECKSUMS", Some("SHA-512")),
        ("COURSIER_CREDENTIALS", Some(hostile_creds.as_str())),
        ("COURSIER_CONNECT_TIMEOUT", Some("not-a-duration")),
        ("COURSIER_READ_TIMEOUT", Some("not-a-duration")),
        ("COURSIER_MAX_HTTP_RETRY_AFTER", Some("120s")),
        ("COURSIER_MAX_THROTTLE_WAIT", Some("120s")),
        ("COURSIER_REPOSITORIES", Some("not a valid repo ::: [[[")),
        (
            "COURSIER_MIRRORS",
            Some("/nonexistent/hostile-mirrors.properties"),
        ),
        (
            "COURSIER_EXTRA_MIRRORS",
            Some("/nonexistent/hostile-extra-mirrors.properties"),
        ),
        ("COURSIER_JDK_VERSION", Some("1.8.0_999")),
        ("JAVA_VERSION", Some("17.0.99")),
        ("HTTP_PROXY", Some("http://127.0.0.1:9")),
        ("HTTPS_PROXY", Some("http://127.0.0.1:9")),
        ("http_proxy", Some("http://127.0.0.1:9")),
        ("https_proxy", Some("http://127.0.0.1:9")),
        ("NO_PROXY", None),
        ("no_proxy", None),
        ("CI", Some("true")),
    ]);

    let cache = FileCache::with_location(&isolated_cache_dir);
    assert_eq!(cache.location(), isolated_cache_dir.as_path());
    assert_eq!(
        cache.cache_policies(),
        CachePolicy::default_policies().as_slice()
    );

    // Ignores COURSIER_MODE=offline, COURSIER_CHECKSUMS=SHA-512, and HTTP_PROXY.
    let artifact_path = cache
        .file(&Artifact::new(format!("{}/artifact.jar", server.base_url)))
        .await
        .expect("with_location should download directly using default policies and checksums");
    assert_eq!(
        std::fs::read_to_string(&artifact_path).unwrap(),
        "isolated payload"
    );
    assert!(artifact_path.starts_with(&isolated_cache_dir));
    assert!(!hostile_cache_dir.exists());

    // Ignores CI at both construction and HTTP request time (non-CI User-Agent).
    let ua_path = cache
        .file(&Artifact::new(format!("{}/ua", server.base_url)))
        .await
        .expect("fetch /ua");
    assert_eq!(
        std::fs::read_to_string(ua_path).unwrap(),
        "Coursier/2.1 (+https://github.com/coursier)"
    );

    // Ignores COURSIER_CREDENTIALS and COURSIER_CONFIG_DIR/credentials.properties.
    let no_auth_path = cache
        .file(&Artifact::new(format!("{}/no-auth.jar", server.base_url)))
        .await
        .expect("with_location must not send ambient credentials");
    assert_eq!(
        std::fs::read_to_string(no_auth_path).unwrap(),
        "no auth leaked"
    );

    // Retry-After: 6s exceeds non-CI max_http_retry_after (5s), so it fails fast with 1 attempt
    // instead of adopting CI's 60s cap or COURSIER_MAX_HTTP_RETRY_AFTER=120s.
    let start = Instant::now();
    let err = cache
        .file(&Artifact::new(format!(
            "{}/rate-limited.jar",
            server.base_url
        )))
        .await
        .expect_err("Retry-After: 6s should exceed 5s non-CI cap");
    assert!(matches!(
        err,
        ArtifactError::RetryableHttpError {
            response_code: 429,
            ..
        }
    ));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "expected fast failure from 5s cap, elapsed: {:?}",
        start.elapsed()
    );
    assert_eq!(server.count("GET", "/rate-limited.jar"), 1);
}

#[tokio::test]
async fn file_cache_new_reads_env_and_default_user_agent_stays_ci_aware() {
    let server = MockServer::start(|req| match req.path.as_str() {
        "/ua" => {
            let ua = req.header("user-agent").unwrap_or("");
            MockResponse::ok(ua.as_bytes().to_vec())
        }
        "/protected.jar" => {
            if req.header("authorization") == Some("Basic YWxpY2U6c2VjcmV0") {
                MockResponse::ok(b"authenticated".to_vec())
            } else {
                MockResponse::status(401, Vec::new())
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let env_cache_dir = tmp.path().join("env-cache");

    let _lock = ENV_LOCK.write().await;

    {
        let _no_ci = EnvGuard::set(&[("CI", None)]);
        assert_eq!(
            default_user_agent(),
            "Coursier/2.1 (+https://github.com/coursier)"
        );
    }

    let creds_value = format!("{} alice:secret", server.base_url);
    let _env = EnvGuard::set(&[
        ("COURSIER_CACHE", Some(env_cache_dir.to_str().unwrap())),
        ("COURSIER_CONFIG_DIR", Some(tmp.path().to_str().unwrap())),
        ("COURSIER_MODE", Some("force")),
        ("COURSIER_TTL", None),
        ("COURSIER_CHECKSUMS", Some("None")),
        ("COURSIER_CREDENTIALS", Some(creds_value.as_str())),
        ("COURSIER_CONNECT_TIMEOUT", None),
        ("COURSIER_READ_TIMEOUT", None),
        ("COURSIER_MAX_HTTP_RETRY_AFTER", None),
        ("COURSIER_MAX_THROTTLE_WAIT", None),
        ("HTTP_PROXY", None),
        ("HTTPS_PROXY", None),
        ("http_proxy", None),
        ("https_proxy", None),
        ("CI", Some("1")),
    ]);

    assert_eq!(
        default_user_agent(),
        "Coursier/2.1 (+https://github.com/coursier; ci)"
    );

    let det_cache = FileCache::new();
    let cache = FileCache::from_env();
    assert_ne!(det_cache.location(), env_cache_dir.as_path());
    assert_eq!(
        det_cache.cache_policies(),
        &[CachePolicy::LocalUpdateChanging, CachePolicy::FetchMissing]
    );
    assert_eq!(cache.location(), env_cache_dir.as_path());
    assert_eq!(cache.cache_policies(), &[CachePolicy::ForceDownload]);

    let ua_path = cache
        .file(&Artifact::new(format!("{}/ua", server.base_url)))
        .await
        .expect("FileCache::new should fetch /ua");
    assert_eq!(
        std::fs::read_to_string(ua_path).unwrap(),
        "Coursier/2.1 (+https://github.com/coursier; ci)"
    );

    let auth_path = cache
        .file(&Artifact::new(format!("{}/protected.jar", server.base_url)))
        .await
        .expect("FileCache::new should read COURSIER_CREDENTIALS");
    assert_eq!(std::fs::read_to_string(auth_path).unwrap(), "authenticated");
}

#[test]
fn subprocess_with_location_produces_zero_stderr_under_malformed_env() {
    let exe = env::current_exe().expect("current test binary");
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("broken-config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("mirror.properties"),
        "broken.to=https://bad\n",
    )
    .unwrap();
    std::fs::write(config_dir.join("credentials.properties"), "not-valid").unwrap();

    let output = Command::new(exe)
        .args(["--exact", "subprocess_with_location_child", "--nocapture"])
        .env("RUSTIER_CACHE_ENV_CHILD", "1")
        .env("COURSIER_CACHE", tmp.path().join("bogus-cache"))
        .env("COURSIER_CONFIG_DIR", &config_dir)
        .env("COURSIER_MODE", "not-a-valid-mode")
        .env("COURSIER_TTL", "not-a-valid-ttl")
        .env("COURSIER_CHECKSUMS", "INVALID-SUM")
        .env("COURSIER_CREDENTIALS", "invalid-credentials-syntax")
        .env("COURSIER_CONNECT_TIMEOUT", "invalid-timeout")
        .env("COURSIER_READ_TIMEOUT", "invalid-timeout")
        .env("COURSIER_MAX_HTTP_RETRY_AFTER", "invalid-wait")
        .env("COURSIER_MAX_THROTTLE_WAIT", "invalid-wait")
        .env("COURSIER_REPOSITORIES", "invalid ::: [[[")
        .env("COURSIER_MIRRORS", config_dir.join("mirror.properties"))
        .env(
            "COURSIER_EXTRA_MIRRORS",
            config_dir.join("mirror.properties"),
        )
        .env("COURSIER_JDK_VERSION", "bad-jdk")
        .env("JAVA_VERSION", "bad-java")
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("http_proxy", "http://127.0.0.1:9")
        .env("https_proxy", "http://127.0.0.1:9")
        .env("CI", "1")
        .output()
        .expect("spawn child test process");

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "child process failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.is_empty(),
        "expected zero stderr warnings under FileCache::with_location, got:\n{stderr}"
    );
}

#[test]
fn subprocess_with_location_child() {
    if env::var_os("RUSTIER_CACHE_ENV_CHILD").is_none() {
        return;
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let server = MockServer::start(|req| match req.path.as_str() {
            "/ua" => {
                let ua = req.header("user-agent").unwrap_or("");
                MockResponse::ok(ua.as_bytes().to_vec())
            }
            "/data.jar" => MockResponse::ok(b"child ok".to_vec()),
            _ => MockResponse::not_found(),
        })
        .await;

        let tmp = tempfile::tempdir().unwrap();
        let cache = FileCache::with_location(tmp.path().join("cache"));

        let data_path = cache
            .file(&Artifact::new(format!("{}/data.jar", server.base_url)))
            .await
            .expect("child fetch /data.jar");
        assert_eq!(std::fs::read_to_string(data_path).unwrap(), "child ok");

        let ua_path = cache
            .file(&Artifact::new(format!("{}/ua", server.base_url)))
            .await
            .expect("child fetch /ua");
        assert_eq!(
            std::fs::read_to_string(ua_path).unwrap(),
            "Coursier/2.1 (+https://github.com/coursier)"
        );
    });
}
