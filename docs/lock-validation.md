# Portable graph validation

Rustier [6C](https://github.com/gatorcse/rustier/pull/89) read the same graph
evidence as 6B across **300 independent contexts**. The consumer can keep its
existing encoding and adopt the new offline queries independently. Ordinary
fetches still require no lock feature, persisted graph or serialization.

## What matched

The consumer trial used an isolated checkout of scpk at `026615b` with its
Rustier dependency changed from `68bae27` to `3248b70`. The inputs were Scala 3
JVM validation subsets of Cats (`f5b36d2`), Cats Effect (`afba151`) and http4s
(`34e50a1`). Each context represents one classpath or boot closure on one of
five systems. Local build outputs stay with the consumer.

- Resolve from a populated, isolated Maven Central cache in offline mode.
  Compare the ordered external artifact keys for each system with the
  existing workspace lock. Capture the same fetch and compare its live
  requests, selections, evictions and paths with the decoded graph.
- Repeat in a new process with independent jobs submitted in reverse order.
  Preserve each request's root order. After sorting by context key and
  system, compact JSON bytes matched between runs. The decoded records also
  matched the earlier 6B samples after removing the caller's labels.
- Encode and decode through the consumer's indexed YAML representation.
  The reconstructed captures matched the originals and re-encoding produced
  the same bytes. The indexed fragments added 9,027, 13,907 and 22,169 bytes
  respectively. They share data across contexts and use the existing artifact
  table. The raw Rustier sizes below include a full record per context.
- Run focused consumer tests for migration, partial refresh, damaged graph
  handling, exclusions, evictions, managed roots and offline explanations.
  Thirteen selected tests passed. Five generated workspaces also round-tripped,
  including a 50-member BOM and platform-specific classifiers. These fixtures
  cover cases missing from the three Scala subsets.

## Measurements

One Apple silicon machine, Rust 1.100.0 release builds. These are indicative
observations. Capture times are per fetch, measured around
`LockedFetch::capture` during concurrent resolution, with two samples per
context. They include scheduling and allocator contention. The remaining
times are medians of 31 runs over the **whole batch** in a separate process.

| Subset | Contexts | Selections | Requests incl. roots | JSON bytes | Capture median / p95 (µs) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cats | 60 | 595 | 1,170 | 538,805 | 91 / 329 |
| Cats Effect | 160 | 1,700 | 3,690 | 1,580,475 | 101 / 330 |
| http4s | 80 | 2,760 | 8,220 | 2,932,288 | 552 / 1,238 |

| Subset | Encode (ms) | Decode and validate (ms) | Explain all (ms) | Unchanged diff (ms) | Peak RSS (MiB) | Est. retained (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cats | 0.43 | 1.68 | 0.98 | 0.74 | 12.3 | 1.0 |
| Cats Effect | 1.31 | 4.97 | 2.23 | 2.21 | 23.2 | 2.9 |
| http4s | 2.42 | 8.75 | 7.36 | 5.31 | 34.8 | 4.8 |

Each explanation allows 50 returned paths and 100,000 candidate edges.
No query hit the step limit. Diff compares each fetch with a separately
decoded copy. Peak RSS includes the process, input, encoded buffers, multiple
graphs and query work. The retained estimate is the difference in peak RSS
between holding 11 batches and one batch, divided by ten. Allocator behavior
and page residency affect it. It estimates the extra memory per decoded
batch, with no cross-context sharing.

On the six-publication loopback fixture, cold fetch made 24 requests and
warm fetch made zero. Across five alternating pairs of processes with 101
warm fetches each, the median of process medians was 2.06 ms with features
off and 2.04 ms with Serde compiled in and capture unused. The ranges overlap.
Explicit capture from that fetch took a median 19 µs across 101 samples.
This small fixture cannot establish a general performance bound.

## Reproduce or extend

Follow the [standalone instructions](../tests/unlocked/README.md#measure-optional-capture-and-offline-queries).
The loopback tests exercise fresh and warm caches, separate processes and
opposite request orders without needing a build tool. Adding a test root
must add that module and reconcile the shared dependency from 1 to 2.
Removing it must remove its publication. The platform test checks the
environment and native graph changes. The [upgrade test](../crates/rustier/tests/lock_tests.rs)
also replaces a transitive dependency and checks the newly unsatisfied request.

For a consumer trial, use the [comparison helper](../tests/unlocked/src/evidence.rs)
in a temporary test build with Rustier's `serde` feature and `serde_json`.
Call `check_capture(&result, &snapshot)` at the original fetch boundary,
before merging systems, with the completed `FetchResult` and its
`LockedFetch`. Time capture separately. Collect the snapshots in stable
context order and serialize the vector with `serde_json::to_vec`. Pass that
file to the offline example. Keep raw captures local. The original workspace
inputs and caches are external to this repository.

For an offline explanation, decode only the requested classpath and system
when the workspace format permits it. Use the bounded query and surface its
omitted count and step limit. Keep v1 behavior for locks without historical
evidence. Compare like contexts when refreshing a group. The consumer still
owns the mapping to workspace labels, severity, invalidation and writes.
