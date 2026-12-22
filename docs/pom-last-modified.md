# Maven POM timestamps

An HTTP `Last-Modified` value describes the repository's copy of a POM.
A mirror can preserve an upstream date, replace it with the time of a sync,
or omit it. Use it as approximate evidence for release-age decisions.
It cannot prove when a version was published.

## Check a candidate

Use the resolver that supplied the version listing. Keep the logical source
ID alongside each candidate when merging listings. Probe only candidates
that need a decision.

```rust
use rustier::{Module, Resolver, Version};

async fn candidate(resolver: &Resolver, module: Module, version: Version)
    -> Result<Option<std::time::SystemTime>, Box<dyn std::error::Error>>
{
    let listing = resolver.versions(module.clone()).run().await?;
    for lookup in listing.results() {
        let versions = lookup.result.as_ref().map_err(Clone::clone)?;
        if versions.available.iter().any(|v| v.as_str() == version.as_str()) {
            return Ok(resolver.pom_last_modified(module, version)
                .with_source(lookup.source.id.clone()).run().await?);
        }
    }
    Ok(None)
}
```

This example propagates listing errors. Callers can inspect partial results
and apply their own policy. Pass an exact version, preserving its spelling
(`1` and `1.0` address different files). A literal `-SNAPSHOT` targets the
literal POM. Use the selected lookup below for timestamped snapshots.

The builder applies project routing and mirrors. `with_source` requires that
logical ID to be eligible for the project, including when several IDs share
a mirror. Without a source, repositories are tried in project order. Only
HTTP 404 or 410 permits trying the next repository. A successful response
with no usable header ends the search.

## Check a resolved component

```rust
let result = resolver.fetch(roots).run().await?;
let resolution = result.resolution();
let modified = resolver.selected_pom_last_modified(resolution, &module).await?;
```

Use the same resolver and a module from the completed resolution. This also
works with a metadata-only solve and POM-only roots. The query uses the
selected project's actual version, snapshot filename and winning repository,
even if the JAR came from somewhere else. A changed mirror or an ineligible
winner causes an error. For an imported BOM outside the selected graph, use
the exact query with its known source.

Both operations use the resolver's `FileCache` metadata provider. Neither
requires lock support. The caller decides thresholds, exclusions, what to do
with missing evidence and how to combine results across builds.

## Outcomes and cache behavior

- `Ok(Some(time))` carries a `SystemTime` parsed from an HTTP response.
- `Ok(None)` covers missing or malformed dates, an absent POM, unsupported
  HEAD (405 or 501), local files, providers without a Maven layout and
  offline cache misses. Rustier never substitutes local file times.
- `PomLastModifiedError::Transfer` retains the repository ID and typed
  transfer error, including `source.http_status()` when available. Denials,
  transport failures and exhausted retries stop the lookup. Other variants
  cover invalid input, source selection and mirror configuration.

Ordinary listings, resolutions and downloads make no extra network requests.
The cache saves valid dates from successful HTTP POM downloads in a
best-effort `.<filename>__rustier.lastmodified` auxiliary file alongside the
normal cache path. It holds observation time and server time in epoch
milliseconds. A POM replacement clears the prior marker. Old cache entries
without a marker can acquire one on the next explicit query.

Online probes reuse positive evidence for the configured TTL. A missing TTL,
zero TTL or forced download policy requests fresh evidence. Concurrent
identical probes in one process share a HEAD across caches using the same
directory and request settings. A HEAD follows the normal HTTP authentication,
proxy, TLS, redirect, retry and host backoff rules. It neither downloads a
body nor marks the POM fresh. Offline probes can read prior evidence regardless
of age and never contact the repository. An unsupported HEAD leaves earlier
evidence available offline. Confirmed absence or a successful response with
no valid date clears the old value.
