use std::path::Path;
use std::time::Instant;

use rustier::{
    CachePolicy, FileCache, MavenRepository, ResolutionError, Resolver, Version, core::Requester,
    os_info_for,
};
use tempfile::tempdir;
use unlocked_consumer::Repository;

struct Case {
    name: &'static str,
    roots: &'static [&'static str],
    classpath: &'static [&'static str],
    edges: &'static [&'static str],
    cold_requests: usize,
}

// Each closure starts with an empty cache. Count both files and SHA-1 sidecars.
const CASES: &[Case] = &[
    Case {
        name: "compile",
        roots: &["org:app:1"],
        classpath: &["app:1", "shared:1"],
        edges: &["app:1>shared:1"],
        cold_requests: 8,
    },
    Case {
        name: "test",
        roots: &["org:app:1", "org:test:1"],
        classpath: &["app:1", "test:1", "shared:2"],
        edges: &["app:1>shared:2", "test:1>shared:2"],
        cold_requests: 12,
    },
    Case {
        name: "plugin",
        roots: &["org:plugin:1"],
        classpath: &["plugin:1", "shared:3"],
        edges: &["plugin:1>shared:3"],
        cold_requests: 8,
    },
    Case {
        name: "boot",
        roots: &["org:boot:1"],
        classpath: &["boot:1", "shared:4"],
        edges: &["boot:1>shared:4"],
        cold_requests: 8,
    },
    Case {
        name: "dynamic",
        roots: &["org:shared:[1,3)"],
        classpath: &["shared:2"],
        edges: &[],
        cold_requests: 6,
    },
];

fn resolver(repo: &Repository, cache: &Path) -> Resolver {
    Resolver::with_cache(FileCache::with_location(cache))
        .with_repositories([MavenRepository::new(repo.url())])
}

#[derive(Debug, Eq, PartialEq)]
struct Summary {
    paths: Vec<String>,
    selected: Vec<String>,
    edges: Vec<String>,
}

impl Case {
    fn expected(&self) -> Summary {
        let paths = self
            .classpath
            .iter()
            .map(|coord| {
                let (name, v) = coord.split_once(':').unwrap();
                format!("http/127.0.0.1%3APORT/maven/org/{name}/{v}/{name}-{v}.jar")
            })
            .collect();
        let mut selected: Vec<_> = self.classpath.iter().map(|s| s.to_string()).collect();
        selected.sort();
        Summary {
            paths,
            selected,
            edges: self.edges.iter().map(|s| s.to_string()).collect(),
        }
    }
}

