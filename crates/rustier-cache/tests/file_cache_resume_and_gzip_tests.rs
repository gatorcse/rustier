mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::{MockResponse, MockServer, dir_layout, gzip_bytes};
use rustier_cache::test_util::temporary_file;
use rustier_cache::{ArtifactError, CachePolicy, FileCache};
use rustier_core::Artifact;

#[tokio::test]
async fn truncated_download_resumes_with_range_and_cleans_up_sidecars() {
    let body: Vec<u8> = (0..512).map(|i| b'a' + (i % 26) as u8).collect();
    let truncate_at = 40usize;
    let truncate = Arc::new(AtomicBool::new(true));
    let truncate_c = Arc::clone(&truncate);
    let body_c = body.clone();

    let server = MockServer::start(move |req| {
        if req.path != "/dir/foo.jar" {
            return MockResponse::not_found();
        }
        if truncate_c.load(Ordering::SeqCst) {
            MockResponse::truncated_chunked(&body_c, truncate_at)
        } else if let Some(range) = req.header("range") {
            let start = range
                .strip_prefix("bytes=")
                .and_then(|s| s.strip_suffix('-'))
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap();
            MockResponse::partial_content(&body_c, start)
        } else {
            MockResponse::ok(body_c.clone())
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let url = format!("{}/dir/foo.jar", server.base_url);
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry(0);

    // 1. Truncated attempt fails and keeps `.foo.jar.part`
    let err = cache.file(&Artifact::new(&url)).await.unwrap_err();
    assert!(matches!(err, ArtifactError::DownloadError { .. }));
    let target = cache.local_file(&url, None).unwrap();
    let part = temporary_file(&target);
    assert_eq!(std::fs::metadata(&part).unwrap().len(), truncate_at as u64);

    // 2. Subsequent attempt sends `Range: bytes=40-` and produces byte-exact file
    truncate.store(false, Ordering::SeqCst);
    server.reset();
    let file = cache.file(&Artifact::new(&url)).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), body);

    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].header("range"), Some("bytes=40-"));
    assert_eq!(
        dir_layout(file.parent().unwrap()),
        vec![".foo.jar.checked".to_owned(), "foo.jar".to_owned()]
    );
}

#[tokio::test]
async fn server_ignoring_range_and_416_restart_and_gzip_resume() {
    let body: Vec<u8> = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ".repeat(8);
    let truncate = Arc::new(AtomicBool::new(true));
    let mode_416 = Arc::new(AtomicBool::new(false));
    let gzip_mode = Arc::new(AtomicBool::new(false));

    let t_c = Arc::clone(&truncate);
    let m416_c = Arc::clone(&mode_416);
    let gz_c = Arc::clone(&gzip_mode);
    let body_c = body.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/dir/ignore-range.jar" => {
            if t_c.load(Ordering::SeqCst) {
                MockResponse::truncated_chunked(&body_c, 32)
            } else {
                // Ignores Range and sends 200 with full body
                MockResponse::ok(body_c.clone())
            }
        }
        "/dir/r416.jar" => {
            if req.header("range").is_some() && m416_c.load(Ordering::SeqCst) {
                MockResponse::status(416, Vec::new())
            } else {
                MockResponse::ok(body_c.clone())
            }
        }
        "/dir/gz.jar" => {
            if gz_c.load(Ordering::SeqCst) {
                MockResponse::ok(gzip_bytes(&body_c)).with_header("Content-Encoding", "gzip")
            } else {
                MockResponse::truncated_chunked(&body_c, 25)
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry(0);

    // 1. Server ignoring Range returns 200 -> overwrites rather than appends
    let u1 = format!("{}/dir/ignore-range.jar", server.base_url);
    assert!(cache.file(&Artifact::new(&u1)).await.is_err());
    truncate.store(false, Ordering::SeqCst);
    let f1 = cache.file(&Artifact::new(&u1)).await.unwrap();
    assert_eq!(std::fs::read(f1).unwrap(), body);

    // 2. Server returns 416 -> restarts without Range and succeeds
    let u2 = format!("{}/dir/r416.jar", server.base_url);
    let part2 = temporary_file(&cache.local_file(&u2, None).unwrap());
    std::fs::create_dir_all(part2.parent().unwrap()).unwrap();
    std::fs::write(&part2, b"stale-part-bytes").unwrap();
    mode_416.store(true, Ordering::SeqCst);
    let f2 = cache.file(&Artifact::new(&u2)).await.unwrap();
    assert_eq!(std::fs::read(f2).unwrap(), body);

    // 3. Unsolicited Content-Encoding: gzip when resuming deletes .part and restarts clean
    let u3 = format!("{}/dir/gz.jar", server.base_url);
    assert!(cache.file(&Artifact::new(&u3)).await.is_err());
    gzip_mode.store(true, Ordering::SeqCst);
    let f3 = cache.file(&Artifact::new(&u3)).await.unwrap();
    assert_eq!(std::fs::read(f3).unwrap(), body);
}
