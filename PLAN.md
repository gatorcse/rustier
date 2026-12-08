# Rustier — Coursier Dependency Management Port to Rust

`rustier` is a Rust workspace porting Coursier's Maven dependency management core, caching layer, high-level async APIs (`Versions`, `Resolve`, `Fetch`), and test suites, compatible with Coursier `v2.1.27`.

---

## 1. Scope & Design Decisions

### In Scope
- **Async-first APIs**: `rustier-cache` and `rustier` use `tokio` + `reqwest` as the primary API, while `rustier-versions` and `rustier-core` remain pure, zero-I/O / sans-IO crates.
- **Versions (`rustier-versions`)**: Full port of `coursier/versions` (`Version`, `VersionInterval`, `VersionConstraint`, `Latest`, `VersionParse`, `VersionCompatibility`, `ConstraintReconciliation`, `ModuleMatcher`, `Previous`).
- **Core model & Maven metadata (`rustier-core`)**:
  - Core types (`Organization`, `ModuleName`, `Module`, `Attributes`, `Configuration`, `Publication`, `Dependency`, `MinimizedExclusions`, `Info`, `Project`, `Artifact`, `Versions`).
  - Lenient XML reader for real-world Maven Central POMs (undeclared HTML entities, unescaped `&`, non-UTF-8 encodings, UTF-8 BOMs).
  - Maven `pom.xml` parser (parent POM inheritance, property interpolation, profiles/activations, `dependencyManagement`, BOM imports, relocations, packaging-to-artifact extension mapping) and `maven-metadata.xml` parser (version listings and snapshot resolution).
  - Sans-IO deterministic `Resolution` / `ResolutionProcess` state machine.
  - Scala cross-version coordinate syntax (`org::name:ver`, `org:::name:ver`, binary/full Scala version handling).
- **Shared Coursier `v1` cache (`rustier-cache`)**:
  - Strict read/write compatibility with Coursier's live `v1` disk cache (`~/Library/Caches/Coursier/v1` on macOS, `~/.cache/coursier/v1` on Linux, `%LOCALAPPDATA%/Coursier/Cache/v1` on Windows, `COURSIER_CACHE`).
  - URL-to-path layout, sidecar metadata/checksum files, cross-process file locking, atomic writes, TTLs, `CachePolicy`, `SHA-1`/`MD5`/`SHA-256` verification, HTTP/HTTPS + `file://` transport, auth/retries, and `CacheLogger` hooks.
- **High-level facade (`rustier`)**: `Versions`, `Resolve`, and `Fetch` builders, `ResolutionParams`, coordinate/repository parsing, defaults (`MavenCentral`, `MavenLocal`), and optional blocking wrappers.
- **Ported test suites**: Offline unit and integration tests backed by Coursier's `test-metadata` and `handmade-metadata` fixtures, plus opt-in differential tests against `cs`.
- **Stripped-down CLI (`rustier-cli`, Phase 6)**: `resolve`, `fetch`, and `versions` subcommands.

### Non-Goals (Out of Scope)
- **No Ivy support**: No `ivy.xml`, `IvyRepository`, Ivy pattern layouts, or `ivy2local`.
- **No app installation / launchers**: No `cs install`, `cs launch`, `cs bootstrap`, `cs setup`, or channel descriptors.
- **No JVM / Java version management**: No `cs java`, `cs java-home`, or JDK archive extraction (`ArchiveCache`).
- **No build-tool plugins or JS/Native targets**.

---

## 2. Pinned Upstream References

All behavior and test vectors are pinned to the following upstream revisions matching the local `cs 2.1.27` installation:

| Component | Upstream Repository | Pinned Tag / Commit |
| --- | --- | --- |
| Coursier | `https://github.com/coursier/coursier.git` | `v2.1.27` (`552809d85c30db7d7115f76c4e7f2cce01915572`) |
| Versions | `https://github.com/coursier/versions.git` | `v0.7.0` (`c5dbedd207a1fb23bc7aaa2ff8a199d384a56dd6`) |
| Test Metadata | `https://github.com/coursier/test-metadata.git` | `25367403acfd431e192d2ae5d963673da2d959e1` |
| Handmade Metadata | `https://github.com/coursier/handmade-metadata.git` | `b009e0e884eae507744ba88c7436907f6a6779ec` |

Use `./scripts/fetch-test-fixtures.sh` to populate `tests/fixtures/metadata` and `tests/fixtures/handmade-metadata`.

---

## 3. Workspace Architecture

```text
rustier/
├── Cargo.toml                  # Workspace root (Rust 2024 edition, resolver = "3")
├── PLAN.md                     # This roadmap
├── scripts/
│   └── fetch-test-fixtures.sh  # Idempotent fetcher for pinned test-metadata & handmade-metadata
├── crates/
│   ├── rustier-versions/       # Port of coursier/versions (pure, zero-I/O)
│   ├── rustier-core/           # Port of coursier-core (pure Maven model, XML parsers, sans-IO resolver)
│   ├── rustier-cache/          # Port of coursier-cache (async v1 disk cache, locks, checksums, HTTP)
│   ├── rustier/                # High-level async APIs: Versions, Resolve, Fetch, Parse, Defaults
│   └── rustier-cli/            # (Phase 6) Stripped-down CLI: resolve / fetch / versions
└── tests/
    └── fixtures/               # Gitignored checkouts of test-metadata & handmade-metadata
```

