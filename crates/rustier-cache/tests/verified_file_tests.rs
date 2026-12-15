mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use common::{MockResponse, MockServer, dir_layout, gzip_bytes};
use rustier_cache::test_util::{auxiliary_file, temporary_file, try_acquire_file_lock, ttl_file};
use rustier_cache::{
    ArtifactError, CachePolicy, ExpectedArtifact, FileCache, HitPolicy, IntegrityMismatch,
    IntegritySource, TransferStatus, Verification, VerifiedFileError, persisted_digest,
};
use rustier_core::Artifact;
use sha2::{Digest, Sha256};

fn expected(bytes: &[u8]) -> ExpectedArtifact {
    ExpectedArtifact {
        size: bytes.len() as u64,
        sha256: Sha256::digest(bytes).into(),
    }
}

fn mismatch(error: VerifiedFileError) -> IntegrityMismatch {
    let VerifiedFileError::Mismatch(details) = error else {
        panic!("unexpected {error:?}")
    };
    details
}

#[tokio::test]
async fn rejects_invalid_streams_before_publication_then_recovers() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let server = MockServer::start(move |_| match attempts.fetch_add(1, Ordering::SeqCst) {
        0 => MockResponse::ok("nope"),
        1 => MockResponse::ok("cut"),
        2 => MockResponse::RawBytes(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ntoo many bytes".to_vec(),
        ),
        3 => MockResponse::ok(gzip_bytes(&vec![0; 128 * 1024]))
            .with_header("Content-Encoding", "gzip"),
        4 => MockResponse::truncated_chunked(b"good", 4),
        _ => MockResponse::ok(gzip_bytes(b"good")).with_header("Content-Encoding", "gzip"),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path()).with_retry(0);
    let art = Artifact::new(format!("{}/artifact.jar", server.base_url));
    let target = cache.local_file(&art.url, None).unwrap();
    let want = expected(b"good");
    for size in [4, 3, 5, 5] {
        let e = mismatch(
            cache
                .verified_file(&art, want, HitPolicy::TrustSize)
                .await
                .unwrap_err(),
        );
        assert_eq!(e.source, IntegritySource::Downloaded);
        assert_eq!(e.expected, want);
        assert_eq!(e.observed_size, size);
        assert_eq!(
            e.observed_sha256,
            (size == 4).then_some(expected(b"nope").sha256)
        );
        assert!(!target.exists());
        assert!(!temporary_file(&target).exists());
        assert!(!ttl_file(&target).exists());
    }
    // Even a complete payload is not publishable if HTTP framing is interrupted.
    let e = cache
        .verified_file(&art, want, HitPolicy::Strict)
        .await
        .unwrap_err();
    assert!(
        matches!(
            e,
            VerifiedFileError::Artifact(ArtifactError::DownloadError { .. })
        ),
        "{e:?}"
    );
    assert!(!target.exists());
    let result = cache
        .verified_file(&art, want, HitPolicy::TrustSize)
        .await
        .unwrap();
    assert_eq!(result.status, TransferStatus::Downloaded);
    assert_eq!(result.verification, Verification::Hashed);
    assert_eq!(result.bytes_downloaded, 4);
    assert_eq!(result.path, target);
    assert_eq!(fs::read(&target).unwrap(), b"good");
    assert!(ttl_file(&target).exists());
    assert_eq!(server.requests().len(), 6);
    assert_eq!(server.count("GET", "/artifact.jar"), 6);
    assert!(
        !dir_layout(target.parent().unwrap())
            .iter()
            .any(|s| s.ends_with(".lock") || s.starts_with(".tmp"))
    );
}

