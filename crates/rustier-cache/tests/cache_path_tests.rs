use std::path::{Path, PathBuf};

use rustier_cache::{ArtifactError, default_cache_dir, escape_path, local_file};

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
fn default_cache_dir_ends_with_v1_when_env_unset() {
    if std::env::var_os("COURSIER_CACHE").is_none() {
        assert_eq!(
            default_cache_dir().file_name().and_then(|s| s.to_str()),
            Some("v1")
        );
    }
}
