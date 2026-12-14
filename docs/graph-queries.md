# Explaining a resolution

Call `resolution.graph()` after a solve. This reads processed metadata
in memory. It requires no extra downloads, cache scan or lockfile. Use the
same graph for multiple queries. The examples use `rustier::core` types,
also available directly from `rustier_core`.

## Requests and paths

`graph.roots()` preserves every root occurrence. `Requester::Root(i)` indexes
`resolution.root_dependencies()`, including repeated requests. Each edge's
`requested` is the effective dependency after configuration and dependency
management, before version selection. For child edges,
`Requester::Dependency(id)` identifies the requesting context. Use
`graph.node(id)` for that context and `graph.node(edge.target)` for the
dependency after selection. Keep IDs local to one graph.

```rust
for path in graph.paths_to(&module).take(10) {
    for edge in path {
        println!("{:?} requested {}", edge.requester, edge.requested.repr());
    }
}
```

Paths follow actual dependency contexts. If A excludes Y below X and B
allows Y through X, only B explains Y. A path cannot repeat the same node.
The graph itself retains cycle edges. Enumerating every simple path can be
expensive. Use `edges()` to inspect each contextual request once or
`selected_modules()` to get one version per selected module, including
modules with no evictions. Combine selections across independent
classpaths in the caller.

## Eviction policy

```rust
for edge in graph.evictions() {
    let selected = &graph.selected_modules()[&edge.requested.module];
    let scheme = selected.version_scheme.as_deref()
        .or(edge.requested_version_scheme.as_deref());
    println!("{} -> {} ({:?}, {:?})",
        edge.requested.repr(), selected.version, selected.source, scheme);
}
```

A satisfied interval is accepted. `Satisfaction::Unknown` covers unresolved
requests and dynamic selectors that cannot be checked from the current
selection. Only demonstrably unsatisfied requests appear in `evictions()`.
The requested POM's effective `info.versionScheme` may be absent when
reconciliation skipped that POM. Applications choose their compatibility,
fallback, force exemption and severity policies.

## Independent and aligned classpaths

Resolve compile and test roots independently to allow X 1 on compile and
X 2 on test. Sharing metadata I/O does not share version decisions. For a
deliberately aligned compile view, use
`let aligned = test.subset(compile.root_dependencies())?;`. The resulting
view keeps X 2 while its graph still shows the request for X 1. Keep roots
within the parent graph. Subsetting performs no new metadata lookup.

`SelectionSource` distinguishes ordinary reconciliation, configured forces
(including wildcard and Scala policy forces), rule retries and inherited
alignment. Every selection carried over from the parent counts as inherited,
even if an independent solve might agree. Alignment prevents incompatible
rule retries. `force_versions()` includes configured and retry forces.
`alignment_versions()` contains inherited constraints separately. A subset
keeps only reachable conflicts and fetch errors, including required parent
POMs, imported BOMs and requested versions later evicted. A reachable
conflict stays unresolved even when only one side appears in a view.
Inspect `errors()` and `conflicts()` on failed resolutions. Missing projects
have no selected version entry. A dependency expansion error such as a parent
cycle appears on that node's `error` field. Other paths remain queryable.
As before, `subset()` returns an error for such a failure within its roots.