---

## 4. Phased Roadmap

### Phase 0: Workspace Scaffolding & Upstream Reference Pinning
- Initialize git repository, `.gitignore`, `rustfmt.toml`, and Cargo workspace (`rustier-versions`, `rustier-core`, `rustier-cache`, `rustier`).
- Clone pinned `coursier` `v2.1.27` and `versions` `v0.7.0` under `.upstream/` (gitignored).
- Record exact submodule SHAs and provide `scripts/fetch-test-fixtures.sh`.
- **Exit criterion**: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass cleanly.

### Phase 1: `rustier-versions` + Ported Version Tests
- Implement `Version` tokenization and total `Ord`, `VersionInterval`, `VersionConstraint`, `Latest`, `VersionParse`, `VersionCompatibility`, `ConstraintReconciliation`, `ModuleMatcher`, `ModuleMatchers`, and `Previous`.
- Port all unit tests from `coursier/versions` (`VersionTests`, `VersionTokenizerTests`, `VersionTokenizerLocaleTests`, `VersionOrderingLawsTests`, `VersionIntervalTests`, `VersionConstraintTests`, `LatestTests`, `VersionCompatibilityTests`, `ModuleMatcherTests`, `PreviousTests`).
- **Exit criterion**: 100% of ported `coursier/versions` tests pass.

### Phase 2: `rustier-core` Data Model & Maven Metadata Parsers
- Implement core types (`Module`, `Dependency`, `Attributes`, `Configuration`, `Publication`, `Project`, `Info`, `Artifact`, `Versions`) and `MinimizedExclusions` (union/intersection/minimization).
- Implement lenient XML reader and Maven `pom.xml` + `maven-metadata.xml` parsers (parent references, property interpolation, `dependencyManagement`, BOM imports, profiles/activations, relocations, packaging rules).
- Implement Scala cross-version (`::` / `:::`) coordinate parsing.
- Port core model and Maven parser unit tests (`PomTests`, `MinimizedExclusionsTests`, `OrdersTests`, `ActivationTests`, `ParseTests`).
- **Exit criterion**: All parser and model unit tests pass, including messy real-world POM fixtures from `test-metadata`.

### Phase 3: `rustier-core` Resolution Engine + Offline Integration Suites
- Implement `MavenRepository` metadata/artifact URL generation and response parsing.
- Implement `Resolution` and the sans-IO `ResolutionProcess` state machine (transitive expansion, parent/BOM loops, conflict reconciliation, forced versions, exclusion intersection across paths, overrides, relocations, intervals/`latest.*`, artifact derivation).
- Build offline `MockFetcher` over `tests/fixtures/metadata` and `tests/fixtures/handmade-metadata` and port Maven resolution suites (`CentralTests`, `MavenTests`, `ExclusionsTests`, `ReconciliationTests`, `BomTests`, `ProfilesTests`, `RelocationTests`, `VersionsTests`).
- **Exit criterion**: Ported offline Maven resolution suites match Coursier's dependency graphs and artifact sets.

### Phase 4: `rustier-cache`
- Implement Coursier `v1` cache directory resolution and exact URL-to-path mapping.
- Implement cross-process file locking, atomic temp-file writes, TTL handling, `CachePolicy` semantics, and sidecar files compatible with `cs 2.1.27`.
- Implement `SHA-1`/`MD5`/`SHA-256` verification, async HTTP/HTTPS (`reqwest`) + `file://` transport, authentication/credentials, retries, request coalescing, and `CacheLogger`.
- Port cache tests using an embedded local HTTP mock server.
- **Exit criterion**: Cache unit and concurrency tests pass, and `rustier` can read/write a shared `v1` cache cleanly alongside `cs`.

### Phase 5: `rustier` High-Level APIs (`Versions`, `Resolve`, `Fetch`) & Differential Testing
- Implement async-first `Versions`, `Resolve`, and `Fetch` builders, `ResolutionParams`, coordinate/repository parsing, dependency tree formatting, and optional blocking wrappers.
- Port high-level tests from `modules/coursier`.
- Add opt-in differential tests comparing `rustier` output against `cs resolve`, `cs fetch`, and `cs versions`.
- **Exit criterion**: High-level API tests pass and differential tests match `cs`.

### Phase 6: `rustier-cli` (Optional Follow-Up)
- Implement `resolve`, `fetch`, and `versions` CLI subcommands with `clap`, progress reporting via `CacheLogger`, `--classpath`, `-t/--tree`, and `--what-depends-on`.

---

## 5. Key Risks & Subtle Details
- **Malformed XML on Maven Central**: Historical POMs contain undeclared HTML entities (`&nbsp;`, `&copy;`), unescaped `&`, and ISO-8859-1 encodings; strict XML parsing fails without Coursier-style leniency.
- **POM inheritance & BOM ordering**: Property interpolation interacts with parent POM chains, active profiles, and transitive BOM imports (declaration order wins; child POMs override parent/BOM entries).
- **Exclusion propagation**: Exclusions combine by intersection across parallel incoming paths to a module and by union along a path (`MinimizedExclusions`).
- **Version comparison fidelity**: Any divergence in `Version` tokenization or ordering cascades into different conflict winners across the graph.
- **Live `v1` cache interoperability**: Sidecar checksum/TTL files and lock files must match `cs` conventions so concurrent or alternating `cs` and `rustier` runs never corrupt or invalidate each other's cache entries.
