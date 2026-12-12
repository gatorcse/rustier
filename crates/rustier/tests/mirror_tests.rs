mod common;

use std::sync::Arc;

use common::{MockCache, assert_resolution_clean, dep_};
use rustier::mirror::parse_mirror_properties;
use rustier::{
    CoursierError, MavenMirror, MavenSettings, MavenSettingsMirror, Mirror, MirrorConfFile,
    MirrorError, Repositories, ResolutionError, ResolutionParams, Resolve, TreeMirror, Versions,
    default_mirror_conf_files,
};

fn mirror_fixtures_dir() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("empty-mirror.properties"), "").unwrap();
    std::fs::write(
        dir.path().join("test-mirror.properties"),
        "jcenter.from=https://repo1.maven.org/maven2\njcenter.to=https://jcenter.bintray.com\n",
    )
    .unwrap();
    dir
}

#[test]
fn read_mirror_properties_files() {
    let fixtures = mirror_fixtures_dir();
    let empty = MirrorConfFile::new(fixtures.path().join("empty-mirror.properties"), false);
    assert_eq!(empty.mirrors().unwrap(), Vec::new());

    let test_props = MirrorConfFile::new(fixtures.path().join("test-mirror.properties"), false);
    assert_eq!(
        test_props.mirrors().unwrap(),
        vec![Mirror::Tree(TreeMirror::new(
            "https://jcenter.bintray.com",
            vec!["https://repo1.maven.org/maven2".to_owned()]
        ))]
    );

    let missing_opt = MirrorConfFile::new(fixtures.path().join("does-not-exist.properties"), true);
    assert_eq!(missing_opt.mirrors().unwrap(), Vec::new());

    let missing_req = MirrorConfFile::new(fixtures.path().join("does-not-exist.properties"), false);
    assert!(missing_req.mirrors().is_err());
}

#[test]
fn mirror_parse_and_maven_settings_matching() {
    assert_eq!(
        Mirror::parse("tree:https://mirror.example/m=https://a.example;https://b.example/")
            .unwrap(),
        Mirror::Tree(TreeMirror::new(
            "https://mirror.example/m",
            vec![
                "https://a.example".to_owned(),
                "https://b.example/".to_owned(),
            ]
        ))
    );
    assert_eq!(
        Mirror::parse("https://mirror.example/m=https://repo1.maven.org/maven2").unwrap(),
        Mirror::Maven(MavenMirror::new(
            "https://mirror.example/m",
            vec!["https://repo1.maven.org/maven2".to_owned()]
        ))
    );

    let settings_xml = r#"
<settings>
  <servers>
    <server>
      <id>corp</id>
      <username>alice</username>
      <password>secret</password>
    </server>
  </servers>
  <mirrors>
    <mirror>
      <id>corp</id>
      <url>https://artifacts.corp.example/maven</url>
      <mirrorOf>external:*,!jitpack</mirrorOf>
    </mirror>
    <mirror>
      <id>blocked-one</id>
      <url>https://blocked.example</url>
      <mirrorOf>*</mirrorOf>
      <blocked>true</blocked>
    </mirror>
  </mirrors>
</settings>
"#;
    let settings = MavenSettings::parse(settings_xml).unwrap();
    let mirrors = MavenSettingsMirror::from_settings(&settings);
    assert_eq!(mirrors.len(), 1);
    let m = Mirror::MavenSettings(mirrors[0].clone());

    let central_arc: Arc<dyn rustier::Repository> = Arc::new(Repositories::central());
    let local_arc: Arc<dyn rustier::Repository> =
        Arc::new(rustier::MavenRepository::new("http://localhost:8080/repo"));
    let replaced = Mirror::replace(&[central_arc, local_arc], &[m]);
    assert_eq!(replaced.len(), 2);
    assert_eq!(
        replaced[0].as_maven().unwrap().root_url(),
        "https://artifacts.corp.example/maven"
    );
    assert_eq!(
        replaced[0]
            .as_maven()
            .unwrap()
            .authentication
            .as_ref()
            .and_then(|a| a.user.as_deref()),
        Some("alice")
    );
    assert_eq!(
        replaced[1].as_maven().unwrap().root_url(),
        "http://localhost:8080/repo"
    );
}

