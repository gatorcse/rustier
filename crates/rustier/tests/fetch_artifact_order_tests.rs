use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rustier::cache::ArtifactError;
use rustier::core::{ArtifactFetch, BoxFuture};
use rustier::{Artifact, Cache, RepositoryError, fetch_artifacts};

#[derive(Default)]
struct TestCache {
    miss_first_a: bool,
    a_calls: AtomicUsize,
    active: Mutex<HashSet<String>>,
}

impl ArtifactFetch for TestCache {
    fn fetch<'a>(&'a self, _: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        unreachable!("no metadata needed for a direct download")
    }
}

impl Cache for TestCache {
    fn file<'a>(&'a self, artifact: &'a Artifact) -> BoxFuture<'a, Result<PathBuf, ArtifactError>> {
        Box::pin(async move {
            let url = &artifact.url;
            assert!(
                self.active.lock().unwrap().insert(url.clone()),
                "concurrent request for {url}"
            );
            tokio::task::yield_now().await;
            self.active.lock().unwrap().remove(url);

            if url == "missing"
                || (url == "a"
                    && self.a_calls.fetch_add(1, Ordering::Relaxed) == 0
                    && self.miss_first_a)
            {
                return Err(ArtifactError::NotFound {
                    file: url.clone(),
                    permanent: Some(true),
                    http_status: None,
                });
            }
            let cache = if self.miss_first_a {
                "primary"
            } else {
                "fallback"
            };
            Ok(PathBuf::from(cache).join(url))
        })
    }
}

#[tokio::test]
async fn equal_artifacts_keep_each_input_position() {
    let a = Artifact::new("a");
    let artifacts = [a.clone(), Artifact::new("b"), a];
    let fetched = fetch_artifacts(&artifacts, &TestCache::default(), &[])
        .await
        .unwrap();
    let expected: Vec<_> = artifacts
        .into_iter()
        .map(|a| {
            let path = PathBuf::from("fallback").join(&a.url);
            (a, Some(path))
        })
        .collect();
    assert_eq!(outcomes(&fetched), expected);
}

#[tokio::test]
async fn retries_and_optional_misses_remain_at_their_original_positions() {
    let primary = TestCache {
        miss_first_a: true,
        ..TestCache::default()
    };
    let fallback = Arc::new(TestCache::default());
    let a = Artifact::new("a");
    let b = Artifact::new("b");
    let mut changing = a.clone();
    changing.changing = true;
    let mut missing = Artifact::new("missing");
    missing.optional = true;
    let input = [
        a.clone(),
        missing.clone(),
        b.clone(),
        a.clone(),
        changing.clone(),
        missing.clone(),
    ];

    // Only the first A needs a retry. Its result must precede the other A
    // even though it completes in a later cache pass.
    let fallbacks: [Arc<dyn Cache>; 1] = [fallback.clone()];
    let fetched = fetch_artifacts(&input, &primary, &fallbacks).await.unwrap();
    assert_eq!(
        outcomes(&fetched),
        vec![
            (a.clone(), Some(PathBuf::from("fallback/a"))),
            (missing.clone(), None),
            (b, Some(PathBuf::from("primary/b"))),
            (a, Some(PathBuf::from("primary/a"))),
            (changing, Some(PathBuf::from("primary/a"))),
            (missing, None),
        ]
    );
    assert_eq!(primary.a_calls.load(Ordering::Relaxed), 3);
    assert_eq!(fallback.a_calls.load(Ordering::Relaxed), 1);
}

fn outcomes(result: &rustier::ArtifactsResult) -> Vec<(Artifact, Option<PathBuf>)> {
    result
        .records()
        .iter()
        .map(|r| {
            (
                r.artifact.clone().unwrap(),
                r.outcome.path().map(PathBuf::from),
            )
        })
        .collect()
}
