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

## Explain a historical selection offline

```rust
use rustier::{Module, lock::{LockedFetch, PathLimits}};

fn explain(bytes: &[u8], module: &Module) -> Result<(), serde_json::Error> {
    let saved: LockedFetch = serde_json::from_slice(bytes)?;
    let graph = saved.resolution();
    let report = graph.explain(module, PathLimits { max_paths: 50, max_steps: 100_000 });
    for path in report.paths {
        for step in path {
            println!("{:?} requested {} and got {} ({:?})",
                step.requester, step.edge.requested_version,
                step.selection.version, step.selection.source);
        }
    }
    if report.step_limit_hit {
        println!("Traversal stopped early. At least {} paths omitted.", report.omitted);
    } else if report.omitted > 0 {
        println!("{} paths omitted.", report.omitted);
    }
    Ok(())
}
```

This example needs only the saved record. A missing module returns no
selection. A selected module can have no publications, as with a POM-only
dependency. Use `selection` for one decision, `requests_for` for incoming
requests, `evictions` for demonstrably unsatisfied requests and
`publications_for` on the fetch for all publication outcomes, including
omissions and siblings.

`paths_to` lazily yields paths in depth-first root order. Each step joins
the edge to its target node and selection. The root index distinguishes
identical declarations. Contexts preserve exclusions and transitivity.
A path never repeats a node, while `edges` retains cycle edges. As with
`ResolutionGraph::paths_to`, a later request for the same module in a
different context (for example, with additional exclusions) has its own
path and counts toward the limits. Distinct
paths can display identical coordinates. Their root occurrences or effective
contexts can still differ.

`explain` prunes unrelated branches with a linear pass over the graph,
then spends one step per candidate edge in the walk. It keeps the first
`max_paths` paths and counts further matches until the walk ends or runs
out of steps. Choose both limits for your application. See
[graph queries](graph-queries.md) for management and eviction semantics.

## Compare two captures

Resolve the affected group normally, then compare the old and new snapshots.
An upgrade can add or remove transitive modules and change the version shared
by several roots.

```rust
use rustier::lock::{Change, LockedFetch};

fn changes(old: &LockedFetch, new: &LockedFetch) {
    let diff = old.diff(new);
    for change in diff.resolution.selections {
        match change {
            Change::Added(s) => println!("Added {:?}", s.module),
            Change::Removed(s) => println!("Removed {:?}", s.module),
            Change::Changed { before, after } => {
                println!("{:?} {} -> {}", before.module, before.version, after.version);
            }
        }
    }
}
```

`LockedResolution::diff` reports environment, selection and request changes.
A selection can change solely because of its source, constraint or version
scheme. Requests compare the declared, managed and effective versions,
requested scheme, satisfaction and relative order within each parent.
A change to exclusions, configuration, publication, optionality or
transitivity creates a separate context, reported as removal and addition.

`LockedFetch::diff` also compares ordered publication occurrences by module
and publication identity. It reports filename versions, source and alias
changes, optionality, outcomes and sibling associations. Compare trusted
digests separately for byte-level changes.

Diffs borrow both snapshots. Match modules by full coordinate including
attributes. Local IDs need only be valid on their own side of the comparison.
Contexts with identical visible settings pair in discovery order. Repeated
requests and publications with the same identity pair in occurrence order.
For matched records, Rustier keeps a longest subsequence of unchanged
occurrences in the same relative order. It reports the remaining moves as
changes. Inserting or moving a single entry leaves unrelated matches alone. The result lists removals
and changes in prior order, followed by additions in new order. Parent groups
are compared in context order with roots first.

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

See the [validation report](lock-validation.md) for a downstream comparison,
measurements and a standalone harness for checking other workloads.
