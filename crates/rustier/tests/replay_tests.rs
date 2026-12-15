mod common;

use std::fs;
use std::num::NonZeroUsize;

use common::TestHttpServer;
use rustier::cache::{
    ExpectedArtifact, IntegritySource, TransferStatus, Verification, VerifiedFileError,
};
use rustier::replay::{
    Fallback, MavenKey, Operation, ReplayError, ReplayFailure, ReplayItem, ReplayWarning, Trust,
    Unavailable,
};
use rustier::routing::{Lookup, RepositoryRouting, Selection, SourceId};
use rustier::{CachePolicy, Classifier, Extension, FileCache, MavenRepository, Resolver, Version};

const ABC: ExpectedArtifact = ExpectedArtifact {
    size: 3,
    sha256: [
        186, 120, 22, 191, 143, 1, 207, 234, 65, 65, 64, 222, 93, 174, 34, 35, 176, 3, 97, 163,
        150, 23, 122, 156, 180, 16, 255, 97, 242, 0, 21, 173,
    ],
};
const A: &str = "/A/org/example/lib/1/lib-1.jar";
const B: &str = "/B/org/example/lib/1/lib-1.jar";

fn server(routes: &[(&str, u16, &[u8])]) -> TestHttpServer {
    TestHttpServer::start(
        routes
            .iter()
            .map(|(p, s, b)| (p.to_string(), (*s, b.to_vec())))
            .collect(),
    )
}

fn item(version: &str) -> ReplayItem {
    ReplayItem::new(
        MavenKey::new(
            "org.example:lib".parse().unwrap(),
            Version::new(version),
            Extension::jar(),
        ),
        ABC,
    )
}

fn sources(server: &TestHttpServer) -> RepositoryRouting {
    RepositoryRouting::new(["A", "B"].map(|id| {
        (
            SourceId::new(id),
            MavenRepository::new(format!("{}/{id}", server.base_url)),
        )
    }))
    .unwrap()
}

fn resolver(cache: &FileCache, server: &TestHttpServer) -> Resolver {
    Resolver::with_cache(cache.clone()).with_routing(sources(server))
}

