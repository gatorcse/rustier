//! Measure a normal fetch with and without the optional features compiled in.
//! With serde, pass an output path to also measure and save captures.

use rustier::{FileCache, MavenRepository, Resolver, Version, os_info_for};
use std::hint::black_box;
use std::time::{Duration, Instant};
use unlocked_consumer::Repository;

fn report(label: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    println!(
        "{label} median {:?} p95 {:?}",
        times[times.len() / 2],
        times[times.len() * 95 / 100]
    );
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    #[cfg(not(feature = "serde"))]
    assert!(
        std::env::args_os().nth(1).is_none(),
        "saving a capture requires --features serde"
    );
    let repo = Repository::start().await;
    let dir = tempfile::tempdir().unwrap();
    let resolver = Resolver::with_cache(FileCache::with_location(dir.path()))
        .with_repositories([MavenRepository::new(repo.url())])
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for("Linux", "amd64"))
                .with_jdk_version(Version::new("17"))
        });
    let fetch =
        resolver.fetch(["org:app:1", "org:test:1", "org:platform:1"].map(|s| s.parse().unwrap()));
    let cold = fetch.run().await.unwrap();
    let requests = repo.requests().len();
    println!(
        "cold {} publications, {requests} requests",
        cold.artifacts().records().len()
    );
    let mut times = Vec::new();
    for _ in 0..101 {
        let start = Instant::now();
        let warm = black_box(fetch.run().await.unwrap());
        times.push(start.elapsed());
        assert_eq!(
            cold.artifacts().records().len(),
            warm.artifacts().records().len()
        );
    }
    report("warm fetch", times);
    assert_eq!(requests, repo.requests().len());

    #[cfg(feature = "serde")]
    if let Some(path) = std::env::args_os().nth(1) {
        use rustier::lock::LockedFetch;
        let locked = LockedFetch::capture(&cold).unwrap();
        unlocked_consumer::evidence::check_capture(&cold, &locked);
        let mut times = Vec::new();
        for _ in 0..101 {
            let start = Instant::now();
            let saved = black_box(LockedFetch::capture(&cold).unwrap());
            times.push(start.elapsed());
            assert_eq!(locked, saved);
        }
        report("capture", times);
        let file = std::fs::File::create_new(path).unwrap();
        serde_json::to_writer(file, &[locked]).unwrap();
    }
}
