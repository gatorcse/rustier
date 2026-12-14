# Migrating to detailed execution results

Every operation has one async entry point, `.run().await`. With the default
`blocking` feature, `.run_blocking()` returns the same result and runs the
same validation. Use the async entry point inside a Tokio runtime.

| Previous call | Replacement |
| --- | --- |
| `resolve.run().await?` for a graph | `resolve.run().await?.into_resolution()` |
| `resolve.run_with_conflicts().await?` | Inspect `resolution()` and `warnings()` on the result of `run()`, or use `into_parts()` for ownership |
| `fetch.run().await?` for a classpath | `fetch.run().await?.into_files()` |
| `fetch.run_result().await?` | `fetch.run().await?` exposes `resolution()`, `warnings()`, `artifacts()` and `file_paths()` |
| `artifacts.run_result().await?` | `artifacts.run().await?` |
| `full_detailed_artifacts()`, `full_extra_artifacts()` and tuple accessors | Inspect `records()` on the artifact result or filter successful transfers with `downloaded()` |
| `FetchError::DownloadingArtifacts { errors }` | Use `error.partial()` and inspect each record's typed outcome and attempts |
| `artifacts.run_result_for(&graphs).await?` | `artifacts.with_resolutions(graphs).run().await?` with an owned vector |
| `versions.run_result().await?` or `versions.result().await?` | `versions.run().await?` followed by `results()` for individual outcomes |
| `versions.run().await?` or `versions.versions().await?` for a merged listing | Use `versions.run().await?.versions()` and handle `None` if every lookup failed |

Fetch resolves once. Check `warnings()` before consuming the result if a rule
violation matters to your build. A failing rule still stops the request before
artifact downloads. Use `file_paths()` to borrow paths and `into_files()` to
take them. Both preserve the first occurrence of each path in classpath order.
Use `into_parts()` to keep the resolution result and the downloads together.
See [selecting and inspecting publications](publications.md) for named callbacks,
parent associations, sibling selection and partial transfer outcomes.

A missing module returns `Error::MissingModule` before mirror configuration
or I/O. After valid queries start, failed lookups are data, including when
every lookup fails. `results()` retains the individual outcomes in request
order. `versions()` merges only successes and returns `None` if all lookups failed. An empty successful listing or
zero configured repositories both yield an empty merged view with
`all_failed() == false`. Inspect `results().is_empty()` to distinguish them.
