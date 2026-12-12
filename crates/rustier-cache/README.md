# rustier-cache

Async Coursier `v1`-compatible disk cache and HTTP/`file://` artifact fetcher ported from `coursier-cache`.

Provides URL-to-path mapping, cross-process file locking, atomic writes, TTL tracking, `CachePolicy` rules, `SHA-1`/`MD5`/`SHA-256` checksum verification, retries, credentials, HTTP/HTTPS proxy support, and custom TLS trust roots.

For high-level Maven dependency resolution and artifact fetching, see the [`rustier`](https://crates.io/crates/rustier) crate.

## Example

```rust
use std::path::Path;
use rustier_cache::{CachePolicy, FileCache, parse_cache_policy};

let policy = parse_cache_policy("update-changing").unwrap();
assert_eq!(policy, CachePolicy::UpdateChanging);

let cache = FileCache::with_location("/tmp/rustier-cache")
    .with_cache_policies(vec![policy]);
assert_eq!(cache.location(), Path::new("/tmp/rustier-cache"));
```

## License

Licensed under the [Apache License, Version 2.0](https://github.com/gatorcse/rustier/blob/main/LICENSE).