#[tokio::test]
async fn resolve_with_maven_tree_and_conf_file_mirrors() {
    let cases = vec![
        Mirror::Maven(MavenMirror::new(
            "https://jcenter.bintray.com",
            vec!["https://repo1.maven.org/maven2".to_owned()],
        )),
        Mirror::Maven(MavenMirror::new(
            "https://jcenter.bintray.com",
            vec!["*".to_owned()],
        )),
        Mirror::Maven(MavenMirror::new(
            "https://jcenter.bintray.com/",
            vec!["https://repo1.maven.org/maven2/".to_owned()],
        )),
        Mirror::Tree(TreeMirror::new(
            "https://jcenter.bintray.com",
            vec!["https://repo1.maven.org/maven2".to_owned()],
        )),
        Mirror::Tree(TreeMirror::new(
            "https://jcenter.bintray.com/",
            vec!["https://repo1.maven.org/maven2/".to_owned()],
        )),
    ];

    for mirror in cases {
        let res = Resolve::with_cache(MockCache::new())
            .no_mirrors()
            .add_mirrors([mirror])
            .add_dependencies([dep_(
                "com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M10",
            )])
            .run()
            .await
            .unwrap();
        assert_resolution_clean(&res, &ResolutionParams::new());
        let artifacts = res.artifacts_default();
        assert!(!artifacts.is_empty());
        assert!(
            artifacts
                .iter()
                .all(|a| a.url.starts_with("https://jcenter.bintray.com")),
            "expected all artifact URLs to use mirror, got {:?}",
            artifacts.iter().map(|a| &a.url).collect::<Vec<_>>()
        );
    }

    let fixtures = mirror_fixtures_dir();
    let props_file = MirrorConfFile::new(fixtures.path().join("test-mirror.properties"), false);
    let res = Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .add_mirror_conf_files([props_file])
        .add_dependencies([dep_(
            "com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M10",
        )])
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &ResolutionParams::new());
    assert!(
        res.artifacts_default()
            .iter()
            .all(|a| a.url.starts_with("https://jcenter.bintray.com"))
    );
}

#[tokio::test]
async fn resolve_mirror_error_and_unified_with_mirrors_behavior() {
    let with_cache_resolve = Resolve::with_cache(MockCache::new());
    let with_cache_versions = Versions::with_cache(MockCache::new());
    assert!(with_cache_resolve.mirrors().is_empty());
    assert!(with_cache_versions.mirrors().is_empty());
    assert!(with_cache_resolve.mirror_conf_files().is_empty());
    assert!(with_cache_versions.mirror_conf_files().is_empty());

    let env_resolve = Resolve::from_env();
    let env_versions = Versions::from_env();
    let expected_conf_files: Vec<_> = default_mirror_conf_files()
        .into_iter()
        .map(|f| (f.path, f.optional))
        .collect();
    assert!(env_resolve.mirrors().is_empty());
    assert!(env_versions.mirrors().is_empty());
    assert_eq!(
        env_resolve
            .mirror_conf_files()
            .iter()
            .map(|f| (f.path.clone(), f.optional))
            .collect::<Vec<_>>(),
        expected_conf_files
    );
    assert_eq!(
        env_versions
            .mirror_conf_files()
            .iter()
            .map(|f| (f.path.clone(), f.optional))
            .collect::<Vec<_>>(),
        expected_conf_files
    );

    let fixtures = mirror_fixtures_dir();
    let extra_conf = MirrorConfFile::new(fixtures.path().join("test-mirror.properties"), true);
    let custom_mirror = Mirror::Maven(MavenMirror::new(
        "https://mirror.example/m",
        vec!["*".to_owned()],
    ));
    let replaced_resolve = with_cache_resolve
        .add_mirror_conf_files([extra_conf.clone()])
        .with_mirrors(vec![custom_mirror.clone()]);
    let replaced_versions = with_cache_versions
        .add_mirror_conf_files([extra_conf])
        .with_mirrors(vec![custom_mirror]);
    assert!(replaced_resolve.mirror_conf_files().is_empty());
    assert!(replaced_versions.mirror_conf_files().is_empty());
    assert!(
        env_resolve
            .with_mirrors(Vec::new())
            .mirror_conf_files()
            .is_empty()
    );
    assert!(
        env_versions
            .with_mirrors(Vec::new())
            .mirror_conf_files()
            .is_empty()
    );

    let missing_required =
        MirrorConfFile::new(fixtures.path().join("does-not-exist.properties"), false);
    let err = Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .add_mirror_conf_files([missing_required.clone()])
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run()
        .await
        .expect_err("expected MirrorError");
    assert!(matches!(
        &err,
        ResolutionError::MirrorError {
            source: MirrorError::Io { .. },
            ..
        }
    ));

    let versions_err = Versions::with_cache(MockCache::new())
        .no_mirrors()
        .add_mirror_conf_files([missing_required])
        .result()
        .await
        .expect_err("expected CoursierError::Mirror");
    assert!(matches!(
        versions_err,
        CoursierError::Mirror(MirrorError::Io { .. })
    ));
}

#[test]
fn mirror_error_variants() {
    assert!(matches!(
        Mirror::parse("missing-equals").unwrap_err(),
        MirrorError::InvalidMirrorSpec { .. }
    ));
    assert!(matches!(
        parse_mirror_properties("a.to=https://mirror.example\n").unwrap_err(),
        MirrorError::InvalidProperties { path: None, .. }
    ));
    assert!(matches!(
        MavenSettings::parse("<other/>").unwrap_err(),
        MirrorError::InvalidMavenSettings { .. }
    ));
}
