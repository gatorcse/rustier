# rustier-versions

Pure, zero-I/O Maven and Coursier version parsing, total ordering, intervals, constraints, `latest.*` selectors, and reconciliation strategies, ported from [`coursier/versions`](https://github.com/coursier/versions) (`v0.7.0`).

Part of the [`rustier`](https://crates.io/crates/rustier) workspace.

## Example

```rust
use rustier_versions::{Version, VersionParse};

let v1 = Version::new("1.2.0-RC1");
let v2 = Version::new("1.2.0");
assert!(v1 < v2);

let constraint = VersionParse::version_constraint("[1.0,2.0)");
assert!(constraint.interval().contains(&v2));
```

## License

Licensed under the [Apache License, Version 2.0](https://github.com/gatorcse/rustier/blob/main/LICENSE).
