# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-11

Initial public release of the `rustier` workspace (`rustier-versions`, `rustier-core`, `rustier-cache`, and `rustier`), ported from Coursier `v2.1.27` and `coursier/versions` `v0.7.0`.

### Added
- **`rustier-versions`**: Pure, zero-I/O version parsing, ordering, intervals, constraints, `latest.*` selectors, compatibility/reconciliation strategies, and module matchers.
- **`rustier-core`**: Sans-IO Maven dependency model, lenient XML / `pom.xml` / `maven-metadata.xml` parsers, property interpolation, profile activations, BOM/dependencyManagement, relocations, and deterministic `ResolutionProcess` state machine.
- **`rustier-cache`**: Async Coursier `v1`-compatible disk cache, cross-process file locking, checksum verification (`SHA-1`, `MD5`, `SHA-256`), TTLs, `CachePolicy`, credentials, HTTP/HTTPS/SOCKS proxy configuration, and custom TLS trust roots.
- **`rustier`**: High-level async & blocking `Versions`, `Resolve`, `Fetch`, and `Artifacts` builders, Maven/Coursier mirror parsing, resolution rules (`SameVersion`, `Strict`, `AlwaysFail`, `DontBumpRootDependencies`), deterministic `with_cache` constructors alongside `from_env()` / `CoursierEnv`, and structured `thiserror` error types.