#[tokio::test]
async fn cold_exact_files_once_with_original_positions_and_no_metadata() {
    let other = "/A/org/example/lib/1.0/lib-1.0.jar";
    let snapshot = "/A/org/example/lib/2-SNAPSHOT/lib-2-20261201.010203-4-linux-x86_64.tar.gz";
    let http = server(&[
        (A, 200, b"abc"),
        (other, 200, b"abc"),
        (snapshot, 200, b"abc"),
    ]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let first = item("1");
    let second = item("1.0");
    let mut native = item("2-20261201.010203-4");
    assert_eq!(
        native.key,
        item("2-SNAPSHOT")
            .key
            .with_snapshot(Version::new("2-20261201.010203-4"))
    );
    native.key.extension = Extension::new("tar.gz");
    native.key = native.key.with_classifier(Classifier::new("linux-x86_64"));
    let lists = [
        vec![first.clone(), native.clone(), first.clone()],
        vec![],
        vec![second.clone(), first.clone()],
    ];
    let request = resolver(&cache, &http)
        .replay(lists.clone())
        .with_parallelism(NonZeroUsize::new(2).unwrap());
    let report = request.run().await.unwrap();
    assert_eq!(report.list_count(), 3);
    assert_eq!(report.records().len(), 3);
    assert_eq!(report.stats().downloaded, 3);
    assert_eq!(report.stats().verified, 3);
    assert_eq!(report.stats().bytes_downloaded, 9);
    for (i, list) in lists.iter().enumerate() {
        let ordered = report.list(i).unwrap();
        assert_eq!(ordered.len(), list.len());
        for (record, input) in ordered.zip(list) {
            assert_eq!(record.key, input.key);
            assert_eq!(fs::read(record.path().unwrap()).unwrap(), b"abc");
            assert!(std::ptr::eq(record, report.record(&input.key).unwrap()));
        }
    }
    assert!(report.list(3).is_none());
    for (record, path) in report.records().iter().zip([A, snapshot, other]) {
        assert_eq!(
            record.path().unwrap(),
            cache
                .local_file(&format!("{}{path}", http.base_url), None)
                .unwrap()
        );
    }
    let warm = request.run().await.unwrap().stats();
    assert_eq!(warm.present, 3);
    assert_eq!(warm.verified, 3);
    assert_eq!(warm.bytes_downloaded, 0);
    let mut actual = http.requests();
    actual.sort();
    let mut expected = [A, other, snapshot].map(|p| format!("GET {p}"));
    expected.sort();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn projection_errors_precede_all_io() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let resolver = resolver(&cache, &http);
    for expected in [
        ExpectedArtifact { size: 4, ..ABC },
        ExpectedArtifact {
            sha256: [0; 32],
            ..ABC
        },
    ] {
        let mut other = item("1");
        other.expected = expected;
        assert!(
            matches!(resolver.replay([[item("1")],[other]]).run().await,Err(ReplayError::Conflict{first:ABC,second,..}) if second==expected)
        );
    }
    let mut left = item("1");
    left.key = left.key.with_classifier(Classifier::new("native.linux"));
    let mut right = item("1");
    right.key = right.key.with_classifier(Classifier::new("native"));
    right.key.extension = Extension::new("linux.jar");
    assert!(matches!(
        resolver.replay([[left], [right]]).run().await,
        Err(ReplayError::AmbiguousPath { .. })
    ));
    let mut bad: Vec<_> = [
        "",
        "1+",
        "latest.release",
        "[1,2)",
        "LATEST",
        "2-SNAPSHOT",
        "..",
        "1%2f2",
        "1/2",
        "1?x",
        "1#x",
    ]
    .into_iter()
    .map(item)
    .collect();
    let mut mismatched = item("1-SNAPSHOT");
    mismatched.key = mismatched
        .key
        .with_snapshot(Version::new("2-20261201.010203-4"));
    bad.push(mismatched);
    for invalid in ["", ".jar", "bad%5Cname", "x\\y", "x/y", "x..y", "x:1"] {
        let mut ext = item("1");
        ext.key.extension = Extension::new(invalid);
        let mut classifier = item("1");
        classifier.key = classifier.key.with_classifier(Classifier::new(invalid));
        bad.extend([ext, classifier]);
    }
    for invalid in bad {
        assert!(
            matches!(
                resolver
                    .replay([[item("1")], [invalid.clone()]])
                    .run()
                    .await,
                Err(ReplayError::InvalidKey { .. })
            ),
            "{invalid:?}"
        );
    }
    assert!(http.requests().is_empty());
    assert_eq!(temp.path().read_dir().unwrap().count(), 0);
}

#[tokio::test]
async fn fallback_verdict_is_reusable_by_an_independent_offline_consumer() {
    for status in [404, 410] {
        let http = server(&[(A, status, b""), (B, 200, b"abc")]);
        let temp = tempfile::tempdir().unwrap();
        let cache = FileCache::with_location(temp.path());
        let input = item("1").with_hint(SourceId::new("A"));
        let cold = resolver(&cache, &http)
            .replay([[input.clone()]])
            .with_trust(Trust::Fast)
            .run()
            .await
            .unwrap();
        let record = &cold.records()[0];
        assert_eq!(record.attempts.len(), 4);
        assert!(
            matches!(&record.attempts[2].result,Err(ReplayFailure::Transfer(VerifiedFileError::Artifact(e))) if e.http_status()==Some(status))
        );
        assert!(matches!(
            &record.warnings[..],
            [ReplayWarning::Fallback { attempt: 2 }]
        ));
        let fresh = resolver(&FileCache::with_location(temp.path()), &http)
            .replay([[input]])
            .with_trust(Trust::Fast)
            .with_download_cache(|_, _| panic!("cache probes must not need credentials"));
        for report in [
            fresh.lookup().await.unwrap(),
            fresh.run().await.unwrap(),
            fresh.offline().run().await.unwrap(),
        ] {
            let hit = &report.records()[0];
            assert_eq!(hit.path(), record.path());
            let restored = hit.result.as_ref().unwrap();
            assert_eq!(restored.source.id, SourceId::new("B"));
            let expected = if cfg!(unix) {
                Verification::Reused
            } else {
                Verification::Hashed
            };
            assert_eq!(restored.file.verification, expected);
            assert_eq!(report.stats().verified, usize::from(!cfg!(unix)));
            assert_eq!(hit.attempts.len(), 2);
            assert!(hit.attempts.iter().all(|a| a.operation == Operation::Cache));
        }
        assert_eq!(http.requests(), [format!("GET {A}"), format!("GET {B}")]);
    }
}

#[tokio::test]
async fn lookup_offline_and_local_only_do_not_configure_downloads() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let request = resolver(&cache, &http)
        .replay([[item("1")]])
        .with_download_cache(|_, _| panic!("offline"));
    let lookup = request.lookup().await.unwrap();
    assert!(matches!(
        lookup.records()[0].result,
        Err(ReplayFailure::Missing)
    ));
    let local = cache.with_cache_policies([CachePolicy::LocalOnly]);
    let automatic = resolver(&local, &http)
        .replay([[item("1")]])
        .with_download_cache(|_, _| panic!("local only"));
    for req in [automatic, request.offline()] {
        let error = req.run().await.unwrap_err();
        let report = error.partial().unwrap();
        assert_eq!(report.stats().failed, 1);
        assert!(matches!(
            report.records()[0].result,
            Err(ReplayFailure::Missing)
        ));
    }
    assert!(http.requests().is_empty());
}

