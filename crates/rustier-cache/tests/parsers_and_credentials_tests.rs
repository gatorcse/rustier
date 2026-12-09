use std::io::{self, ErrorKind};
use std::time::Duration;

use rustier_cache::{
    ArtifactError, CacheParseError, CachePolicy, DirectCredentials, FileCredentials, Ttl,
    compute_digest, default_checksums, digest_hex, parse_cache_policies, parse_cache_policy,
    parse_checksum, parse_checksums_env, parse_credentials, parse_credentials_seq, parse_duration,
    parse_raw_checksum, persisted_digest,
};

#[test]
fn cache_policy_parser_cases() {
    assert_eq!(
        parse_cache_policy("offline").unwrap(),
        CachePolicy::LocalOnly
    );
    assert_eq!(
        parse_cache_policy("offline-no-changing").unwrap(),
        CachePolicy::NoChangingLocalOnly
    );
    assert_eq!(
        parse_cache_policy("local").unwrap(),
        CachePolicy::LocalOnlyIfValid
    );
    assert_eq!(
        parse_cache_policy("update-local-changing").unwrap(),
        CachePolicy::LocalUpdateChanging
    );
    assert_eq!(
        parse_cache_policy("update-local").unwrap(),
        CachePolicy::LocalUpdate
    );
    assert_eq!(
        parse_cache_policy("update-local-no-changing").unwrap(),
        CachePolicy::NoChangingLocalUpdate
    );
    assert_eq!(
        parse_cache_policy("update-changing").unwrap(),
        CachePolicy::UpdateChanging
    );
    assert_eq!(parse_cache_policy("update").unwrap(), CachePolicy::Update);
    assert_eq!(
        parse_cache_policy("missing").unwrap(),
        CachePolicy::FetchMissing
    );
    assert_eq!(
        parse_cache_policy("missing-no-changing").unwrap(),
        CachePolicy::NoChangingFetchMissing
    );
    assert_eq!(
        parse_cache_policy("force").unwrap(),
        CachePolicy::ForceDownload
    );
    assert_eq!(
        parse_cache_policy("force-no-changing").unwrap(),
        CachePolicy::NoChangingForceDownload
    );
    assert_eq!(
        parse_cache_policy("bogus").unwrap_err(),
        CacheParseError::InvalidCachePolicy {
            value: "bogus".to_owned()
        }
    );
    let multi_policy_err = parse_cache_policies("bogus1,update,bogus2", None).unwrap_err();
    assert!(matches!(multi_policy_err, CacheParseError::Multiple { .. }));
    assert_eq!(multi_policy_err.flatten().len(), 2);

    let default = CachePolicy::default_policies();
    assert_eq!(
        parse_cache_policies("default", Some(&default)).unwrap(),
        default
    );
    assert_eq!(
        parse_cache_policies("pure", Some(&default)).unwrap(),
        vec![
            CachePolicy::NoChangingLocalOnly,
            CachePolicy::NoChangingFetchMissing
        ]
    );
    assert_eq!(
        parse_cache_policies("no-changing,update", Some(&default)).unwrap(),
        vec![
            CachePolicy::NoChangingLocalOnly,
            CachePolicy::NoChangingFetchMissing,
            CachePolicy::Update
        ]
    );
}

#[test]
fn parse_duration_and_checksums_env_cases() {
    assert_eq!(parse_duration("0").unwrap(), Ttl::Finite(Duration::ZERO));
    assert_eq!(parse_duration("inf").unwrap(), Ttl::Infinite);
    assert_eq!(parse_duration("Inf").unwrap(), Ttl::Infinite);
    assert_eq!(parse_duration("infinite").unwrap(), Ttl::Infinite);
    assert_eq!(
        parse_duration("24h").unwrap(),
        Ttl::Finite(Duration::from_secs(24 * 3600))
    );
    assert_eq!(
        parse_duration("24 hours").unwrap(),
        Ttl::Finite(Duration::from_secs(24 * 3600))
    );
    assert_eq!(
        parse_duration("30m").unwrap(),
        Ttl::Finite(Duration::from_secs(1800))
    );
    assert_eq!(
        parse_duration("500ms").unwrap(),
        Ttl::Finite(Duration::from_millis(500))
    );
    assert!(matches!(
        parse_duration("10lightyears").unwrap_err(),
        CacheParseError::InvalidDuration { .. }
    ));
    assert!(matches!(
        parse_duration("").unwrap_err(),
        CacheParseError::InvalidDuration { .. }
    ));

    assert_eq!(
        parse_checksums_env("sha256,sha-1,none,SHA-256"),
        vec![Some("SHA-256".to_owned()), Some("SHA-1".to_owned()), None]
    );
    assert_eq!(default_checksums(), vec![Some("SHA-1".to_owned()), None]);
}

