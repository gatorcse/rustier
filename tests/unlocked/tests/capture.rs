//! Optional capture using the same public API and loopback fixture as unlocked callers.
#![cfg(feature = "lock")]

use rustier::{FileCache, MavenRepository, Resolver, Version, lock::LockedFetch, os_info_for};
use tempfile::tempdir;
use unlocked_consumer::Repository;

async fn capture(os: &str, arch: &str) -> LockedFetch {
    let repo = Repository::start().await;
    let dir = tempdir().unwrap();
    let resolver = Resolver::with_cache(FileCache::with_location(dir.path()))
        .with_repositories([MavenRepository::new(repo.url())])
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for(os, arch))
                .with_jdk_version(Version::new("17"))
        });
    let fetch =
        resolver.fetch(["org:app:1", "org:test:1", "org:platform:1"].map(|s| s.parse().unwrap()));
    let cold = fetch.run().await.unwrap();
    let count = repo.requests().len();
    let locked = LockedFetch::capture(&cold).unwrap();
    #[cfg(feature = "serde")]
    unlocked_consumer::evidence::check_capture(&cold, &locked);
    let warm = fetch.run().await.unwrap();
    let second = LockedFetch::capture(&warm).unwrap();
    assert_eq!(locked, second);
    assert_eq!(count, repo.requests().len());
    #[cfg(feature = "serde")]
    assert_eq!(
        serde_json::to_vec(&locked).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    locked
}

#[tokio::test]
async fn independent_systems() {
    let linux = capture("Linux", "amd64").await;
    let mac = capture("Mac OS X", "aarch64").await;
    let contains = |graph: &LockedFetch, name: &str| {
        graph
            .resolution()
            .selections()
            .iter()
            .any(|s| s.module.name == name)
    };
    assert!(contains(&linux, "linux"));
    assert!(!contains(&mac, "linux"));
    assert!(contains(&mac, "mac"));
    assert!(contains(&linux, "modern"));
    let delta = linux.diff(&mac);
    assert!(delta.resolution.environment.is_some());
    assert!(delta.resolution.selections.iter().any(
        |change| matches!(change, rustier::lock::Change::Removed(s) if s.module.name == "linux")
    ));
    assert!(delta.publications.iter().any(
        |change| matches!(change, rustier::lock::Change::Added(p) if p.selection.module.name == "mac")
    ));
}

#[cfg(feature = "serde")]
#[tokio::test]
async fn portable_bytes_across_processes() {
    const CHILD: &str = "RUSTIER_CAPTURE_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let locked = capture("Linux", "amd64").await;
        println!("GRAPH={}", serde_json::to_string(&locked).unwrap());
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "portable_bytes_across_processes", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    // The child's server, cache and resolver no longer exist.
    let stdout = String::from_utf8(child.stdout).unwrap();
    let bytes = stdout
        .lines()
        .find_map(|line| line.strip_prefix("GRAPH="))
        .unwrap();
    let restored = unlocked_consumer::read_snapshot(bytes.as_bytes()).unwrap();
    // No repository or cache exists during this explanation.
    let shared = "org:shared".parse().unwrap();
    let why = restored.resolution().explain(
        &shared,
        rustier::lock::PathLimits {
            max_paths: 10,
            max_steps: 100,
        },
    );
    assert_eq!(why.selection.unwrap().version, "2");
    assert_eq!(why.paths.len(), 2);
    assert_eq!(restored.resolution().evictions().count(), 1);
    assert_eq!(restored.publications_for(&shared).count(), 1);
    let independent = capture("Linux", "amd64").await;
    assert!(restored.diff(&independent).is_empty());
    assert_eq!(restored, independent);
    assert_eq!(bytes, serde_json::to_string(&independent).unwrap());
    assert!(!bytes.contains("127.0.0.1"));
}

#[cfg(feature = "serde")]
#[tokio::test]
async fn independent_request_order_does_not_change_saved_graphs() {
    use rustier::lock::Change;
    async fn run(reverse: bool) -> (Vec<u8>, Vec<u8>) {
        let repo = Repository::start().await;
        let dir = tempdir().unwrap();
        let resolver = Resolver::with_cache(FileCache::with_location(dir.path()))
            .with_repositories([MavenRepository::new(repo.url())]);
        let compile = resolver.fetch(["org:app:1".parse().unwrap()]);
        let test = compile
            .clone()
            .add_dependency("org:test:1".parse().unwrap());
        let save = |fetch: rustier::FetchResult| {
            let snapshot = LockedFetch::capture(&fetch).unwrap();
            unlocked_consumer::evidence::check_capture(&fetch, &snapshot);
            serde_json::to_vec(&snapshot).unwrap()
        };
        let (a, b) = if reverse {
            (test, compile)
        } else {
            (compile, test)
        };
        let first = save(a.run().await.unwrap());
        let second = save(b.run().await.unwrap());
        let requests = repo.requests().len();
        assert_eq!(first, save(a.run().await.unwrap()));
        assert_eq!(second, save(b.run().await.unwrap()));
        assert_eq!(requests, repo.requests().len());
        if reverse {
            (second, first)
        } else {
            (first, second)
        }
    }
    let captures = run(false).await;
    assert_eq!(captures, run(true).await);
    let (first, second) = captures;
    let before = unlocked_consumer::read_snapshot(&first[..]).unwrap();
    let after = unlocked_consumer::read_snapshot(&second[..]).unwrap();
    let delta = before.diff(&after);
    assert!(delta.resolution.environment.is_none());
    assert_eq!(delta.resolution.selections.len(), 2);
    assert!(delta.resolution.selections.iter().any(|d| matches!(d,
        Change::Changed {before,after} if before.module.name == "shared" &&
        before.version == "1" && after.version == "2"
    )));
    assert!(delta.resolution.selections.iter().any(|d| matches!(d,
        Change::Added(s) if s.module.name == "test"
    )));
    assert!(after.diff(&before).publications.iter().any(|d| matches!(d,
        Change::Removed(p) if p.selection.module.name == "test"
    )));
}