#[tokio::test]
async fn only_an_eligible_unambiguous_hint_can_trust_size() {
    let http = server(&[(A, 200, b"abc"), (B, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let a = item("1").with_hint(SourceId::new("A"));
    let b = item("1").with_hint(SourceId::new("B"));
    let base = resolver(&cache, &http);
    let cold = base.replay([[b.clone()]]).run().await.unwrap();
    let path = cold.records()[0].path().unwrap();
    fs::write(path, b"xyz").unwrap();
    let fast = base
        .replay([[b.clone()]])
        .with_trust(Trust::Fast)
        .offline()
        .run()
        .await
        .unwrap();
    assert_eq!(
        fast.records()[0].result.as_ref().unwrap().file.verification,
        Verification::SizeOnly
    );
    let filtered = sources(&http).with_selector(|_, lookup| {
        assert!(matches!(lookup, Lookup::Publication { .. }));
        Selection::only([SourceId::new("B")])
    });
    for request in [
        base.replay([[a.clone()]]),
        base.replay([[a.clone()]]).with_routing(filtered),
        base.replay([[item("1").with_hint(SourceId::new("retired"))]]),
        base.replay([[item("1")]]),
        base.replay([[a], [b.clone()]]),
    ] {
        let report = request.with_trust(Trust::Fast).lookup().await.unwrap();
        assert!(
            matches!(&report.records()[0].result,Err(ReplayFailure::Transfer(VerifiedFileError::Mismatch(m))) if m.source==IntegritySource::Cached)
        );
    }
    let strict = base.replay([[b]]);
    let repaired = strict.run().await.unwrap();
    assert_eq!(fs::read(path).unwrap(), b"abc");
    assert_eq!(repaired.stats().repaired, 1);
    assert_eq!(repaired.stats().downloaded, 1);
    assert_eq!(repaired.stats().verified, 1);
    assert!(matches!(
        repaired.records()[0].warnings[..],
        [ReplayWarning::CorruptCopy { attempt: 0 }]
    ));
    assert_eq!(http.requests(), [format!("GET {B}"), format!("GET {B}")]);
}

#[tokio::test]
async fn aliases_respect_publication_eligibility() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let aliases = RepositoryRouting::new(["A", "alias"].map(|name| {
        (
            SourceId::new(name),
            MavenRepository::new(format!("{}/A", http.base_url)),
        )
    }))
    .unwrap();
    let request = Resolver::with_cache(cache)
        .with_routing(aliases.clone())
        .replay([[item("1").with_hint(SourceId::new("alias"))]]);
    let cold = request.run().await.unwrap();
    let source = &cold.records()[0].result.as_ref().unwrap().source;
    assert_eq!(source.id, SourceId::new("alias"));
    assert_eq!(source.aliases, [SourceId::new("A"), SourceId::new("alias")]);
    let single = request
        .clone()
        .with_routing(
            aliases
                .clone()
                .with_selector(|_, _| Selection::only([SourceId::new("A")])),
        )
        .lookup()
        .await
        .unwrap();
    let record = &single.records()[0];
    assert_eq!(
        record.result.as_ref().unwrap().source.id,
        SourceId::new("A")
    );
    assert!(matches!(
        record.warnings[..],
        [ReplayWarning::IneligibleHint(_)]
    ));
    let denied = request
        .with_routing(aliases.with_selector(|_, _| Selection::only([])))
        .lookup()
        .await
        .unwrap();
    assert!(matches!(
        denied.records()[0].result,
        Err(ReplayFailure::NoEligibleSource)
    ));
    assert!(denied.records()[0].attempts.is_empty());
    assert_eq!(http.requests(), [format!("GET {A}")]);
}

#[tokio::test]
async fn fallback_on_local_configuration_failure_requires_opt_in() {
    let http = server(&[(B, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let request = resolver(&cache, &http)
        .replay([[item("1")]])
        .with_download_cache(|source, cache| {
            if source.id.as_str() == "A" {
                Err(Unavailable::Credentials)
            } else {
                Ok(cache.clone())
            }
        });
    let error = request.run().await.unwrap_err();
    assert!(matches!(
        error.partial().unwrap().records()[0].result,
        Err(ReplayFailure::Unavailable(Unavailable::Credentials))
    ));
    let report = request
        .with_fallback(Fallback::MissingOrUnavailable)
        .run()
        .await
        .unwrap();
    let record = &report.records()[0];
    assert!(matches!(
        record.attempts[2].result,
        Err(ReplayFailure::Unavailable(Unavailable::Credentials))
    ));
    assert!(matches!(
        record.warnings[..],
        [ReplayWarning::Fallback { attempt: 2 }]
    ));
    assert_eq!(http.requests(), [format!("GET {B}")]);
}

#[tokio::test]
async fn terminal_errors_keep_other_successes_and_never_try_a_second_download() {
    let good = "/A/org/example/lib/2/lib-2.jar";
    for status in [401, 403, 503, 200, 404] {
        let http = server(&[(A, status, b"xyz"), (B, 200, b"abc"), (good, 200, b"abc")]);
        let temp = tempfile::tempdir().unwrap();
        let cache = FileCache::with_location(temp.path()).with_retry(0);
        let fallback = if status == 404 {
            Fallback::Never
        } else {
            Fallback::MissingOrUnavailable
        };
        let error = resolver(&cache, &http)
            .replay([[item("1"), item("2")]])
            .with_fallback(fallback)
            .run()
            .await
            .unwrap_err();
        let report = error.partial().unwrap();
        assert_eq!(report.stats().failed, 1);
        assert_eq!(report.stats().downloaded, 1);
        assert_eq!(report.stats().bytes_downloaded, 3);
        assert!(report.records()[1].path().is_some());
        let record = &report.records()[0];
        assert!(record.path().is_none());
        assert_eq!(
            record
                .attempts
                .iter()
                .filter(|a| a.operation == Operation::Download)
                .count(),
            1
        );
        let Err(ReplayFailure::Transfer(error)) = &record.result else {
            panic!("{record:?}")
        };
        if status == 200 {
            assert!(
                matches!(error,VerifiedFileError::Mismatch(m) if m.source==IntegritySource::Downloaded)
            );
        } else {
            assert!(
                matches!(error,VerifiedFileError::Artifact(e) if e.http_status()==Some(status)),
                "{error:?}"
            );
        }
        assert!(
            !cache
                .local_file(&format!("{}{A}", http.base_url), None)
                .unwrap()
                .exists()
        );
        assert!(http.requests().iter().all(|s| !s.contains("/B/")));
    }
}

#[tokio::test]
async fn concurrent_replay_waits_for_a_single_writer() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let first = resolver(&FileCache::with_location(temp.path()), &http).replay([[item("1")]]);
    let second = resolver(&FileCache::with_location(temp.path()), &http).replay([[item("1")]]);
    let (a, b) = tokio::join!(first.run(), second.run());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.records()[0].path(), b.records()[0].path());
    let statuses = [a, b].map(|r| r.records()[0].result.as_ref().unwrap().file.status);
    assert!(statuses.contains(&TransferStatus::Downloaded));
    assert!(statuses.contains(&TransferStatus::Present));
    assert_eq!(http.requests(), [format!("GET {A}")]);
}

#[tokio::test]
async fn username_scoped_paths_are_discoverable_without_loading_secrets() {
    use rustier::cache::{DirectCredentials, FileCredentials};
    use rustier::core::Authentication;

    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path()).add_credentials(
        DirectCredentials::new(&http.base_url, "alice", "fixture")
            .with_match_host(true)
            .with_https_only(false),
    );
    let request = resolver(&cache, &http).replay([[item("1")]]);
    let cold = request.run().await.unwrap();
    let expected = cache
        .local_file(&format!("{}{A}", http.base_url), Some("alice"))
        .unwrap();
    assert_eq!(cold.records()[0].path(), Some(expected.as_path()));
    let direct = request.lookup().await.unwrap();
    assert_eq!(direct.records()[0].path(), Some(expected.as_path()));
    let fresh = FileCache::with_location(temp.path())
        .add_credentials(FileCredentials::new(temp.path().join("missing"), false));
    let repo = MavenRepository::new(format!("{}/A", http.base_url))
        .with_authentication(Some(Authentication::from_user("alice")));
    let hit = Resolver::with_cache(fresh)
        .with_repositories([repo])
        .replay([[item("1")]])
        .offline()
        .run()
        .await
        .unwrap();
    assert_eq!(hit.records()[0].path(), Some(expected.as_path()));
    assert_eq!(http.requests(), [format!("GET {A}")]);
}

#[tokio::test]
async fn direct_local_maven_files_are_hashed_in_place_and_never_repaired() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let file = repo.join(A.strip_prefix("/A/").unwrap());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"abc").unwrap();
    let local = MavenRepository::new(url::Url::from_directory_path(&repo).unwrap().to_string());
    let routes = RepositoryRouting::new([(SourceId::new("local"), local)]).unwrap();
    let cache = FileCache::with_location(temp.path().join("cache"));
    let request = Resolver::with_cache(cache)
        .with_routing(routes)
        .replay([[item("1").with_hint(SourceId::new("local"))]])
        .with_trust(Trust::Fast)
        .with_download_cache(|_, _| panic!("local files need no download configuration"));
    let report = request.run().await.unwrap();
    let hit = report.records()[0].result.as_ref().unwrap();
    assert_eq!(hit.file.verification, Verification::Hashed);
    assert_eq!(hit.file.path, file);
    fs::write(&file, b"xyz").unwrap();
    let error = request.run().await.unwrap_err();
    assert!(
        matches!(&error.partial().unwrap().records()[0].result,Err(ReplayFailure::Transfer(VerifiedFileError::Mismatch(m))) if m.source==IntegritySource::Cached)
    );
    assert_eq!(fs::read(&file).unwrap(), b"xyz");
    assert_eq!(file.parent().unwrap().read_dir().unwrap().count(), 1);
}

