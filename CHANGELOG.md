# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed (Breaking)
- **Publication and error records** — Use `ArtifactsResult::records()` and `VersionsResult::results()` to inspect individual outcomes. Artifact callbacks now use named publication types. See [selecting publications](docs/publications.md) and [matching lookup errors](docs/errors.md) for migration examples.
- **Builder results (#32)** — Use `run()` or `run_blocking()` for a detailed result from each operation. Fetch keeps rule warnings. Version queries require a module and retain per-source failures even when every lookup fails. See the [migration table](docs/execution.md).
- **Repository inputs** — `Resolve`, `Versions` and `Fetch` accept Maven repositories or shared handles in `with_repositories` and `add_repositories`. Replace `.with_repositories(Vec::new())` with `.no_repositories()`. Omit explicit method type arguments and use `Vec<Arc<dyn Repository>>` for mixed implementations or an empty iterator with a known item type.
- **crate roots & visibility**: Made internal implementation submodules private across `rustier-versions`, `rustier-cache`, `rustier-core` (keeping curated `maven` and `parse` modules public), and `rustier` (keeping curated `error`, `mirror`, `parse`, `print`, `repositories`, and `rule` modules public). Gated test utilities (`TestRepository`, `FixedClock`, `HostThrottle::with_defaults`/`nop`, `rustier_cache::test_util`) behind `feature = "test-util"`. Encapsulated `Resolution` internal caches and `Tree` fields behind getters.
- **Deterministic constructors**: `FileCache::new()`, `Resolve::new()`, `Fetch::new()`, `Versions::new()`, `Artifacts::new()`, and their `Default` implementations are now deterministic and ignore ambient `COURSIER_*`/proxy env vars; use `::from_env()` for environment-initialized defaults.
- **Repository identity (#29)** — Mirror deduplication and `ArtifactSourceRef` equality now compare Maven configuration, including authentication and changing policy. Custom sources use shared `Arc` identity by default. If `find` creates a new handle from a clone, identical resolutions may compare unequal. For interchangeable sources implementing `Eq + Hash`, return `Some(ArtifactSourceKey::new(self))` from `ArtifactSource::source_key` to preserve value equality. Keep `repr()` for diagnostics only.
- **Typed errors & `Error::source()` chains**: Renamed `CoursierError` to `rustier::Error`; added `RepositoryError` (used by `Repository`, `ArtifactFetch`, `FetchResult`, and `VersionsResult`) and `FetchedVersions`; added `ChecksumAlgorithm`; added `#[source]` / `Error::source()` chains on `ArtifactError::Io(Arc<io::Error>)`, `MirrorError::Io(Arc<io::Error>)`, `ResolutionError::UnsatisfiedRule`, and `UnsatisfiableRule`; redacted secrets in `fmt::Debug` for `Authentication`, `DirectCredentials`, and `MavenSettingsServer`.
- **Version collection keys** — `Version` and `BigUint` no longer implement `Borrow<str>` because string ordering can miss stored keys. Replace `set.contains("10")` with `set.contains(&Version::new("10"))` or `set.contains(&BigUint::from(10u32))`. Both types retain `as_str()` and `AsRef<str>`. Ordered collections now distinguish structurally distinct `Tag` and `Item` values while version comparison preserves Coursier semantics.
- **Idiomatic naming, traits & builders**: Removed unit-struct namespaces `VersionParse`, `Tokenizer`, `Repositories`, `LocalRepositories`, and `Print` in favor of `Version::parse`/`tokenize`, `VersionInterval::parse`, `VersionConstraint::parse`, `rustier::repositories::*`, and `rustier::print::*`; replaced `with_version_constraint_conserve` -> `with_version_constraint(mut self, vc)`, `with_default_scope` -> `with_default_configuration`, `as_extension`/`as_type`/`as_bom_dependency` -> `to_*` + `From`, `with_root_certificates_*` -> `add_root_certificates_*`, moved `with_no_proxy` to `ProxyConfig`; added `#[non_exhaustive]` on extensible public enums and standard traits (`FromStr`, `Display`, `Default`, `AsRef<str>`, `Borrow<str>`, `Copy`/`Hash`, `Debug`); accepted `IntoIterator`, `AsRef<Path>`, and closures directly in builders.
- **Resolution reuse** — `Resolve::with_initial_resolution` and `Resolve::build_initial_resolution` are deprecated. They now ignore earlier results to prevent stale dependencies and errors. Reuse the configured `Cache` for metadata I/O and use `Resolve::inputs()` to inspect the starting configuration. Cloned resolutions have independent dependency memo tables.
- **Isolated resolution attempts (#38)** — Move `Resolution::new().with_*` calls to `ResolutionInputs` and use getters on the read-only `Resolution`. Pass inputs to `ResolutionProcess::new` and drive the opaque process through methods. Direct cache mutation and internal transitions are no longer public solver APIs. `Rule::try_resolve` and `RuleOutcome::Retry` provide fresh processes that may request metadata again. See the [migration guide](docs/resolution-inputs.md).
- **Leaner async/blocking features**: Narrowed `rustier-cache` `tokio` features and moved synchronous `*_blocking` wrappers in `rustier` behind a default-enabled `blocking` feature.

### Added
- **Public integration types** — Import `TreeChildrenFn`, `ExtraArtifactsFn` and `TransformArtifactsFn` from `rustier` and `PartitionedExclusions` from `rustier::core`.
- **Logical repository routing** — Configure optional per-request routing on `Resolver`, `Resolve`, `Fetch` or `Versions` with `with_routing`. Use `rustier::routing` for source IDs, mirror aliases, origin queries and typed lookup outcomes.
- **Reusable resolver** — `rustier::Resolver` starts independent resolve, fetch, versions and artifact requests using shared providers. Use `Resolver::with_caches` for separate metadata and binary providers, and `Fetch::map_resolve` or `Fetch::map_artifacts` to customize an individual step.
- **Shared host backoff** — `rustier_cache::HostThrottle` and `FileCache::with_host_throttle` are available without `test-util`. Share an `Arc<HostThrottle>` across independently configured caches using `HostThrottle::default()` or an explicit policy via `HostThrottle::new(...)`.

## [0.2.0] - 2026-12-11

Initial public release of the `rustier` workspace (`rustier-versions`, `rustier-core`, `rustier-cache`, and `rustier`), ported from Coursier `v2.1.27` and `coursier/versions` `v0.7.0`.

### Added
- **`rustier-versions`**: Pure, zero-I/O version parsing, ordering, intervals, constraints, `latest.*` selectors, compatibility/reconciliation strategies, and module matchers.
- **`rustier-core`**: Sans-IO Maven dependency model, lenient XML / `pom.xml` / `maven-metadata.xml` parsers, property interpolation, profile activations, BOM/dependencyManagement, relocations, and deterministic `ResolutionProcess` state machine.
- **`rustier-cache`**: Async Coursier `v1`-compatible disk cache, cross-process file locking, checksum verification (`SHA-1`, `MD5`, `SHA-256`), TTLs, `CachePolicy`, credentials, HTTP/HTTPS proxy configuration, and custom TLS trust roots.
- **`rustier`**: High-level async & blocking `Versions`, `Resolve`, `Fetch`, and `Artifacts` builders, Maven/Coursier mirror parsing, resolution rules (`SameVersion`, `Strict`, `AlwaysFail`, `DontBumpRootDependencies`), deterministic `with_cache` constructors alongside `from_env()` / `CoursierEnv`, and structured `thiserror` error types.
