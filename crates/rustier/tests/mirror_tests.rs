mod common;

use std::sync::Arc;

use common::{MockCache, assert_resolution_clean, dep_};
use rustier::mirror::parse_mirror_properties;
use rustier::{
    Error, MavenMirror, MavenSettings, MavenSettingsMirror, Mirror, MirrorConfFile, MirrorError,
    ResolutionError, ResolutionParams, Resolve, TreeMirror, Versions, default_mirror_conf_files,
    repositories,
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

    let central_arc: Arc<dyn rustier::Repository> = Arc::new(repositories::central());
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
            .unwrap()
            .into_resolution();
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
        .unwrap()
        .into_resolution();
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
        .with_module("demo:app".parse().unwrap())
        .run()
        .await
        .expect_err("expected Error::Mirror");
    assert!(matches!(
        versions_err,
        Error::Mirror(MirrorError::Io { .. })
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

#[test]
fn mirror_identity_preserves_distinct_maven_settings() {
    use rustier::core::{ArtifactSourceRef, Authentication};
    use rustier::{MavenRepository, Repository};

    let base = MavenRepository::new("file:///repo");
    let authenticated = |password| {
        base.clone()
            .with_authentication(Some(Authentication::from_user_pass("user", password)))
    };
    let repos: Vec<Arc<dyn Repository>> = vec![
        Arc::new(base.clone().with_changing(Some(true))),
        Arc::new(base.clone().with_changing(Some(false))),
        Arc::new(base.clone().with_changing(Some(true))),
        Arc::new(authenticated("first")),
        Arc::new(authenticated("second")),
        Arc::new(authenticated("first")),
    ];
    assert!(
        repos
            .iter()
            .all(|r| r.repr() == "MavenRepository(file:///repo)")
    );
    let resolved = Resolve::with_cache(MockCache::new())
        .with_repositories(repos.clone())
        .final_repositories()
        .unwrap();
    let listed = Versions::with_cache(MockCache::new())
        .with_repositories(repos.clone())
        .final_repositories()
        .unwrap();
    for actual in [resolved, listed] {
        assert_eq!(actual.len(), 4);
        for (found, index) in actual.iter().zip([0, 1, 3, 4]) {
            assert!(Arc::ptr_eq(found, &repos[index]));
        }
    }
    let source = |i: usize| ArtifactSourceRef(repos[i].clone());
    assert_eq!(source(0), source(2));
    assert_ne!(source(0), source(1));
    assert_eq!(source(3), source(5));
    assert_ne!(source(3), source(4));
}

#[test]
fn mirror_deduplicates_equivalent_rewrites_after_first_match() {
    use rustier::{MavenRepository, Repository};

    let repos: Vec<Arc<dyn Repository>> = vec![
        Arc::new(MavenRepository::new("file:///a")),
        Arc::new(MavenRepository::new("file:///b")),
        Arc::new(MavenRepository::new("file:///b").with_changing(Some(true))),
    ];
    let mirrors = [
        Mirror::Maven(MavenMirror::new("file:///target", ["file:///a"])),
        Mirror::Maven(MavenMirror::new("file:///ignored", ["file:///a"])),
        Mirror::Maven(MavenMirror::new("file:///target", ["file:///b"])),
    ];
    let replaced = Mirror::replace(&repos, &mirrors);
    let target = MavenRepository::new("file:///target");
    assert_eq!(replaced.len(), 2);
    assert_eq!(replaced[0].as_maven(), Some(&target));
    assert_eq!(
        replaced[1].as_maven(),
        Some(&target.with_changing(Some(true)))
    );
}

#[tokio::test]
async fn equally_named_custom_repositories_remain_independent() {
    use rustier::core::{ArtifactSourceRef, Project, TestRepository};
    use rustier::{Repository, Version};

    let dep = dep_("demo:example:1");
    let version = Version::new("1");
    let project = Project::new(dep.module.clone(), version.clone());
    let missing: Arc<dyn Repository> = Arc::new(TestRepository::new(Default::default()));
    let serving: Arc<dyn Repository> = Arc::new(TestRepository::new(
        [(dep.module_version_constraint(), project)].into(),
    ));
    assert_eq!(missing.repr(), serving.repr());
    assert_ne!(
        ArtifactSourceRef(missing.clone()),
        ArtifactSourceRef(serving.clone())
    );
    let repos = [missing.clone(), missing, serving];
    let resolution = Resolve::with_cache(MockCache::new())
        .with_repositories(repos.clone())
        .add_dependency(dep.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(resolution.retained_versions()[&dep.module], version);

    let versions = Versions::with_cache(MockCache::new())
        .with_repositories(repos)
        .with_module(dep.module)
        .run()
        .await
        .unwrap();
    assert_eq!(versions.results().len(), 2);
    assert!(versions.results()[0].result.is_err());
    assert!(versions.results()[1].result.is_ok());
}

#[test]
fn opaque_source_identity_follows_the_shared_handle() {
    use rustier::core::{
        Artifact, ArtifactSource, ArtifactSourceRef, Classifier, Dependency, Project, Publication,
    };
    use std::collections::HashSet;

    #[derive(Debug)]
    struct Opaque;
    impl ArtifactSource for Opaque {
        fn repr(&self) -> String {
            "same display".to_owned()
        }

        fn artifacts(
            &self,
            _: &Dependency,
            _: &Project,
            _: Option<&[Classifier]>,
        ) -> Vec<(Publication, Artifact)> {
            Vec::new()
        }
    }

    let source = ArtifactSourceRef::new(Opaque);
    let mut sources = HashSet::new();
    assert!(sources.insert(source.clone()));
    assert!(!sources.insert(source));
    assert!(sources.insert(ArtifactSourceRef::new(Opaque)));
}