#[cfg(feature = "blocking")]
#[test]
fn blocking_probe_and_restore_share_the_same_cache() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let request = resolver(&cache, &http).replay([[item("1")]]);
    assert_eq!(request.lookup_blocking().unwrap().stats().failed, 1);
    assert_eq!(request.run_blocking().unwrap().stats().downloaded, 1);
    assert_eq!(request.lookup_blocking().unwrap().stats().present, 1);
    assert_eq!(http.requests(), [format!("GET {A}")]);
}

#[tokio::test]
async fn missing_local_file_allows_fallback_but_a_bad_local_file_stops_it() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("repo");
    let local = MavenRepository::new(url::Url::from_directory_path(&dir).unwrap().to_string());
    let remote = MavenRepository::new(format!("{}/A", http.base_url));
    let cache = FileCache::with_location(temp.path().join("cache"));
    let request = Resolver::with_cache(cache)
        .with_repositories([local, remote])
        .replay([[item("1")]]);
    let error = request
        .clone()
        .with_fallback(Fallback::Never)
        .run()
        .await
        .unwrap_err();
    assert!(
        matches!(&error.partial().unwrap().records()[0].result,Err(ReplayFailure::Transfer(VerifiedFileError::Artifact(e))) if e.is_not_found())
    );
    let file = dir.join(A.strip_prefix("/A/").unwrap());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"xyz").unwrap();
    let error = request.run().await.unwrap_err();
    assert!(matches!(
        error.partial().unwrap().records()[0].result,
        Err(ReplayFailure::Transfer(VerifiedFileError::Mismatch(_)))
    ));
    assert!(http.requests().is_empty());
    fs::remove_file(file).unwrap();
    let report = request.run().await.unwrap();
    assert_eq!(report.stats().downloaded, 1);
    assert_eq!(http.requests(), [format!("GET {A}")]);
}

