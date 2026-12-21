//! Time an array of saved LockedFetch values without a resolver, runtime or cache.

use rustier::lock::{LockedFetch, PathLimits};
use rustier::{Module, ModuleName, Organization};
use std::hint::black_box;
use std::time::Instant;

fn measure<T>(label: &str, mut run: impl FnMut() -> T) {
    let mut times = Vec::new();
    for _ in 0..31 {
        let start = Instant::now();
        let result = black_box(run());
        times.push(start.elapsed());
        drop(result);
    }
    times.sort_unstable();
    println!("{label} median {:?} p95 {:?}", times[15], times[29]);
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let bytes = std::fs::read(args.next().expect("expected JSON array file")).unwrap();
    let decode = || serde_json::from_slice::<Vec<LockedFetch>>(&bytes).unwrap();
    if let Some(copies) = args.next() {
        let n: usize = copies.to_str().unwrap().parse().unwrap();
        assert!(n > 0);
        let batches: Vec<_> = (0..n).map(|_| decode()).collect();
        black_box(&batches);
        return;
    }

    let batch = decode();
    assert!(!batch.is_empty());
    let encode = || serde_json::to_vec(&batch).unwrap();
    let encoded = encode();
    let restored: Vec<LockedFetch> = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(batch, restored);
    assert_eq!(serde_json::to_vec(&restored).unwrap(), encoded);
    let queries: Vec<_> = batch
        .iter()
        .flat_map(|fetch| {
            let graph = fetch.resolution();
            graph.selections().iter().map(move |s| {
                let c = &s.module;
                let module = Module::try_new(
                    Organization::new(&c.organization),
                    ModuleName::new(&c.name),
                    c.attributes.clone(),
                )
                .unwrap();
                (graph, module)
            })
        })
        .collect();
    println!(
        "{} contexts, {} selections, {} compact JSON bytes",
        batch.len(),
        queries.len(),
        encoded.len()
    );
    measure("encode", encode);
    measure("decode + validate", decode);
    let limits = PathLimits {
        max_paths: 50,
        max_steps: 100_000,
    };
    measure("explain all", || {
        for (graph, module) in &queries {
            let why = black_box(graph.explain(module, limits));
            assert!(why.selection.is_some() && !why.step_limit_hit);
        }
    });
    measure("unchanged diff", || {
        for (before, after) in batch.iter().zip(&restored) {
            assert!(black_box(before.diff(after)).is_empty());
        }
    });
}