#[tokio::test]
async fn same_size_corruption_rehashes_and_failed_repair_keeps_previous_copy() {
    let allow = Arc::new(AtomicBool::new(false));
    let flag = allow.clone();
    let server = MockServer::start(move |_| {
        MockResponse::ok(if flag.load(Ordering::SeqCst) {
            "good"
        } else {
            "nope"
        })
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path());
    let art = Artifact::new(format!("{}/a.jar", server.base_url));
    let want = expected(b"good");
    let file = cache.local_file(&art.url, None).unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"good").unwrap();
    let stamp = file.metadata().unwrap().modified().unwrap();
    persisted_digest(dir.path(), "SHA-256", &file).unwrap();
    let first = cache
        .verified_file(&art, want, HitPolicy::ReuseVerified)
        .await
        .unwrap();
    assert_eq!(first.verification, Verification::Hashed);
    let offline =
        FileCache::with_location(dir.path()).with_cache_policies([CachePolicy::LocalOnly]);
    let second = offline
        .verified_file(&art, want, HitPolicy::ReuseVerified)
        .await
        .unwrap();
    let warm = if cfg!(unix) {
        Verification::Reused
    } else {
        Verification::Hashed
    };
    assert_eq!(second.verification, warm);
    assert_eq!(second.status, TransferStatus::Present);
    assert_eq!(second.bytes_downloaded, 0);
    let strict = offline
        .verified_file(&art, want, HitPolicy::Strict)
        .await
        .unwrap();
    assert_eq!(strict.verification, Verification::Hashed);
    fs::write(&file, b"oops").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert_eq!(file.metadata().unwrap().modified().unwrap(), stamp);
    let fast = offline
        .verified_file(&art, want, HitPolicy::TrustSize)
        .await
        .unwrap();
    assert_eq!(fast.verification, Verification::SizeOnly);
    let error = mismatch(
        offline
            .verified_file(&art, want, HitPolicy::Strict)
            .await
            .unwrap_err(),
    );
    assert_eq!(error.source, IntegritySource::Cached);
    assert_eq!(error.observed_sha256, Some(expected(b"oops").sha256));
    assert!(server.requests().is_empty());
    let fresh = mismatch(
        cache
            .verified_file(&art, want, HitPolicy::ReuseVerified)
            .await
            .unwrap_err(),
    );
    assert_eq!(fresh.source, IntegritySource::Downloaded);
    assert_eq!(fresh.observed_sha256, Some(expected(b"nope").sha256));
    assert_eq!(fs::read(&file).unwrap(), b"oops");
    assert_eq!(
        mismatch(
            cache
                .cached_file(&art.url, None, want, HitPolicy::ReuseVerified)
                .await
                .unwrap_err()
        )
        .source,
        IntegritySource::Cached
    );
    allow.store(true, Ordering::SeqCst);
    let repaired = cache
        .verified_file(&art, want, HitPolicy::Strict)
        .await
        .unwrap();
    assert_eq!(repaired.status, TransferStatus::Repaired);
    assert_eq!(repaired.verification, Verification::Hashed);
    assert!(!auxiliary_file(&file, "SHA-256.computed").exists());
    assert_eq!(fs::read(&file).unwrap(), b"good");
    assert_eq!(server.requests().len(), 2);
    assert_eq!(
        offline
            .verified_file(&art, want, HitPolicy::ReuseVerified)
            .await
            .unwrap()
            .verification,
        warm
    );
}