#[tokio::test]
async fn unreadable_secondary_cache_does_not_block_primary_download() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let invalid = cache
        .local_file(&format!("{}{B}", http.base_url), None)
        .unwrap();
    fs::create_dir_all(invalid).unwrap();
    let request = resolver(&cache, &http).replay([[item("1")]]);
    let probe = request.lookup().await.unwrap();
    assert!(matches!(
        probe.records()[0].result,
        Err(ReplayFailure::Transfer(_))
    ));
    let report = request.run().await.unwrap();
    let record = &report.records()[0];
    assert!(matches!(
        record.warnings[..],
        [ReplayWarning::CacheProbeFailed { attempt: 1 }]
    ));
    assert!(record.attempts[1].result.is_err());
    assert_eq!(
        record.result.as_ref().unwrap().source.id,
        SourceId::new("A")
    );
    assert_eq!(http.requests(), [format!("GET {A}")]);
}

#[tokio::test]
async fn partial_or_ambiguous_hints_cannot_weaken_trust() {
    let http = server(&[]);
    let temp = tempfile::tempdir().unwrap();
    let cache = FileCache::with_location(temp.path());
    let path = cache
        .local_file(&format!("{}{B}", http.base_url), None)
        .unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"xyz").unwrap();
    let b = item("1").with_hint(SourceId::new("B"));
    for entries in [[b.clone(), item("1")], [item("1"), b]] {
        let report = resolver(&cache, &http)
            .replay([entries])
            .with_trust(Trust::Fast)
            .lookup()
            .await
            .unwrap();
        let record = &report.records()[0];
        assert_eq!(record.attempts[0].source.id, SourceId::new("B"));
        assert!(matches!(
            record.warnings[..],
            [ReplayWarning::CorruptCopy { attempt: 0 }]
        ));
        assert!(record.result.is_err());
    }
    let root = format!("{}/B", http.base_url);
    let repo = MavenRepository::new(&root);
    let second = repo
        .clone()
        .with_authentication(Some(rustier::core::Authentication::from_user("alice")));
    let report = Resolver::with_cache(cache)
        .with_repositories([repo, second])
        .replay([[item("1").with_hint(SourceId::new(root))]])
        .with_trust(Trust::Fast)
        .lookup()
        .await
        .unwrap();
    assert!(matches!(
        report.records()[0].warnings[0],
        ReplayWarning::AmbiguousHint(_)
    ));
    assert!(report.records()[0].result.is_err());
    assert!(http.requests().is_empty());
}