#[test]
fn checksum_formats_and_persisted_digest() {
    let sha1 = "a94a8fe5ccb19ba61c4c0873d391e987982fbbd3";
    assert_eq!(
        parse_checksum(sha1).map(|b| digest_hex(&b)),
        Some(sha1.to_owned())
    );
    assert_eq!(
        parse_checksum(&format!("{sha1}  artifact.jar\n")).map(|b| digest_hex(&b)),
        Some(sha1.to_owned())
    );
    assert_eq!(
        parse_checksum(&format!(
            "SHA1(artifact.jar)= {}\n",
            sha1.to_ascii_uppercase()
        ))
        .map(|b| digest_hex(&b)),
        Some(sha1.to_owned())
    );
    assert_eq!(
        parse_checksum("A94A8FE5 CCB19BA6 1C4C0873 D391E987 982FBBD3").map(|b| digest_hex(&b)),
        Some(sha1.to_owned())
    );

    let raw_20 = [0x12u8; 20];
    assert_eq!(parse_raw_checksum(&raw_20), Some(raw_20.to_vec()));

    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let artifact_path = cache.join("https/example.com/test.jar");
    std::fs::create_dir_all(artifact_path.parent().unwrap()).unwrap();
    std::fs::write(&artifact_path, b"test").unwrap();

    let computed = compute_digest("SHA-1", &artifact_path).unwrap();
    assert_eq!(digest_hex(&computed), sha1);

    let persisted = persisted_digest(&cache, "SHA-1", &artifact_path).unwrap();
    assert_eq!(persisted, computed);
    let sidecar = rustier_cache::auxiliary_file(&artifact_path, "SHA-1.computed");
    assert_eq!(std::fs::read(&sidecar).unwrap(), computed);
}

#[test]
fn credentials_parsing_and_host_matching() {
    let c1 = parse_credentials("repo.example.com user:pass ").unwrap();
    assert_eq!(c1.host, "repo.example.com");
    assert_eq!(c1.username.as_deref(), Some("user"));
    assert_eq!(c1.password.as_deref(), Some("pass "));
    assert_eq!(c1.realm, None);

    let c2 = parse_credentials("https://repo.example.com:8443(Sonatype Nexus) bot:s3cr3t").unwrap();
    assert_eq!(c2.host, "https://repo.example.com:8443");
    assert_eq!(c2.realm.as_deref(), Some("Sonatype Nexus"));
    assert!(c2.auto_matches(
        "https://repo.example.com:8443/maven2/a",
        Some("Sonatype Nexus")
    ));
    assert!(!c2.auto_matches(
        "https://repo.example.com:8443/maven2/a",
        Some("Other Realm")
    ));
    assert!(!c2.auto_matches(
        "https://repo.example.com:9443/maven2/a",
        Some("Sonatype Nexus")
    ));
    assert!(!c2.auto_matches(
        "http://repo.example.com:8443/maven2/a",
        Some("Sonatype Nexus")
    ));

    // Bare host defaults to HTTPS-only; host matching is case-insensitive.
    assert!(c1.auto_matches("https://repo.example.com/a", None));
    assert!(!c1.auto_matches("http://repo.example.com/a", None));
    let mixed = DirectCredentials::new("Repo.Example.COM", "u", "p");
    assert!(mixed.auto_matches("https://repo.example.com/a", None));
    let mixed_parsed = parse_credentials("Repo.Example.COM user:pass").unwrap();
    assert!(mixed_parsed.auto_matches("https://repo.example.com/a", None));

    let http_ok = DirectCredentials::new("repo.example.com", "u", "p").with_https_only(false);
    assert!(http_ok.auto_matches("http://repo.example.com/a", None));
    assert!(http_ok.matches("http://repo.example.com/a", "u"));
    assert!(!http_ok.matches("http://bob@repo.example.com/a", "u"));

    let parsed_seq = parse_credentials_seq("a.com u1:p1\n\n  b.com(R) u2:p2").unwrap();
    assert_eq!(parsed_seq.len(), 2);

    let nested = parse_credentials("host(foo (bar)) user:a) b").unwrap();
    assert_eq!(nested.host, "host");
    assert_eq!(nested.realm.as_deref(), Some("foo (bar)"));
    assert_eq!(nested.username.as_deref(), Some("user"));
    assert_eq!(nested.password.as_deref(), Some("a) b"));

    assert!(matches!(
        parse_credentials("no-separator").unwrap_err(),
        CacheParseError::MalformedCredentials { .. }
    ));
    let multi_cred_err = parse_credentials_seq("bad1\nbad2").unwrap_err();
    assert!(matches!(multi_cred_err, CacheParseError::Multiple { .. }));
    assert_eq!(multi_cred_err.flatten().len(), 2);

    let props = r#"
repo1.host=https://repo.example.com:8443
repo1.username=alice
repo1.password=secret
repo1.realm=Nexus
repo1.https-only=true
repo1.pass-on-redirect=true
repo1.auto=true
"#;
    let file_creds = FileCredentials::parse(props, "test.properties").unwrap();
    assert_eq!(file_creds.len(), 1);
    assert_eq!(file_creds[0].host, "https://repo.example.com:8443");
    assert_eq!(file_creds[0].realm.as_deref(), Some("Nexus"));
    assert!(file_creds[0].pass_on_redirect);
}

