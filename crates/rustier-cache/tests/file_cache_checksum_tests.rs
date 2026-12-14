mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use common::{MockResponse, MockServer, RecordingLogger, dir_layout, sha1_hex, sha256_hex};
use rustier_cache::test_util::auxiliary_file;
use rustier_cache::{ArtifactError, CachePolicy, ChecksumAlgorithm, ExpectedChecksum, FileCache};
use rustier_core::Artifact;

#[tokio::test]
async fn wrong_checksum_removes_corrupt_file_and_computed_digest_then_retries() {
    let good_content = b"the artifact content";
    let good_sum = sha1_hex(good_content);
    let bad_sum = sha1_hex(b"something else entirely");
    let sum_calls = Arc::new(AtomicUsize::new(0));
    let sum_calls_c = Arc::clone(&sum_calls);
    let g_sum = good_sum.clone();
    let b_sum = bad_sum.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/dir/foo.jar" => MockResponse::ok(good_content.to_vec()),
        "/dir/foo.jar.sha1" => {
            let n = sum_calls_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                MockResponse::ok(b_sum.as_bytes().to_vec())
            } else {
                MockResponse::ok(g_sum.as_bytes().to_vec())
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let logger = Arc::new(RecordingLogger::default());
    let url = format!("{}/dir/foo.jar", server.base_url);
    let cache = FileCache::with_location(tmp.path().join("cache"))
        .with_checksums(vec![Some(ChecksumAlgorithm::Sha1)])
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry(2)
        .with_shared_logger(Arc::clone(&logger) as Arc<dyn rustier_cache::CacheLogger>);

    let artifact = Artifact::new(&url).with_default_checksums();
    let file = cache.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), good_content);
    assert_eq!(server.count("GET", "/dir/foo.jar"), 2);
    assert_eq!(server.count("GET", "/dir/foo.jar.sha1"), 2);
    assert_eq!(*logger.removed_urls.lock().unwrap(), vec![url.clone()]);

    let layout = dir_layout(file.parent().unwrap());
    assert!(layout.contains(&"foo.jar".to_owned()));
    assert!(layout.contains(&"foo.jar.sha1".to_owned()));
    assert!(layout.contains(&".foo.jar.checked".to_owned()));
    assert!(layout.contains(&".foo.jar__sha1.computed".to_owned()));
}

#[tokio::test]
async fn header_checksum_and_optional_none_fallback_and_expected_checksum() {
    let good_content = b"header checksum payload";
    let good_sha1 = sha1_hex(good_content);
    let good_sha256 = sha256_hex(good_content);
    let bad_sha256 = sha256_hex(b"wrong");
    let serve_sum = Arc::new(AtomicBool::new(false));
    let serve_sum_c = Arc::clone(&serve_sum);
    let hdr_sha1 = good_sha1.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/dir/hdr.jar" => {
            MockResponse::ok(good_content.to_vec()).with_header("X-Checksum-SHA1", hdr_sha1.clone())
        }
        "/dir/missing-sum.jar" => MockResponse::ok(good_content.to_vec()),
        "/dir/missing-sum.jar.sha1" if serve_sum_c.load(Ordering::SeqCst) => {
            MockResponse::ok(hdr_sha1.as_bytes().to_vec())
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();

    // 1. Header checksum (X-Checksum-SHA1) validates without fetching .sha1 URL
    let hdr_url = format!("{}/dir/hdr.jar", server.base_url);
    let hdr_cache = FileCache::with_location(tmp.path().join("cache1"))
        .with_checksums(vec![Some(ChecksumAlgorithm::Sha1)])
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    let hdr_art = Artifact::new(&hdr_url).with_default_checksums();
    let f = hdr_cache.file(&hdr_art).await.unwrap();
    assert_eq!(std::fs::read(&f).unwrap(), good_content);
    assert_eq!(server.count("GET", "/dir/hdr.jar.sha1"), 0);
    assert!(auxiliary_file(&f, "SHA-1").exists());

    // 2. Missing checksum fails when `None` fallback is omitted, succeeds with `None`
    let missing_url = format!("{}/dir/missing-sum.jar", server.base_url);
    let strict_cache = FileCache::with_location(tmp.path().join("cache2"))
        .with_checksums(vec![Some(ChecksumAlgorithm::Sha1)])
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    let missing_art = Artifact::new(&missing_url).with_default_checksums();
    let err = strict_cache.file(&missing_art).await.unwrap_err();
    let ArtifactError::ChecksumErrors { errors } = err else {
        panic!("expected checksum failure");
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].0, "SHA-1");
    assert_eq!(errors[0].1.http_status(), Some(404));

    let lenient_cache = FileCache::with_location(tmp.path().join("cache3"))
        .with_checksums(vec![Some(ChecksumAlgorithm::Sha1), None])
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    let f_lenient = lenient_cache.file(&missing_art).await.unwrap();
    assert_eq!(std::fs::read(&f_lenient).unwrap(), good_content);

    // 3. ExpectedChecksum passes for good digest and fails cleanly after retry for wrong digest
    let f_ok = lenient_cache
        .file_with_checks(&missing_art, Some(&ExpectedChecksum::sha256(good_sha256)))
        .await
        .unwrap();
    assert_eq!(std::fs::read(&f_ok).unwrap(), good_content);

    let err_exp = lenient_cache
        .file_with_checks(&missing_art, Some(&ExpectedChecksum::sha256(bad_sha256)))
        .await
        .unwrap_err();
    assert!(matches!(err_exp, ArtifactError::UnexpectedChecksum { .. }));
}

