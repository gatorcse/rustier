# Rustier

[![Crates.io](https://img.shields.io/crates/v/rustier.svg)](https://crates.io/crates/rustier)
[![Docs.rs](https://docs.rs/rustier/badge.svg)](https://docs.rs/rustier)
[![CI](https://github.com/gatorcse/rustier/actions/workflows/ci.yml/badge.svg)](https://github.com/gatorcse/rustier/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/gatorcse/rustier/blob/main/LICENSE)

Async Maven dependency resolution, artifact fetching, and Coursier `v1`-compatible disk caching in Rust, ported from [Coursier](https://github.com/coursier/coursier) (`v2.1.27`).

> **Status: Work in Progress (Library Crates Only)**
>
> Rustier is under active development (pre-`1.0`, so public APIs may still change between `0.x` releases). Today the project ships **Rust library crates only**—there is no CLI binary published yet. A stripped-down, **Coursier-compatible CLI** (`resolve`, `fetch`, and `versions` subcommands) is planned and coming next.

## Workspace Crates

| Crate | Docs | Description |
| --- | --- | --- |
| [`rustier`](https://crates.io/crates/rustier) | [docs.rs](https://docs.rs/rustier) | High-level async & blocking APIs (`Versions`, `Resolve`, `Fetch`, `Artifacts`), coordinate/repository parsing, mirrors, rules, and `CoursierEnv` |
| [`rustier-cache`](https://crates.io/crates/rustier-cache) | [docs.rs](https://docs.rs/rustier-cache) | Async Coursier `v1`-compatible disk cache, cross-process file locking, checksums, TTLs, and HTTP/`file://` transport |
| [`rustier-core`](https://crates.io/crates/rustier-core) | [docs.rs](https://docs.rs/rustier-core) | Pure, sans-IO Maven dependency model, lenient POM/`maven-metadata.xml` parsers, property interpolation, and resolution engine |
| [`rustier-versions`](https://crates.io/crates/rustier-versions) | [docs.rs](https://docs.rs/rustier-versions) | Pure, zero-I/O version parsing, ordering, intervals, constraints, `latest.*` selectors, and reconciliation |

## Quickstart

Add `rustier` (and `tokio` for async usage):

```sh
cargo add rustier tokio --features tokio/rt-multi-thread,tokio/macros
```

Or in `Cargo.toml`:

```toml
[dependencies]
rustier = "0.2"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

HTTP transport uses `rustls` with platform root verification (no OpenSSL system dependency required).

### Resolve & Fetch Dependencies (Deterministic / Zero-Env)

Use `FileCache::with_location` together with `Fetch::with_cache` (or `Resolve::with_cache`) for reproducible, environment-isolated resolution against Maven Central. Java coordinates implement `FromStr` (`"org:name:version".parse()?`), while Scala cross-version coordinates (`::` / `:::`) use `parse_dependency`. Calling `run()` resolves the dependency graph and downloads artifacts in a single pass:

```rust no_run
use rustier::{DEFAULT_SCALA_VERSION, Fetch, FileCache, parse_dependency};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dep = parse_dependency("org.typelevel::cats-core:2.12.0", DEFAULT_SCALA_VERSION)?;
    let cache = FileCache::with_location("/tmp/rustier-cache");

    let result = Fetch::with_cache(cache)
        .add_dependency(dep)
        .run()
        .await?;

    for (module, version) in result.resolution().retained_versions() {
        println!("{module}:{version}");
    }
    println!("Fetched {} files", result.file_paths().count());
    Ok(())
}
```

### Restore an existing classpath

If your application already records exact Maven artifacts, sizes and SHA-256 digests, [ordered replay](docs/replay.md) can fetch just those files or look them up offline. Ordinary resolution and fetching remain independent of lockfiles.

For historical explanations, enable the optional `lock` feature to [capture the completed graph and publication outcomes](docs/locked-resolution.md). Enable `serde` to serialize and validate saved records.

### Custom Repositories

Use `add_repository` with `parse_repository(...)` to query additional Maven repositories or shorthands (`"google"`, `"jitpack"`, `file:///...`, or an HTTPS URL):

```rust no_run
use rustier::{Dependency, Fetch, FileCache, parse_repository};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dep: Dependency = "com.google.guava:guava:33.3.1-jre".parse()?;
    let files = Fetch::with_cache(FileCache::with_location("/tmp/rustier-cache"))
        .add_repository(parse_repository("google")?)
        .add_dependency(dep)
        .run()
        .await?.into_files();

    println!("Fetched {} files", files.len());
    Ok(())
}
```

### Synchronous / Blocking Usage

The default `blocking` feature provides synchronous wrappers without requiring a direct Tokio dependency. For example, call `let files = fetch.run_blocking()?.into_files();` to fetch artifacts. See [`Fetch::run_blocking`](https://docs.rs/rustier/latest/rustier/struct.Fetch.html#method.run_blocking) for a complete example.

For async-only applications, use `rustier = { version = "0.2", default-features = false }` to disable these wrappers.

### Using Process Environment Defaults

To load Coursier's environment configuration (`COURSIER_CACHE`, `COURSIER_REPOSITORIES`, `COURSIER_MIRRORS`, proxy env vars, and host OS/JDK profile activation), use `from_env()` on `Resolve`, `Fetch`, `Versions`, `Artifacts`, or `FileCache`, or capture an explicit [`CoursierEnv`](https://docs.rs/rustier/latest/rustier/struct.CoursierEnv.html) snapshot:

```rust no_run
use rustier::{CoursierEnv, Dependency};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let env = CoursierEnv::from_env();
    let dep: Dependency = "com.google.guava:guava:33.3.1-jre".parse()?;

    let files = env.fetch().add_dependency(dep).run().await?.into_files();
    println!("Fetched {} artifacts", files.len());
    Ok(())
}
```

### List Available Versions

```rust no_run
use rustier::{Module, Versions};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module: Module = "org.slf4j:slf4j-api".parse()?;
    let result = Versions::from_env().with_module(module).run().await?;
    let versions = result.versions().ok_or("every version lookup failed")?;
    println!("Latest: {}, total: {}", versions.latest, versions.available.len());
    Ok(())
}
```

## Coursier `v1` Shared Disk Cache

`rustier-cache` implements Coursier's `v1` on-disk layout (`~/Library/Caches/Coursier/v1` on macOS, `~/.cache/coursier/v1` on Linux, `%LOCALAPPDATA%/Coursier/cache/v1` on Windows, or `COURSIER_CACHE`):

- Shared read/write compatibility with existing `cs` caches (sidecar `.checked` TTL markers, `.error` markers, `.part` downloads, and `__sha1`/`__sha256`/`__md5` checksums)
- Cross-process file locking (`fcntl` advisory locks on Unix, `File::try_lock` on Windows) plus intra-process in-flight request coalescing
- Configurable `CachePolicy`, TTLs, mirrors, credentials, HTTP/HTTPS proxies, and custom TLS trust roots

## Coursier Compatibility & Scope

Rustier focuses on **Maven** dependency resolution, artifact fetching, and cache compatibility rather than porting all of Coursier.

### In Scope (Available Now — Library Crates)

- **Versions (`coursier/versions` `v0.7.0` parity):** Version parsing, total ordering, semantic comparison, intervals, constraints, `latest.*` selectors, compatibility, and constraint reconciliation.
- **Maven model & metadata parsing:** Lenient XML reader, `pom.xml` parsing, parent POM inheritance, property interpolation, profile activations, `dependencyManagement` & BOM imports, relocations, `maven-metadata.xml` version/snapshot resolution, and Scala cross-version coordinates (`org::name:ver`, `org:::name:ver`).
- **Resolution engine:** Sans-IO deterministic `Resolution` / `ResolutionProcess` state machine, multi-pass resolution across repositories, mirrors, and resolution rules (`SameVersion`, `Strict`, `AlwaysFail`, `DontBumpRootDependencies`).
- **Shared Coursier `v1` cache & transport:** Read/write compatibility with `cs` caches, cross-process locking, TTLs, checksums (`SHA-1`, `MD5`, `SHA-256`), `CachePolicy`, credentials, HTTP/HTTPS proxies, and custom TLS trust roots.
- **High-level library APIs:** Async (and blocking) `Versions`, `Resolve`, `Fetch`, and `Artifacts` builders, plus `CoursierEnv`.

### In Scope (Coming Soon)

- **Coursier-compatible CLI:** A stripped-down CLI binary covering `resolve`, `fetch`, and `versions` subcommands.

### Out of Scope (Non-Goals)

- **Ivy support:** No `ivy.xml`, `IvyRepository`, Ivy pattern layouts, or `ivy2local`.
- **App installation & launchers:** No `cs install`, `cs launch`, `cs bootstrap`, `cs setup`, or channel descriptors.
- **JVM / Java management:** No `cs java`, `cs java-home`, or JDK archive extraction (`ArchiveCache`).
- **Build-tool plugins & JS/Native targets:** No sbt/Mill plugins or Scala.js / Scala Native build targets.

## Minimum Supported Rust Version (MSRV)

`rustier` requires **Rust 1.89** or newer (Rust 2024 edition).

## Development & Testing

Run `cargo test --locked --manifest-path tests/unlocked/Cargo.toml` for the
[standalone async consumer](tests/unlocked/README.md). It uses local Maven
fixtures and needs neither a JVM nor access to another build tool.

From a git checkout of this repository (requires [`mise`](https://mise.jdx.dev)):

```sh
./scripts/fetch-test-fixtures.sh
mise run check
```

`mise run check` runs formatting, Clippy, rustdoc (`-D warnings`), workspace tests (`cargo nextest`), and doctests. To also verify crate packaging and publishing dry-runs:

```sh
mise run publish-dry-run
```

## License & Attribution

Licensed under the [Apache License, Version 2.0](https://github.com/gatorcse/rustier/blob/main/LICENSE).

Rustier is a Rust port derived from [Coursier](https://github.com/coursier/coursier) (`v2.1.27`) and [coursier/versions](https://github.com/coursier/versions) (`v0.7.0`), both licensed under the Apache License, Version 2.0. See [NOTICE](https://github.com/gatorcse/rustier/blob/main/NOTICE) for details.