#[tokio::test]
async fn cache_only_uses_explicit_user_and_matches_both_digest_and_metadata() {
    let server = MockServer::start(|_| MockResponse::ok("good")).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path()).with_cache_policies([CachePolicy::LocalOnly]);
    let art = Artifact::new(format!("{}/lib.jar", server.base_url));
    let want = expected(b"good");
    let file = cache.local_file(&art.url, Some("bob")).unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"good").unwrap();
    assert!(
        cache
            .cached_file(&art.url, None, want, HitPolicy::Strict)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        cache.verified_file(&art, want, HitPolicy::Strict).await,
        Err(VerifiedFileError::Artifact(
            ArtifactError::OfflineMiss { .. }
        ))
    ));
    let first = cache
        .cached_file(&art.url, Some("bob"), want, HitPolicy::ReuseVerified)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.verification, Verification::Hashed);
    assert_eq!(first.path, file);
    let wrong = mismatch(
        cache
            .cached_file(
                &art.url,
                Some("bob"),
                expected(b"nope"),
                HitPolicy::ReuseVerified,
            )
            .await
            .unwrap_err(),
    );
    assert_eq!(wrong.observed_sha256, Some(want.sha256));
    cache
        .cached_file(&art.url, Some("bob"), want, HitPolicy::Strict)
        .await
        .unwrap();
    fs::write(&file, b"oops").unwrap();
    let stamp = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(123456);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let changed = mismatch(
        cache
            .cached_file(&art.url, Some("bob"), want, HitPolicy::ReuseVerified)
            .await
            .unwrap_err(),
    );
    assert_eq!(changed.observed_sha256, Some(expected(b"oops").sha256));
    let missing = cache.local_file(&art.url, None).unwrap();
    fs::create_dir_all(&missing).unwrap();
    let directory = ExpectedArtifact {
        size: missing.metadata().unwrap().len(),
        ..want
    };
    assert!(
        cache
            .cached_file(&art.url, None, directory, HitPolicy::TrustSize)
            .await
            .is_err()
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn waits_for_coursier_writer_then_accepts_the_repaired_file() {
    let server = MockServer::start(|_| MockResponse::not_found()).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path());
    let art = Artifact::new(format!("{}/a.jar", server.base_url));
    let path = cache.local_file(&art.url, None).unwrap();
    let lock = try_acquire_file_lock(dir.path(), &path).unwrap().unwrap();
    fs::write(&path, b"corrupt").unwrap();
    let task = tokio::spawn(async move {
        cache
            .verified_file(&art, expected(b"good"), HitPolicy::Strict)
            .await
    });
    tokio::time::sleep(Duration::from_millis(75)).await;
    assert!(!task.is_finished());
    fs::write(&path, b"good").unwrap();
    lock.release().await;
    let reused = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reused.status, TransferStatus::Present);
    assert_eq!(reused.verification, Verification::Hashed);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn readers_never_observe_invalid_bytes_and_parallel_repairs_share_one_transfer() {
    let bad = Arc::new(AtomicBool::new(true));
    let flag = bad.clone();
    let server = MockServer::start(move |_| {
        MockResponse::ok(if flag.load(Ordering::SeqCst) {
            "nope"
        } else {
            "good"
        })
        .with_delay(Duration::from_millis(60))
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path());
    let art = Artifact::new(format!("{}/a.jar", server.base_url));
    let path = cache.local_file(&art.url, None).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"old!").unwrap();
    let want = expected(b"good");
    let mut task = Box::pin(cache.verified_file(&art, want, HitPolicy::Strict));
    loop {
        tokio::select! {
            result=&mut task=>{assert_eq!(mismatch(result.unwrap_err()).source,IntegritySource::Downloaded);break;}
            ()=tokio::task::yield_now()=>assert_eq!(fs::read(&path).unwrap(),b"old!"),
        }
    }
    assert_eq!(fs::read(&path).unwrap(), b"old!");
    bad.store(false, Ordering::SeqCst);
    let other = FileCache::with_location(dir.path());
    let (a, b) = tokio::join!(
        cache.verified_file(&art, want, HitPolicy::Strict),
        other.verified_file(&art, want, HitPolicy::Strict)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.bytes_downloaded + b.bytes_downloaded, 4);
    assert!(matches!(
        (a.status, b.status),
        (TransferStatus::Present, TransferStatus::Repaired)
            | (TransferStatus::Repaired, TransferStatus::Present)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"good");
    assert_eq!(server.count("GET", "/a.jar"), 2);
}

#[tokio::test]
async fn local_sources_remain_untouched_and_copies_use_the_same_integrity_checks() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("input.jar");
    fs::write(&src, b"wrong").unwrap();
    let art = Artifact::new(url::Url::from_file_path(&src).unwrap().as_str());
    let cache = FileCache::with_location(dir.path().join("cache"));
    let want = expected(b"good");
    let err = mismatch(
        cache
            .verified_file(&art, want, HitPolicy::Strict)
            .await
            .unwrap_err(),
    );
    assert_eq!(err.source, IntegritySource::Cached);
    assert_eq!(fs::read(&src).unwrap(), b"wrong");
    let copied = cache.clone().with_local_artifacts_should_be_cached(true);
    let err = mismatch(
        copied
            .verified_file(&art, want, HitPolicy::Strict)
            .await
            .unwrap_err(),
    );
    assert_eq!(err.source, IntegritySource::Downloaded);
    assert!(!copied.local_file(&art.url, None).unwrap().exists());
    fs::write(&src, b"good").unwrap();
    let file = copied
        .verified_file(&art, want, HitPolicy::Strict)
        .await
        .unwrap();
    assert_eq!(file.status, TransferStatus::Downloaded);
    assert_eq!(fs::read(file.path).unwrap(), b"good");
    let direct = cache
        .verified_file(&art, want, HitPolicy::ReuseVerified)
        .await
        .unwrap();
    assert_eq!(direct.verification, Verification::Hashed);
    assert_eq!(direct.path, src);
    assert_eq!(dir_layout(dir.path()), ["input.jar"]);
}

#[tokio::test]
async fn rejects_excess_gzip_framing_even_if_decoded_payload_is_valid() {
    let mut encoded = gzip_bytes(b"").repeat(200);
    encoded.extend(gzip_bytes(b"good"));
    let server = MockServer::start(move |_| {
        MockResponse::ok(encoded.clone()).with_header("Content-Encoding", "gzip")
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(dir.path());
    let art = Artifact::new(format!("{}/artifact.jar", server.base_url));
    let err = cache
        .verified_file(&art, expected(b"good"), HitPolicy::Strict)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            VerifiedFileError::Artifact(ArtifactError::DownloadError { .. })
        ),
        "{err:?}"
    );
    assert!(!cache.local_file(&art.url, None).unwrap().exists());
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn missing_local_sources_are_not_found_for_direct_and_copied_files() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("missing.jar");
    let art = Artifact::new(url::Url::from_file_path(&src).unwrap().as_str());
    for copy in [false, true] {
        let cache = FileCache::with_location(dir.path().join("cache"))
            .with_local_artifacts_should_be_cached(copy);
        let err = cache
            .verified_file(&art, expected(b"good"), HitPolicy::Strict)
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                VerifiedFileError::Artifact(ArtifactError::NotFound {
                    http_status: None,
                    ..
                })
            ),
            "{err:?}"
        );
        assert!(!cache.local_file(&art.url, None).unwrap().exists());
    }
}