#[tokio::test]
async fn offline_expected_checksum_mismatch_preserves_cached_file_without_network() {
    let payload = b"cached offline jar payload";
    let wrong_sha256 = sha256_hex(b"not matching");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);

    let server = MockServer::start(move |_| {
        hits_c.fetch_add(1, Ordering::SeqCst);
        MockResponse::ok(payload.to_vec())
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    let url = format!("{}/offline/item.jar", server.base_url);
    let art = Artifact::new(&url);

    let seed = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    let cached_path = seed.file(&art).await.unwrap();
    assert_eq!(hits.swap(0, Ordering::SeqCst), 1);

    let offline = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::LocalOnly]);
    let err = offline
        .file_with_checks(&art, Some(&ExpectedChecksum::sha256(wrong_sha256)))
        .await
        .unwrap_err();
    assert!(matches!(err, ArtifactError::UnexpectedChecksum { .. }));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(cached_path.exists());
    assert_eq!(std::fs::read(&cached_path).unwrap(), payload);
}

#[tokio::test]
async fn force_download_update_invalidates_stale_computed_digest() {
    let v1 = b"first version bytes";
    let v2 = b"updated version payload with different digest";
    let v1_sha256 = sha256_hex(v1);
    let v2_sha256 = sha256_hex(v2);
    let serve_v2 = Arc::new(AtomicBool::new(false));
    let serve_v2_c = Arc::clone(&serve_v2);

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/mutable/item.jar" => {
            if serve_v2_c.load(Ordering::SeqCst) {
                MockResponse::ok(v2.to_vec())
                    .with_header("Last-Modified", "Wed, 01 Jan 2020 00:00:00 GMT")
            } else {
                MockResponse::ok(v1.to_vec())
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    let url = format!("{}/mutable/item.jar", server.base_url);
    let art = Artifact::new(&url);

    let fetch_cache = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing]);
    fetch_cache
        .file_with_checks(&art, Some(&ExpectedChecksum::sha256(v1_sha256)))
        .await
        .unwrap();

    serve_v2.store(true, Ordering::SeqCst);
    let force_cache = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::ForceDownload]);
    let updated_path = force_cache.file(&art).await.unwrap();
    assert_eq!(std::fs::read(&updated_path).unwrap(), v2);

    let offline = FileCache::with_location(&cache_dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::LocalOnly]);
    let verified = offline
        .file_with_checks(&art, Some(&ExpectedChecksum::sha256(v2_sha256)))
        .await
        .unwrap();
    assert_eq!(verified, updated_path);
}
