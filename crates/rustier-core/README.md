# rustier-core

Pure, sans-IO Maven dependency model, lenient XML / `pom.xml` / `maven-metadata.xml` parsers, property interpolation, profile activations, Scala cross-version coordinate parsing, and deterministic dependency resolution engine ported from `coursier-core`.

For high-level async resolution and artifact downloading with disk caching, see the [`rustier`](https://crates.io/crates/rustier) crate.

## Example

```rust
use rustier_core::maven::parse_pom;
use rustier_core::{ModuleName, Organization};

let xml = r#"
<project>
  <groupId>com.example</groupId>
  <artifactId>demo</artifactId>
  <version>1.0.0</version>
</project>
"#;

let project = parse_pom(xml).unwrap();
assert_eq!(project.module.organization, Organization::new("com.example"));
assert_eq!(project.module.name, ModuleName::new("demo"));
assert_eq!(project.version.as_str(), "1.0.0");
```

## License

Licensed under the [Apache License, Version 2.0](https://github.com/gatorcse/rustier/blob/main/LICENSE).
