mod common;

use std::collections::HashMap;
use std::sync::Arc;

use common::{MockCache, TestHttpServer, mod_};
use rustier::{FileCache, Version, Versions, repositories};

#[tokio::test]
async fn versions_simple_shapeless() {
    let v = Versions::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn rustier::Repository>])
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

#[cfg(feature = "blocking")]
#[test]
fn versions_multi_repo_merge_and_blocking() {
    use rustier::MavenRepository;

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

#[tokio::test]
async fn versions_run_errors_partial_merge_and_singular_builders() {
    use rustier::{Error, Mirror, Module, ModuleVersions, TreeMirror, parse_repository};

    let missing_err = Versions::with_cache(MockCache::new())
        .no_mirrors()
        .run()
        .await
        .unwrap_err();
    assert!(matches!(missing_err, Error::MissingModule));
    assert!(missing_err.to_string().contains("no module specified"));

    let missing_via_alias = Versions::with_cache(MockCache::new())
        .no_mirrors()
        .versions()
        .await
        .unwrap_err();
    assert!(matches!(missing_via_alias, Error::MissingModule));

    let meta_ok = br#"<?xml version="1.0" encoding="UTF-8"?>
<metadata>
  <groupId>com.example</groupId>
  <artifactId>demo</artifactId>
  <versioning>
    <latest>2.0.0</latest>
    <release>2.0.0</release>
    <versions>
      <version>2.0.0</version>
    </versions>
  </versioning>
</metadata>
"#;
    let mut routes = HashMap::new();
    routes.insert(
        "/good/com/example/demo/maven-metadata.xml".to_owned(),
        (200, meta_ok.to_vec()),
    );
    let server = TestHttpServer::start(routes);

    let bad_url = format!("{}/missing", server.base_url);
    let good_url = format!("{}/good", server.base_url);
    let mirror_target = format!("{}/mirrored-good", server.base_url);

    let cache_dir = tempfile::TempDir::new().unwrap();
    let cache = FileCache::with_location(cache_dir.path());
    let module: Module = "com.example:demo".parse().unwrap();

    // All repositories fail -> run() returns Error::VersionsLookup, while run_result() returns per-repo errors.
    let all_fail_builder = Versions::with_cache(cache.clone())
        .no_mirrors()
        .with_repositories(Vec::new())
        .add_repository(parse_repository(&bad_url).unwrap())
        .with_module(module.clone());
    let lookup_err = all_fail_builder.run().await.unwrap_err();
    match &lookup_err {
        Error::VersionsLookup {
            module: err_mod,
            per_repository_errors,
        } => {
            assert_eq!(**err_mod, module);
            assert_eq!(per_repository_errors.len(), 1);
        }
        other => panic!("expected VersionsLookup, got {other:?}"),
    }
    let raw_res = all_fail_builder.run_result().await.unwrap();
    assert_eq!(raw_res.results.len(), 1);
    assert!(raw_res.results[0].1.is_err());

    // One repo fails + one succeeds -> run() merges successful results into ModuleVersions.
    let partial: ModuleVersions = Versions::with_cache(cache.clone())
        .no_mirrors()
        .with_repositories(Vec::new())
        .add_repository(parse_repository(&bad_url).unwrap())
        .add_repository(parse_repository(&good_url).unwrap())
        .with_module(module.clone())
        .run()
        .await
        .unwrap();
    assert_eq!(partial.available, vec![Version::new("2.0.0")]);

    // Singular add_mirror rewrites repository root on Versions.
    let mirrored_err = Versions::with_cache(cache)
        .no_mirrors()
        .with_repositories(Vec::new())
        .add_repository(parse_repository(&good_url).unwrap())
        .add_mirror(Mirror::Tree(TreeMirror::new(mirror_target, vec![good_url])))
        .with_module(module)
        .run()
        .await
        .unwrap_err();
    assert!(matches!(mirrored_err, Error::VersionsLookup { .. }));
}
