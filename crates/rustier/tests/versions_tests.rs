mod common;

use std::collections::HashMap;
use std::sync::Arc;

use common::{MockCache, TestHttpServer, mod_};
use rustier::{FileCache, MavenRepository, Repositories, Version, Versions};

#[tokio::test]
async fn versions_simple_shapeless() {
    let v = Versions::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories(vec![Arc::new(Repositories::central())])
        .with_module(mod_("com.chuusai:shapeless_2.12"))
        .versions()
        .await
        .unwrap();

    let expected: Vec<Version> = [
        "2.3.2", "2.3.3", "2.3.4-M1", "2.3.4", "2.3.5", "2.3.6", "2.3.7", "2.3.8", "2.3.9",
        "2.3.10", "2.3.11", "2.3.12", "2.3.13", "2.4.0-M1",
    ]
    .into_iter()
    .map(Version::new)
    .collect();

    assert_eq!(v.available, expected);
}

#[test]
fn versions_multi_repo_merge_and_blocking() {
    let meta1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<metadata>
  <groupId>com.example</groupId>
  <artifactId>demo</artifactId>
  <versioning>
    <latest>1.1.0</latest>
    <release>1.0.0</release>
    <versions>
      <version>1.0.0</version>
      <version>1.1.0</version>
    </versions>
    <lastUpdated>20250101000000</lastUpdated>
  </versioning>
</metadata>
"#;
    let meta2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<metadata>
  <groupId>com.example</groupId>
  <artifactId>demo</artifactId>
  <versioning>
    <latest>1.2.0-M1</latest>
    <release>1.1.0</release>
    <versions>
      <version>1.1.0</version>
      <version>1.2.0-M1</version>
    </versions>
    <lastUpdated>20250201000000</lastUpdated>
  </versioning>
</metadata>
"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/repo1/com/example/demo/maven-metadata.xml".to_owned(),
        (200, meta1.to_vec()),
    );
    routes.insert(
        "/repo2/com/example/demo/maven-metadata.xml".to_owned(),
        (200, meta2.to_vec()),
    );
    let server = TestHttpServer::start(routes);

    let cache_dir = tempfile::TempDir::new().unwrap();
    let cache = FileCache::with_location(cache_dir.path());
    let repo1: Arc<dyn rustier::Repository> =
        Arc::new(MavenRepository::new(format!("{}/repo1", server.base_url)));
    let repo2: Arc<dyn rustier::Repository> =
        Arc::new(MavenRepository::new(format!("{}/repo2", server.base_url)));

    let res = Versions::with_cache(cache)
        .no_mirrors()
        .with_repositories(vec![repo1, repo2])
        .with_module(mod_("com.example:demo"))
        .run_blocking()
        .unwrap();

    assert_eq!(res.latest, Version::new("1.2.0-M1"));
    assert_eq!(res.release, Version::new("1.1.0"));
    assert_eq!(
        res.available,
        vec![
            Version::new("1.0.0"),
            Version::new("1.1.0"),
            Version::new("1.2.0-M1"),
        ]
    );
    assert!(res.last_updated.is_some());
}
