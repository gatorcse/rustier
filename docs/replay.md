# Replaying ordered Maven artifacts

Use `Resolver::replay` when an application already knows which external files to put
on each classpath. The application owns its lock format, input validation and
invalidation rules, local outputs and persistence. Ordinary resolves, fetches and
version queries need no replay inputs.

## Project the lists

Pass one list of `ReplayItem`s per classpath. Each occurrence needs a Maven module,
exact version, extension, optional classifier, expected byte length and SHA-256.
The optional hint identifies a *logical* source from the resolver's catalog.
Supply the trusted expected digest from the caller. A POM-only resolution does
not establish a JAR's contents.

```rust
use rustier::{Extension, Resolver, Version};
use rustier::cache::ExpectedArtifact;
use rustier::replay::{MavenKey, ReplayItem, Trust};

async fn restore(resolver: &Resolver, expected: ExpectedArtifact)
    -> Result<(), Box<dyn std::error::Error>>
{
    let key = MavenKey::new("org.example:lib".parse()?, Version::new("1"), Extension::jar());
    let jar = ReplayItem::new(key.clone(), expected);
    let compile = vec![jar.clone()];
    let test = vec![jar.clone(), jar];

    let request = resolver.replay([compile, test]).with_trust(Trust::Strict);
    let report = request.run().await?;
    assert_eq!(report.records().len(), 1);
    assert_eq!(report.list(1).unwrap().len(), 2);
    let file = report.record(&key).unwrap().path().unwrap();
    assert!(file.is_file());
    Ok(())
}
```

Replay validates all lists before any cache or transfer work. The same key
must have identical size and digest everywhere. Compatible occurrences share
a transfer. Different explicit hints for a shared key cancel one another and produce
a warning. A hint on only some occurrences sets the source order but still
requires verification. Distinct keys that encode the same Maven file are rejected. Use
`report.list(i)` to get each original position back, including duplicates,
and insert local outputs at the positions chosen by the application.

Replay targets the plain Maven layout on HTTP(S) or local `file:///` repositories.
Use literal, unescaped components made from ASCII letters, digits, `_`, `-`,
`+` and internal dots. Encoded paths, URL credentials, query strings, module
attributes, version ranges and dynamic selectors are unsupported. An unsupported
eligible source fails the entire batch before cache probes or downloads, even if
another source already holds the file. In a mixed catalog use the publication
selector to exclude unsupported sources from replay.

Provide a timestamped snapshot version directly or use
`key.with_snapshot(Version::new("2-20261201.010203-4"))` on a `2-SNAPSHOT`
coordinate. A bare snapshot lacks the concrete filename. Neither the original
packaging type nor a historical dependency graph is required. Publication
routing receives the directory version and a publication with an empty type.

## Select sources and trust

Each distinct key runs the resolver's publication selector. Only eligible
sources participate. An eligible hint goes first, including when a mirror
combines several logical sources into one. Remaining sources retain their
relative order. Replay probes eligible cache paths before starting downloads,
so a new process can find an existing fallback without contacting the primary.

- `run().await` can download a missing or corrupt file. It requests only the
  listed files, with no metadata, version listing or checksum requests.
- `offline().run().await` requires every file to be available locally. A
  local-only `FileCache` policy also prevents downloads.
- `lookup().await` makes the same local checks and returns misses and integrity
  failures in the records. It never runs the download configuration hook.
  With the default `blocking` feature, `run_blocking()` and `lookup_blocking()`
  provide synchronous equivalents.
- `Trust::Strict` is the default and rehashes every hit. `Trust::Fast` checks
  only size for the explicitly hinted HTTP(S) primary. This can miss same-size
  corruption. Other hits require a matching cached digest verdict or a new
  hash. Verdict reuse requires Unix file metadata. Other platforms rehash
  fallbacks. Direct local files are checked in place by default and never repaired.
  Every new download requires the expected size and SHA-256 before publication.

The default `Fallback::Missing` continues after HTTP 404, 410 or a missing local
Maven file. Choose
`Fallback::Never` to restrict even local probes to the first eligible source.
`Fallback::MissingOrUnavailable` additionally lets a `with_download_cache` hook
skip a source by returning `Unavailable::Credentials`, `Unavailable::Proxy`
or `Unavailable::Configuration`. Keep the same cache root when configuring
the download. An HTTP denial, exhausted transport retries or a fresh integrity
mismatch stops that key. Other keys still complete.

Cache paths can include a username. Explicit repository authentication and
automatically matched direct credentials provide the username during probes.
For credential files or a hook that supplies the username at download time,
give a later cache-only consumer the same username on its repository, e.g.
`repo.with_authentication(Some(rustier::core::Authentication::from_user("alice")))`.
The probe needs no password, proxy setup or credential file access.

## Inspect the outcome

`run` fails the batch if any key fails. Use `ReplayError::partial()` to inspect
the complete report in that case. Records stay in first occurrence order
and contain the winning source and path or a typed failure, with cache probes,
download attempts and related warnings. A source attempt includes its local
configuration and internal HTTP retries. Attempt counts therefore differ from
HTTP request counts. Use `ReplayRecord::attempts` for replay diagnostics.

Statistics count distinct keys. Downloads include repairs. Verified counts
fresh successful hashes, including downloads. Reused verdicts and size-only
hits are reported separately on each file. Byte totals include accepted
artifact bodies once. The default concurrency bound is eight keys per request.
`with_parallelism` changes it independently of cache transfer limits.
