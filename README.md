# Rustier

Async Maven dependency resolution, artifact fetching, and Coursier `v1`-compatible disk caching in Rust, ported from [Coursier](https://github.com/coursier/coursier) (`v2.1.27`).

> **Status: Work in Progress (Library Crates Only)**
>
> Rustier is under active development (pre-`1.0`, so public APIs may still change between `0.x` releases). Today the project ships **Rust library crates only**—there is no CLI binary published yet. A stripped-down, **Coursier-compatible CLI** (`resolve`, `fetch`, and `versions` subcommands) is planned and coming next.

## Workspace Crates

| Crate | Description |
| --- | --- |
| [`rustier`](crates/rustier) | High-level async APIs (`Versions`, `Resolve`, `Fetch`, `Artifacts`), coordinate/repository parsing, mirrors, rules, and `CoursierEnv` |
| [`rustier-cache`](crates/rustier-cache) | Async Coursier `v1`-compatible disk cache, cross-process file locking, checksums, TTLs, and HTTP/`file://` transport |
| [`rustier-core`](crates/rustier-core) | Pure, sans-IO Maven dependency model, lenient POM/`maven-metadata.xml` parsers, property interpolation, and resolution engine |
| [`rustier-versions`](crates/rustier-versions) | Pure, zero-I/O version parsing, ordering, intervals, constraints, `latest.*` selectors, and reconciliation |

## Quickstart

Add `rustier` (and `tokio`) to your `Cargo.toml`:

```toml
[dependencies]
rustier = "0.2.0"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

### Resolve & Fetch Dependencies (Deterministic / Zero-Env)

Use `FileCache::with_location` together with `Resolve::with_cache` / `Fetch::with_cache` for reproducible, environment-isolated resolution against Maven Central:

```rust,no_run
use std::path::PathBuf;

use rustier::{
    DEFAULT_SCALA_VERSION, Fetch, FileCache, Resolve, parse_dependency,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dep = parse_dependency("org.typelevel::cats-core:2.12.0", DEFAULT_SCALA_VERSION)?;
    let cache = FileCache::with_location(PathBuf::from("/tmp/rustier-cache"));

    // Resolve the transitive dependency graph
    let resolution = Resolve::with_cache(cache.clone())
        .add_dependencies([dep.clone()])
        .run()
        .await?;

    for (module, version) in resolution.retained_versions() {
        println!("{module}:{version}");
    }

    // Or resolve and download artifact files in one step
    let files = Fetch::with_cache(cache)
        .add_dependencies([dep])
        .run()
        .await?;

    println!("Fetched {} files", files.len());
    Ok(())
}
```

### Using Process Environment Defaults

If you want Coursier's environment configuration (`COURSIER_CACHE`, `COURSIER_REPOSITORIES`, `COURSIER_MIRRORS`, proxy env vars, and host OS/JDK profile activation), use `from_env()` or capture an explicit [`CoursierEnv`](crates/rustier/src/env.rs) snapshot:

```rust,no_run
use rustier::{CoursierEnv, DEFAULT_SCALA_VERSION, parse_dependency};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let env = CoursierEnv::from_process();
    let dep = parse_dependency("com.google.guava:guava:33.3.1-jre", DEFAULT_SCALA_VERSION)?;

    let files = env.fetch().add_dependencies([dep]).run().await?;
    println!("Fetched {} artifacts", files.len());
    Ok(())
}
```

### List Available Versions

```rust,no_run
use rustier::{DEFAULT_SCALA_VERSION, Versions, parse_module};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module = parse_module("org.slf4j:slf4j-api", DEFAULT_SCALA_VERSION)?;
    let versions = Versions::from_env().with_module(module).versions().await?;
    println!("Latest: {}, total: {}", versions.latest, versions.available.len());
    Ok(())
}
```

## Coursier `v1` Shared Disk Cache

`rustier-cache` implements Coursier's `v1` on-disk layout (`~/Library/Caches/Coursier/v1` on macOS, `~/.cache/coursier/v1` on Linux, `%LOCALAPPDATA%/Coursier/Cache/v1` on Windows, or `COURSIER_CACHE`):

- Shared read/write compatibility with existing `cs` caches (sidecar `.checked` TTL markers, `.error` markers, `.part` downloads, and `__sha1`/`__sha256`/`__md5` checksums)
- Cross-process file locking (`fcntl` advisory locks on Unix, `File::try_lock` on Windows) plus intra-process in-flight request coalescing
- Configurable `CachePolicy`, TTLs, mirrors, credentials, HTTP/HTTPS/SOCKS proxies, and custom TLS trust roots

## Coursier Compatibility & Scope

Rustier focuses on **Maven** dependency resolution, artifact fetching, and cache compatibility rather than porting all of Coursier.

### In Scope (Available Now — Library Crates)

- **Versions (`coursier/versions` `v0.7.0` parity):** Version parsing, total ordering, semantic comparison, intervals, constraints, `latest.*` selectors, compatibility, and constraint reconciliation.
- **Maven model & metadata parsing:** Lenient XML reader, `pom.xml` parsing, parent POM inheritance, property interpolation, profile activations, `dependencyManagement` & BOM imports, relocations, `maven-metadata.xml` version/snapshot resolution, and Scala cross-version coordinates (`org::name:ver`, `org:::name:ver`).
- **Resolution engine:** Sans-IO deterministic `Resolution` / `ResolutionProcess` state machine, multi-pass resolution across repositories, mirrors, and resolution rules (`SameVersion`, `Strict`, `AlwaysFail`, `DontBumpRootDependencies`).
- **Shared Coursier `v1` cache & transport:** Read/write compatibility with `cs` caches, cross-process locking, TTLs, checksums (`SHA-1`, `MD5`, `SHA-256`), `CachePolicy`, credentials, HTTP/HTTPS/SOCKS proxies, and custom TLS trust roots.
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

Integration tests use pinned upstream Coursier metadata fixtures:

```sh
./scripts/fetch-test-fixtures.sh
mise run check
```

`mise run check` runs formatting, Clippy, rustdoc (`-D warnings`), workspace tests (`cargo nextest`), and doctests. To also verify crate packaging and publishing dry-runs:

```sh
mise run publish-dry-run
```

## License & Attribution

Licensed under the [Apache License, Version 2.0](LICENSE).

Rustier is a Rust port derived from [Coursier](https://github.com/coursier/coursier) (`v2.1.27`) and [coursier/versions](https://github.com/coursier/versions) (`v0.7.0`), both licensed under the Apache License, Version 2.0. See [NOTICE](NOTICE) for details.
