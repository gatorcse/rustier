use std::path::{Path, PathBuf};

use rustier_cache::{
    ArtifactError, auxiliary_file, clear_auxiliary_files, default_cache_dir, error_file,
    escape_path, length_file, local_file, lock_file, structure_lock_file, temporary_file, ttl_file,
    write_no_follow,
};

#[test]
fn escape_path_matches_coursier_v1_rules() {
    assert_eq!(
        escape_path("https/repo1.maven.org/maven2/foo/bar-1.0.jar"),
        "https/repo1.maven.org/maven2/foo/bar-1.0.jar"
    );
    assert_eq!(
        escape_path("https/example.com/a b+c:d=e?f&g#h@i$j"),
        "https/example.com/a%20b%2Bc%3Ad%3De%3Ff%26g%23h%40i%24j"
    );
    assert_eq!(
        escape_path("https/example.com/café"),
        "https/example.com/caf%E9"
    );
}

#[test]
fn local_file_maps_http_https_dir_user_and_file_urls() {
    let cache = Path::new("/tmp/coursier-cache-v1");

    let jar = local_file(
        "https://repo1.maven.org/maven2/org/example/lib/1.0/lib-1.0.jar",
        cache,
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        jar,
        cache.join("https/repo1.maven.org/maven2/org/example/lib/1.0/lib-1.0.jar")
    );

    let with_user = local_file(
        "https://repo.example.com/maven2/a.pom",
        cache,
        Some("alice"),
        false,
    )
    .unwrap();
    assert_eq!(
        with_user,
        cache.join("https/alice%40repo.example.com/maven2/a.pom")
    );

    let dir_url = local_file(
        "https://repo1.maven.org/maven2/org/example/lib/",
        cache,
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        dir_url,
        cache.join("https/repo1.maven.org/maven2/org/example/lib/.directory")
    );

    let local_direct = local_file("file:///tmp/my-repo/a.jar", cache, None, false).unwrap();
    assert_eq!(local_direct, PathBuf::from("/tmp/my-repo/a.jar"));

    let local_cached = local_file("file:///tmp/my-repo/a.jar", cache, None, true).unwrap();
    assert_eq!(local_cached, cache.join("file/tmp/my-repo/a.jar"));
}

#[test]
fn local_file_rejects_traversal_and_invalid_urls() {
    let cache = Path::new("/tmp/coursier-cache-v1");

    assert!(matches!(
        local_file("https://example.com/../../etc/passwd", cache, None, false),
        Err(ArtifactError::DownloadError { .. })
    ));
    assert!(matches!(
        local_file("not-a-url", cache, None, false),
        Err(ArtifactError::DownloadError { .. })
    ));
    assert!(matches!(
        local_file("http:relative/path", cache, None, false),
        Err(ArtifactError::DownloadError { .. })
    ));
}

#[test]
fn sidecar_filenames_match_coursier_v1_layout() {
    let cache = Path::new("/tmp/cache");
    let target = Path::new("/tmp/cache/https/example.com/foo.jar");

    assert_eq!(
        temporary_file(target),
        Path::new("/tmp/cache/https/example.com/.foo.jar.part")
    );
    assert_eq!(
        lock_file(target),
        Path::new("/tmp/cache/https/example.com/foo.jar.lock")
    );
    assert_eq!(
        ttl_file(target),
        Path::new("/tmp/cache/https/example.com/.foo.jar.checked")
    );
    assert_eq!(
        error_file(target),
        Path::new("/tmp/cache/https/example.com/.foo.jar.error")
    );
    assert_eq!(
        length_file(&temporary_file(target)),
        Path::new("/tmp/cache/https/example.com/.foo.jar.part.length")
    );
    assert_eq!(
        auxiliary_file(target, "SHA-1"),
        Path::new("/tmp/cache/https/example.com/.foo.jar__sha1")
    );
    assert_eq!(
        auxiliary_file(target, "SHA-256.computed"),
        Path::new("/tmp/cache/https/example.com/.foo.jar__sha256.computed")
    );
    assert_eq!(
        structure_lock_file(cache),
        Path::new("/tmp/cache/.structure.lock")
    );
}

#[test]
fn write_no_follow_replaces_symlinks_without_modifying_target() {
    let tmp = tempfile::tempdir().unwrap();
    let victim = tmp.path().join("victim.txt");
    std::fs::write(&victim, b"untouched").unwrap();

    let link_path = tmp.path().join("link.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, &link_path).unwrap();

    write_no_follow(&link_path, b"safe").unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    assert_eq!(std::fs::read(&link_path).unwrap(), b"safe");

    let target = tmp.path().join("foo.jar");
    let aux1 = auxiliary_file(&target, "SHA-1");
    let aux2 = auxiliary_file(&target, "SHA-1.computed");
    std::fs::write(&aux1, b"a").unwrap();
    std::fs::write(&aux2, b"b").unwrap();
    clear_auxiliary_files(&target).unwrap();
    assert!(!aux1.exists());
    assert!(!aux2.exists());

    // Just verify default_cache_dir returns a non-empty path ending in `v1` when COURSIER_CACHE is unset.
    if std::env::var_os("COURSIER_CACHE").is_none() {
        assert_eq!(
            default_cache_dir().file_name().and_then(|s| s.to_str()),
            Some("v1")
        );
    }
}
