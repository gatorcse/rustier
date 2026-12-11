# Rustier

Async Maven dependency resolution, artifact fetching, and Coursier `v1`-compatible disk caching in Rust, ported from [Coursier](https://github.com/coursier/coursier) (`v2.1.27`).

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

## Scope & Non-Goals

Rustier targets **Maven** dependency resolution and artifact fetching:

- **Included:** Maven POMs, parent POM inheritance, `dependencyManagement` / BOM imports, relocations, profile activations, Scala cross-version coordinates (`::` / `:::`), `maven-metadata.xml` version & snapshot resolution, mirrors, and resolution rules (`SameVersion`, `Strict`, `AlwaysFail`, `DontBumpRootDependencies`).
- **Out of scope:** Ivy repositories (`ivy.xml` / `ivy2local`), JVM/JDK management (`cs java`), and application installers/launchers (`cs install` / `cs bootstrap`).

## Minimum Supported Rust Version (MSRV)

`rustier` requires **Rust 1.89** or newer (Rust 2024 edition).

## Development & Testing

Integration tests use pinned upstream Coursier metadata fixtures:

```sh
./scripts/fetch-test-fixtures.sh
mise run check
```

To also run doctests and `cargo publish` verification:

```sh
cargo test --doc --workspace
cargo publish --workspace --dry-run
```

## License & Attribution

Licensed under the [Apache License, Version 2.0](LICENSE).

Rustier is a Rust port derived from [Coursier](https://github.com/coursier/coursier) (`v2.1.27`) and [coursier/versions](https://github.com/coursier/versions) (`v0.7.0`), both licensed under the Apache License, Version 2.0. See [NOTICE](NOTICE) for details.
