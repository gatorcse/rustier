# Capturing an external resolution

Enable the `lock` feature to capture typed records. The `serde` feature includes
`lock` and adds serialization and validated deserialization. Both features are
off by default. Resolution, fetch, version queries and [replay](replay.md)
work independently of either feature.

## Pick the operation to capture

For a metadata-only query, call
`LockedResolution::capture(resolved.resolution())?`. For a classpath, take the
graph and publications from the fetch that actually produced it. An additional
solve could observe changed metadata.

```rust
use rustier::lock::LockedFetch;

fn save(fetched: &rustier::FetchResult) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let snapshot = LockedFetch::capture(fetched)?;
    Ok(serde_json::to_vec(&snapshot)?)
}
```

The example uses the `serde` feature and the application's own `serde_json`
dependency. Capture performs no downloads, file reads or calls to user hooks.
It requires a completed successful solve. If a pruned path needs a filter
or mapper decision that was never recorded, capture fails with
`LockError::IncompleteResolution`. Extra files without a typed Maven identity
also fail capture. Keep those files separately or capture just the resolution.

## Inspect a saved graph

```rust
use rustier::lock::LockedFetch;

fn explain(bytes: &[u8]) -> Result<(), serde_json::Error> {
    let snapshot: LockedFetch = serde_json::from_slice(bytes)?;
    let graph = snapshot.resolution();
    for (position, edge) in graph.roots().iter().enumerate() {
        let node = &graph.nodes()[edge.target.0];
        let selected = &graph.selections()[node.selection.0];
        println!("root {position} requested {} and got {} ({:?})",
            edge.requested_version, selected.version, selected.source);
    }
    Ok(())
}
```

Root occurrences are ordered, including duplicates. For other requests, the
node containing the edge in `children` is the requester. Node IDs are local
to the graph. Retain distinct nodes even when they reference the same module
selection. Their exclusions, transitivity or children can differ. Use a visited
set when traversing cycles. See [graph queries](graph-queries.md) for the
meaning of declarations, management, satisfaction and selection reasons.

The graph's `format` field versions the whole record, including publications
when present. Version 1 uses module order for selections and breadth-first
discovery order for nodes. Reading a top-level record checks the version,
references, reachability and consistency of version decisions and publication
associations. A validated graph is historical evidence. It cannot establish
that today's workspace inputs are still compatible.

## Restore files separately

Publication positions include optional omissions and duplicate requests.
Only successful occurrences produce replay items. For each one, supply an
`ExpectedArtifact` with a trusted byte length and SHA-256. Use the exact
publication position or Maven key, including its concrete snapshot filename.
Conflicting evidence for the same key fails the operation.

```rust
use rustier::{cache::ExpectedArtifact, lock::{LockedFetch, LockError},
              replay::{MavenKey, ReplayItem}};
use std::collections::HashMap;

fn replay_list(
    snapshot: &LockedFetch,
    trusted: &HashMap<MavenKey, ExpectedArtifact>,
) -> Result<Vec<ReplayItem>, LockError> {
    snapshot.replay_items(|_, key| trusted.get(key).copied())
}
```

Pass the resulting list to `resolver.replay([list])`. Normal replay checks the
bytes. A graph or publication record alone provides no digest guarantee.
[Replay restrictions](replay.md) still apply, including concrete snapshot
versions and supported Maven layouts.

## What the caller owns

Capture one graph per independent classpath and environment. The environment
includes OS, JDK, explicit profile choices and default configuration.
Coordinates, logical repository IDs, aliases, version schemes and profile
names are application-visible data. Use public labels for them. Rustier
omits transport URLs, local paths, credentials, raw property maps, cache
state and callbacks. It cannot detect secrets placed inside ordinary names.

The application chooses the enclosing encoding, cross-graph deduplication,
workspace edges, local outputs, trusted digests, invalidation policy and
writes. No lockfile is created by Rustier.