#[tokio::test]
async fn only_eligible_sources_are_validated_before_probing_any_files() {
    let http = server(&[(A, 200, b"abc")]);
    let temp = tempfile::tempdir().unwrap();
    let routes = RepositoryRouting::new([
        (
            SourceId::new("plain"),
            MavenRepository::new(format!("{}/A", http.base_url)),
        ),
        (
            SourceId::new("ambiguous"),
            MavenRepository::new(format!("{}/B%2Fmaven", http.base_url)),
        ),
    ])
    .unwrap();
    let request = Resolver::with_cache(FileCache::with_location(temp.path()))
        .with_routing(routes.clone())
        .replay([[item("1")]]);
    assert!(
        matches!(request.run().await,Err(ReplayError::UnsupportedSource(id)) if id.as_str()=="ambiguous")
    );
    assert!(http.requests().is_empty());
    let filtered = routes.with_selector(|_, _| Selection::only([SourceId::new("plain")]));
    assert_eq!(
        request
            .clone()
            .with_routing(filtered)
            .run()
            .await
            .unwrap()
            .stats()
            .downloaded,
        1
    );
    assert!(matches!(
        request.lookup().await,
        Err(ReplayError::UnsupportedSource(_))
    ));
    assert_eq!(http.requests(), [format!("GET {A}")]);
}