async fn fetch(resolver: &Resolver, case: &Case, cache: &Path, repo: &Repository) -> Summary {
    let result = resolver
        .fetch(case.roots.iter().map(|s| s.parse().unwrap()))
        .run()
        .await
        .unwrap();
    assert!(result.warnings().is_empty());
    let authority = repo
        .url()
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/maven")
        .unwrap()
        .replace(':', "%3A");
    let paths = result
        .file_paths()
        .map(|p| {
            assert!(p.is_file());
            p.strip_prefix(cache)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/")
                .replace(&authority, "127.0.0.1%3APORT")
        })
        .collect();
    let graph = result.resolution().graph();
    let selected = graph
        .selected_modules()
        .iter()
        .map(|(m, s)| format!("{}:{}", m.name, s.version))
        .collect();
    let coord = |id| {
        let m = &graph.node(id).unwrap().dependency.module;
        format!("{}:{}", m.name, graph.selected_modules()[m].version)
    };
    let mut edges: Vec<_> = graph
        .edges()
        .filter_map(|edge| {
            let Requester::Dependency(parent) = edge.requester else {
                return None;
            };
            Some(format!("{}>{}", coord(parent), coord(edge.target)))
        })
        .collect();
    edges.sort();
    Summary {
        paths,
        selected,
        edges,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_cold_warm_and_concurrent_scopes() {
    let repo = Repository::start().await;
    for case in CASES {
        let dir = tempdir().unwrap();
        let resolver = resolver(&repo, dir.path());
        for (phase, expected) in [("cold", case.cold_requests), ("warm", 0)] {
            let before = repo.requests().len();
            let start = Instant::now();
            let summary = fetch(&resolver, case, dir.path(), &repo).await;
            let elapsed = start.elapsed();
            let requests = repo.requests();
            let new = &requests[before..];
            println!(
                "rustier {} {phase} requests={} elapsed={elapsed:?} {summary:?}",
                case.name,
                new.len()
            );
            assert_eq!(summary, case.expected());
            assert_eq!(new.len(), expected, "{new:?}");
        }
    }
    // All five solves share providers and the same disk cache, never a graph.
    let dir = tempdir().unwrap();
    let resolver = resolver(&repo, dir.path());
    let solve = |i: usize| fetch(&resolver, &CASES[i], dir.path(), &repo);
    for _ in 0..2 {
        let (compile, test, plugin, boot, dynamic) =
            tokio::join!(solve(0), solve(1), solve(2), solve(3), solve(4));
        for (actual, case) in [compile, test, plugin, boot, dynamic]
            .into_iter()
            .zip(CASES)
        {
            assert_eq!(actual, case.expected());
        }
    }
    assert_eq!(solve(0).await, CASES[0].expected());
}

#[tokio::test(flavor = "current_thread")]
async fn list_versions_and_refresh_timestamped_snapshot() {
    let repo = Repository::start().await;
    let dir = tempdir().unwrap();
    let resolver = resolver(&repo, dir.path());
    for expected in [2, 0] {
        let before = repo.requests().len();
        let listing = resolver
            .versions("org:shared".parse().unwrap())
            .run()
            .await
            .unwrap();
        let versions = listing.versions().unwrap();
        assert_eq!(
            versions
                .available
                .iter()
                .map(Version::as_str)
                .collect::<Vec<_>>(),
            ["1", "2", "3", "4"]
        );
        assert_eq!(repo.requests().len() - before, expected);
    }

    for build in [1, 2] {
        repo.snapshot(build);
        let before = repo.requests().len();
        let op = resolver.fetch(["org:snap:1-SNAPSHOT".parse().unwrap()]);
        let result = if build == 1 {
            op
        } else {
            op.with_new_cache(
                FileCache::with_location(dir.path())
                    .with_cache_policies([CachePolicy::ForceDownload]),
            )
        }
        .run()
        .await
        .unwrap();
        let [record] = result.artifacts().records() else {
            panic!("expected one snapshot JAR")
        };
        let info = record.selection.as_ref().unwrap();
        let concrete = format!("1-2026010{build}.000000-{build}");
        assert_eq!(info.version.as_str(), "1-SNAPSHOT");
        assert_eq!(info.file_version.as_str(), concrete);
        let path = record
            .outcome
            .path()
            .unwrap()
            .strip_prefix(dir.path())
            .unwrap();
        assert!(path.ends_with(format!("maven/org/snap/1-SNAPSHOT/snap-{concrete}.jar")));
        let requests = repo.requests();
        assert_eq!(requests.len() - before, 7);
        println!(
            "snapshot {build} requests={} path={path:?}",
            requests.len() - before
        );
        assert!(
            requests[before..]
                .iter()
                .any(|p| p.ends_with("maven-metadata.xml"))
        );
    }
}

async fn platform(resolver: &Resolver, mac: bool) -> Vec<String> {
    let (os, arch, jdk) = if mac {
        ("macos", "aarch64", "21")
    } else {
        ("linux", "x86_64", "1.8")
    };
    let result = resolver
        .fetch(["org:platform:1".parse().unwrap()])
        .map_resolution_params(|p| {
            let p = p
                .with_os_info(os_info_for(os, arch))
                .with_jdk_version(Version::new(jdk));
            if mac {
                p.add_profiles(["optin".to_owned()])
            } else {
                p
            }
        })
        .run()
        .await
        .unwrap();
    result
        .file_paths()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

async fn failure(resolver: &Resolver) -> (String, Option<u16>) {
    let err = resolver
        .resolve(["org:missing:1".parse().unwrap()])
        .run()
        .await
        .unwrap_err();
    let ResolutionError::CantDownloadModule {
        module,
        per_repository_errors,
        ..
    } = err
    else {
        panic!("unexpected diagnostic {err:?}")
    };
    let error = per_repository_errors
        .last()
        .unwrap()
        .error
        .transfer()
        .unwrap();
    (module.repr(), error.http_status())
}

#[tokio::test(flavor = "current_thread")]
async fn independent_environments_and_failures() {
    let repo = Repository::start().await;
    let cold_linux = platform(&resolver(&repo, tempdir().unwrap().path()), false).await;
    let cold_mac = platform(&resolver(&repo, tempdir().unwrap().path()), true).await;
    let cold_error = failure(&resolver(&repo, tempdir().unwrap().path())).await;
    println!("linux={cold_linux:?} mac={cold_mac:?} failure={cold_error:?}");
    assert_eq!(cold_linux, ["platform-1.jar", "linux-1.jar"]);
    assert_eq!(
        cold_mac,
        ["platform-1.jar", "optin-1.jar", "modern-1.jar", "mac-1.jar"]
    );
    assert_eq!(cold_error, ("org:missing".to_owned(), Some(404)));
    let dir = tempdir().unwrap();
    let shared = resolver(&repo, dir.path());
    for _ in 0..2 {
        let (mac, error, linux) = tokio::join!(
            platform(&shared, true),
            failure(&shared),
            platform(&shared, false)
        );
        assert_eq!(linux, cold_linux);
        assert_eq!(mac, cold_mac);
        assert_eq!(error, cold_error);
    }
}

/// Optional parity check. No Coursier or Python is used by the CI test.
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Coursier 2.1.27 and Python 3"]
async fn coursier_parity() {
    use std::process::Command;
    let version = Command::new("cs").arg("version").output().unwrap();
    assert_eq!(String::from_utf8(version.stdout).unwrap().trim(), "2.1.27");
    let repo = Repository::start().await;
    for case in CASES {
        let dir = tempdir().unwrap();
        for (phase, expected) in [("cold", case.cold_requests), ("warm", 0)] {
            let mut cmd = Command::new("python3");
            cmd.arg("compare.py")
                .arg(repo.url())
                .arg(dir.path())
                .args(case.roots);
            let before = repo.requests().len();
            let start = Instant::now();
            let output = tokio::task::spawn_blocking(move || cmd.output())
                .await
                .unwrap()
                .unwrap();
            let elapsed = start.elapsed();
            let count = repo.requests().len() - before;
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            println!(
                "coursier {} {phase} requests={count} elapsed={elapsed:?}",
                case.name
            );
            assert!(output.status.success(), "{diagnostic}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            let summary = case.expected();
            let normalized: Vec<_> = summary
                .paths
                .into_iter()
                .chain(summary.selected)
                .chain(summary.edges)
                .collect();
            assert_eq!(stdout.lines().collect::<Vec<_>>(), normalized);
            assert_eq!(count, expected);
        }
    }
}