#[test]
fn timeout_env_parsing_distinguishes_invalid_from_disabled() {
    assert_eq!(rustier_cache::parse_timeout_env_value("30"), None);
    assert_eq!(rustier_cache::parse_timeout_env_value("abc"), None);
    assert_eq!(rustier_cache::parse_timeout_env_value(""), None);
    assert_eq!(rustier_cache::parse_timeout_env_value("0"), Some(None));
    assert_eq!(rustier_cache::parse_timeout_env_value("0s"), Some(None));
    assert_eq!(rustier_cache::parse_timeout_env_value("inf"), Some(None));
    assert_eq!(
        rustier_cache::parse_timeout_env_value("45s"),
        Some(Some(Duration::from_secs(45)))
    );
    assert_eq!(
        rustier_cache::parse_timeout_env_value("250ms"),
        Some(Some(Duration::from_millis(250)))
    );

    assert_eq!(rustier_cache::parse_max_wait_env_value("30"), None);
    assert_eq!(rustier_cache::parse_max_wait_env_value("abc"), None);
    assert_eq!(rustier_cache::parse_max_wait_env_value(""), None);
    assert_eq!(
        rustier_cache::parse_max_wait_env_value("0"),
        Some(Some(Duration::ZERO))
    );
    assert_eq!(
        rustier_cache::parse_max_wait_env_value("0s"),
        Some(Some(Duration::ZERO))
    );
    assert_eq!(rustier_cache::parse_max_wait_env_value("inf"), Some(None));
    assert_eq!(
        rustier_cache::parse_max_wait_env_value("5s"),
        Some(Some(Duration::from_secs(5)))
    );
}

#[test]
fn file_credentials_java_properties_rules() {
    let props = concat!(
        "# comment with trailing continuation \\\n",
        "! second comment \\\r\n",
        "ignored=ignored\n",
        "repo.host : https\\://example.com\\:8443\r\n",
        "repo.username\\u0020ignored=nope\n",
        "repo.username \t alice\n",
        "repo.password pa\\\\ss\\=one\\:two\\t\\n\\f\\u0041\\u00e9\\uD83D\\uDE00\n",
        "repo.realm Line1 \\\r\n",
        "   #literal-hash\\\n",
        "   tail\\\\\n",
        "unrelated.key=value\n",
    );

    let creds = FileCredentials::parse(props, "creds.properties").unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0].host, "https://example.com:8443");
    assert_eq!(creds[0].username.as_deref(), Some("alice"));
    assert_eq!(
        creds[0].password.as_deref(),
        Some("pa\\ss=one:two\t\n\x0CAé😀")
    );
    assert_eq!(creds[0].realm.as_deref(), Some("Line1 #literal-hashtail\\"));

    let malformed = FileCredentials::parse(
        "r.host=h\nr.username=u\nr.password=\\u123",
        "bad.properties",
    )
    .unwrap_err();
    assert!(matches!(
        malformed,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));
}

#[test]
fn io_error_retryability_classification() {
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::NotFound,
        ErrorKind::InvalidInput,
        ErrorKind::ReadOnlyFilesystem,
        ErrorKind::StorageFull,
    ] {
        let err = ArtifactError::from(io::Error::new(kind, "permanent"));
        assert!(
            matches!(
                err,
                ArtifactError::DownloadError {
                    retryable: false,
                    ..
                }
            ),
            "expected permanent DownloadError for {kind:?}, got {err:?}"
        );
    }

    for kind in [
        ErrorKind::Interrupted,
        ErrorKind::WouldBlock,
        ErrorKind::TimedOut,
        ErrorKind::ConnectionReset,
        ErrorKind::UnexpectedEof,
        ErrorKind::ResourceBusy,
    ] {
        let err = ArtifactError::from(io::Error::new(kind, "transient"));
        assert!(
            matches!(
                err,
                ArtifactError::DownloadError {
                    retryable: true,
                    ..
                }
            ),
            "expected transient DownloadError for {kind:?}, got {err:?}"
        );
    }
}
