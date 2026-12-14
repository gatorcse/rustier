# Diagnosing a resolution or version query

A project request is keyed by its module and exact requested constraint. A
versions query is keyed by its module. These keys are local to one execution.
If you run independent classpaths concurrently, keep a request label with each
future. Use `RepositoryRouting` to give sources stable, distinct IDs when URLs,
access contexts or mirror settings can change.

## Matching failures

`ResolutionError::CantDownloadModule::per_repository_errors`,
`Error::VersionsLookup::per_repository_errors`, `Resolution::errors()` and
`Resolution::error_cache()` now contain `RepositoryFailure` values in place of
strings. Each carries a typed `error`, `operation`, optional zero-based cache
`pass` and optional `source`. The source includes the winning logical ID and
all eligible aliases. Without routing, Maven uses the sanitized repository
root as a diagnostic label. Two configurations can have the same label.

- Match `RepositoryError::Parse { source, location }` for a malformed Maven
  document. `source` is a `rustier::core::PomError`. Custom providers can
  still return `RepositoryError::Pom`, `NotFound` or `Transport`.
- `RepositoryError::Transfer` retains the original `rustier::cache::ArtifactError`.
  Use `error.transfer()` to borrow it. `is_offline_miss()` means local data
  was missing or stale. Only a source reporting absence can justify remembering
  an artifact as missing. `http_status()` returns the status when known.
  Use `error.diagnostic()` to include the cause in one message, or traverse
  the standard error chain to report each layer separately.
  An optional publication missing from the local cache is
  `FileOutcome::Omitted(Omission::OfflineMiss(_))`. A required local miss
  fails the fetch. A stale copy under `LocalOnlyIfValid` still fails with
  `FileTooOldOrNotFound`, even when optional. Neither missing nor stale local
  data provides evidence of remote absence.
- `WrongChecksum` and `UnexpectedChecksum` retain the algorithm, expected
  digest and observed `got` value. `ChecksumErrors` keeps a typed error for
  each checksum algorithm. Constructing `ArtifactError::NotFound` now requires
  `http_status`. Use `None` for a local file or a cached negative without a
  recorded status.
- `RepositoryError::NoEligibleSource` means routing selected no source.
  `RepositoryError::Graph` retains a `DependencyError` such as a parent cycle.
  Graph failures have no repository or policy pass. Multiple failed candidates
  of an interval retain the attempted versions and causes in `Candidates`.
- `ResolutionError` and `UnsatisfiableRule` now hold `Arc<Resolution>`.
  `resolution()` still borrows the graph. Related validation errors share
  the same graph even after `flatten()`.

A project lookup covers nested metadata, including snapshot discovery. The
resolver still tries every eligible repository in one pass before continuing
to the next. Final diagnostics retain the last pass in repository order.
For `latest.integration`, discovery errors precede the selected repository's
POM failure. Successful listings have no placeholder errors. Use
`RepositoryRouting::with_observer` for attempted sources before a success.
A provider can manage its own policies. In that case `pass` may be `None`.

Low-level drivers supplying `rustier::core::FetchResult` now return
`Vec<RepositoryFailure>` on failure. Use `RepositoryFailure::from(error)`
for project failures and `.at(source, Some(pass))` when known.

## Partial version listings

`VersionsResult::results()` returns ordered `VersionLookup` records. Replace
tuple access with `lookup.repository` and `lookup.result`. Each record also
includes the requested `module`, logical `source` and `pass`. The merged
`versions()` view keeps exact spelling, so `1` and `1.0` can coexist.
A failed source remains visible even when the merged view is available.
If every lookup fails, `all_failed()` is true and `versions()` returns `None`.
With zero repositories or a successful empty listing the merged view is
`Some` with no versions. A routing denial before execution returns
`Error::VersionsLookup`.

This example implements one caller's retry policy. The caller separately
decides how to report denials, integrity failures and invalid metadata.

```rust
use rustier::{RepositoryError, VersionsResult};
use rustier::cache::ArtifactError;
use rustier::routing::SourceId;

fn retry_sources(result: &VersionsResult) -> Vec<SourceId> {
    result.results().iter().filter_map(|lookup| {
        let cause = lookup.result.as_ref().err()?;
        let retry = match cause {
            RepositoryError::Transport(_) => true,
            _ => matches!(cause.transfer(),
                Some(ArtifactError::RequestTimeout { .. }
                    | ArtifactError::RetryableHttpError { .. }
                    | ArtifactError::DownloadError { retryable: true, .. }
                    | ArtifactError::Io { retryable: true, .. })),
        };
        retry.then(|| lookup.source.id.clone())
    }).collect()
}
```

Built-in diagnostic URLs omit userinfo, query and fragment. Use the logical
ID in user-facing reports. Raw artifacts, cache paths, custom source labels
and messages supplied by external providers may still contain private data.
