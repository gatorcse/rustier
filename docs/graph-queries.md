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

## Which version did a dependency ask for?

Use the graph from the operation that produced the classpath. For example,
a versionless root can pick up 1.0 from a platform BOM. The compile graph
selects 1.0. A separate test request with an additional explicit 2.0 root
can select 2.0 while retaining the managed 1.0 request on the first edge.

| Question | Evidence |
| --- | --- |
| What did the caller or POM declare? | `edge.declared_version` after property expansion. An empty constraint represents an omitted version. |
| Did management supply a version? | `edge.management` records the constraint and source, including an assignment equal to the declaration. |
| What reached reconciliation? | `edge.requested.version_constraint` includes any dependency mapping. Satisfaction and evictions use this value. |
| What won and why? | Look up `edge.requested.module` in `graph.selected_modules()` for the concrete version and `SelectionSource`. |

```rust
let graph = fetched.resolution().graph();
for edge in graph.roots() {
    let Some(managed) = &edge.management else { continue };
    if let Some(bom) = managed.source.bom() {
        println!("{} supplied {} for {}", bom.repr(),
            managed.constraint.as_str(), edge.requested.module.repr());
    }
}
```

`ManagementSource::GlobalBom` identifies the winning configured BOM.
`RootBom` identifies one attached to a root. A forced root BOM can replace
an explicit version. Otherwise the global BOMs fill missing versions first,
followed by the root BOMs. BOM coordinates describe the configured import.
A nested import may contain the original declaration.

For a child request, `Project` means the requesting project's effective
management supplied the version. `InheritedOverride` means an override
reached it along the current path. Both return `None` from `source.bom()`
because the original supplier is unknown after merging. Keep that uncertainty
when reporting a decision. An absent `edge.management` means no version
assignment by management, even if management contributed exclusions or scope.

### Capturing an explanation

Read `fetched.resolution().graph()` once per independent request and pair it
with the ordered publication outcomes in [`fetched.artifacts().records()`](publications.md).
Preserve root positions, parent and target IDs, and children in order. Assign
local IDs when saving a graph and allow multiple incoming edges and cycles.
Record the effective platform and JDK from the resolution inputs alongside
the graph. Keep caller labels, workspace edges and local outputs separately.

[Artifact replay](replay.md) alone cannot recover this evidence. A later
metadata query can explain a different graph if a POM changes. For a [portable snapshot](locked-resolution.md), use
`LockedFetch::capture(&fetched)` with the optional `lock` feature. Raw property
expressions and a complete import chain remain unavailable. Ordinary resolution and fetch require no
capture step.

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
