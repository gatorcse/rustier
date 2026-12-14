# Selecting and inspecting publications

`Fetch::run` resolves once, then downloads publications. Use
`Resolver::artifacts(graph)` to download from a completed resolution. Both
paths expose an `ArtifactsResult`. No lockfile or extra digest pass is required.

## A sibling of one selected JAR

The selector runs for each eligible publication after transforms and before
transfers. Return an empty vector to leave that publication alone. A sibling
uses the selected project, including its snapshot versioning, with its own
classifier, type, extension and routing lookup. Explicit siblings bypass the
automatic classifier type filter. They immediately follow their parent in
request order and do not trigger recursive callbacks.

```rust
use rustier::{Classifier, Extension, Resolver, Sibling, Type};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let result = Resolver::new()
    .fetch(["com.example:engine:1.0".parse()?])
    .add_siblings(|item| {
        let info = &item.info;
        if info.dependency.module.name.as_str() == "engine"
            && info.publication.classifier.is_empty()
            && info.publication.ext == Extension::jar()
        {
            vec![Sibling::new(Classifier::new("linux-x86_64"),
                              Type::jar(), Extension::jar()).optional()]
        } else {
            Vec::new()
        }
    })
    .run().await?;
let downloads = result.artifacts();
for record in downloads.records() {
    if let Some(parent) = record.parent.and_then(|id| downloads.record(id)) {
        assert_ne!(record.request, parent.request);
    }
}
let classpath = result.into_files();
# Ok(())
# }
```

`PublicationInfo::version` is the resolved coordinate. `file_version` is
the concrete version selected for that classifier and extension. A configured
routing catalog supplies `source`, including eligible aliases. Siblings follow
the same publication policy as automatic artifacts.

## Inspecting partial results

A required miss, failed authentication, or transport error fails `run`.
Successful requests remain available on the error. A provider that cannot
derive a sibling yields `Omission::UnsupportedPublication` with no artifact.
An optional request accepts that omission, while a required one fails.

```rust
use rustier::{FetchError, FileOutcome, Omission};
use rustier::cache::ArtifactError;

fn inspect(error: &FetchError) {
    let batch = error.partial();
    for record in batch.records() {
        match &record.outcome {
            FileOutcome::Found(path) => { /* use this file */ }
            FileOutcome::Absent(_) => { /* remember only this missing file */ }
            FileOutcome::Omitted(Omission::Forbidden(_)) => { /* optional 403 */ }
            FileOutcome::Failed(ArtifactError::Unauthorized { .. }) => { /* 401 */ }
            FileOutcome::Failed(_) => { /* inspect record.attempts for retries */ }
            _ => {}
        }
    }
}
```

For `Fetch`, match `rustier::Error::Fetch(error)` first. Optional absence
and forbidden access can also occur in a successful batch. Consumers decide
whether a missing native mapping warrants a warning or a build failure.
`ArtifactRecord::is_failure()` reports Rustier's default decision.

## Migrating callbacks and result access

- Replace artifact tuple destructuring with `SelectedPublication::info` and
  `artifact`. Use `item.extra(artifact)` to associate an extra with its
  parent, or `ExtraArtifact::new(artifact)` for an independent transfer.
- Use `records()` for every association in order, `downloaded()` for each
  distinct successful artifact, `file_paths()` to borrow classpath paths and
  `into_files()` to consume them. Extras follow the selected publications.
- `RequestId` identifies one occurrence in a batch. Use `record(id)` for
  lookup. Multiple occurrences may share the same artifact, path and
  cache attempts. IDs are local to the execution.
- Direct `fetch_artifacts` still invokes the cache once per input occurrence
  before fallback. Each input has its own record and ordered attempts.
