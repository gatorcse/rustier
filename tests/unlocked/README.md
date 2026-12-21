# Unlocked downstream consumer

This standalone package uses Rustier as a build tool would, with default features
off and a caller-owned current-thread Tokio runtime. Its own Cargo workspace
isolates it from Rustier's dev dependencies and `test-util` features.
`Cargo.lock` pins the Rust test harness dependencies. Default Maven resolution has
no lock, saved graph, serialization step or extra digest pass.

Run from the repository root.

```sh
cd tests/unlocked
cargo test --locked
cargo tree --locked -e features -i rustier
```

The Linux CI step runs the Rust tests without scpm, Coursier, Python or
external Maven repositories. Use `cargo test --locked --offline` once Cargo's
dependencies are cached. After changing workspace crate versions, refresh the
consumer's Cargo lock as well.

The optional `capture` test reuses this fixture to exercise the Rustier
`lock` feature with and without Serde. Run `cargo test --locked --features lock --test capture`
or `cargo test --locked --features serde --test capture`. The latter also compares
independent processes after the originating server and cache are gone.

## What the tests exercise

- [unlocked.rs](tests/unlocked.rs) resolves compile, test, plugin and boot roots
  independently. A second round issues all four requests and a dynamic range
  concurrently on one resolver. Test upgrades the shared library to 2, while
  compile keeps 1. Plugin and boot select 3 and 4 respectively.
- A listing returns 1 through 4 and takes two HTTP requests cold, zero warm.
  A snapshot advances from `1-20260101.000000-1` to `1-20260102.000000-2` in
  the same cache after a deliberate `ForceDownload`. Each fetch takes seven
  requests including one direct POM miss and three SHA-1 sidecars.
- Linux x86-64 with JDK 8 and macOS ARM64 with JDK 21 and an explicit profile
  reproduce isolated classpaths when run together. A concurrent missing root
  retains its module and HTTP 404 on repeated attempts.
- [advanced.rs](tests/advanced.rs) checks a partial version listing, shared
  host backoff after HTTP 429, source routing, explicit force provenance, rule
  warnings and a routed sibling JAR. IDE source requests distinguish success,
  HTTP 404 and HTTP 408 in one batch.

## Repeat the Coursier comparison

Install `cs` 2.1.27 and Python 3, then run these commands from this directory.
The extra test runs the Coursier client against the same [fixture](src/lib.rs).
Both clients must match the checked-in expectations. For each client and
scope the first run has an empty disk cache, and the second reuses that cache.

```sh
for run in 1 2 3; do
  cargo test --locked --offline -- --include-ignored --nocapture --test-threads=1
done
```

The tests compare ordered cache-relative paths, selected coordinates, direct
edges after reconciliation and HTTP counts. They replace only the ephemeral
port in paths, keeping Coursier's escaped authority and Maven directories.
The Python adapter reads the CLI classpath and JSON report. In the table
below `app:1` denotes the artifact at
`http/127.0.0.1%3APORT/maven/org/app/1/app-1.jar`. All listed scopes had
zero rule warnings.

| Scope | Ordered classpath | Effective edges | HTTP cold / warm, both clients | Rustier ms cold / warm | Coursier CLI ms cold / warm |
| --- | --- | --- | --- | --- | --- |
| Compile | app:1, shared:1 | app:1 → shared:1 | 8 / 0 | 59.17 / 1.86 | 116.20 / 74.16 |
| Test | app:1, test:1, shared:2 | app:1 → shared:2, test:1 → shared:2 | 12 / 0 | 85.70 / 2.48 | 119.88 / 75.35 |
| Plugin | plugin:1, shared:3 | plugin:1 → shared:3 | 8 / 0 | 51.50 / 1.86 | 117.52 / 73.28 |
| Boot | boot:1, shared:4 | boot:1 → shared:4 | 8 / 0 | 62.74 / 1.80 | 118.93 / 76.74 |
| Dynamic `[1,3)` | shared:2 | none | 6 / 0 | 45.86 / 1.26 | 116.46 / 76.35 |

These are sample medians of three serial runs on macOS ARM64, Rust 1.100.0,
using the unoptimized test profile. Rustier timing includes in-process fetch
and graph summarization. Coursier timing includes starting Python and the CLI
and reading its report. The measurements describe the test harness. They do
not establish a relative library speed or a CI performance threshold.

For application migration, see [execution results](../../docs/execution.md),
[graph queries](../../docs/graph-queries.md) and
[publication records](../../docs/publications.md).

## Measure optional capture and offline queries

The [validation report](../../docs/lock-validation.md) includes results and
instructions for checking a consumer's own fetches. For a self-contained run,
use a fresh temporary directory and run from `tests/unlocked` with Cargo's
default target directory.

```sh
out=$(mktemp -d)
cargo run --locked --release --example measure
cargo run --locked --release --features serde --example measure
cargo run --locked --release --features serde --example measure -- "$out/fetches.json"
cargo run --locked --release --features serde --example offline -- "$out/fetches.json"
```

The first two commands time the same warm fetch without saving a graph.
Passing a new output path with Serde enabled also times capture from the
completed fetch. The last command runs in a separate process after the
loopback server and temporary cache have gone away. Supply a JSON array of
`LockedFetch` values to measure a different workload. Use compact JSON for
comparable decode timings. Timings exclude file I/O and correctness checks
outside the loops. Query and diff timings include dropping each answer.

For process memory on macOS, run these after building the examples. On Linux
use `/usr/bin/time -v` and check the units.

```sh
/usr/bin/time -l target/release/examples/offline "$out/fetches.json"
/usr/bin/time -l target/release/examples/offline "$out/fetches.json" 1
/usr/bin/time -l target/release/examples/offline "$out/fetches.json" 11
```

A positive copy count switches to decoding and retaining that many independent
batches. Pick counts that fit in RAM. Small inputs can disappear into allocator
and process noise. Use the same file for each run.
