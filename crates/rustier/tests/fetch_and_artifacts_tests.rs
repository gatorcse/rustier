mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::{MockCache, dep_, handmade_metadata_base, unique_urls};
use rustier::core::{Classifier, Configuration, MavenRepository, Type};
use rustier::{
    Artifacts, Cache, Error, Fetch, FetchError, MainArtifacts, Repository, Resolve, repositories,
};

fn base_fetch() -> Fetch<MockCache> {
    Fetch::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
}

#[tokio::test]
async fn fetch_artifact_types_sources_javadoc_and_exotic() {
    let default_res = base_fetch()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run()
        .await
        .unwrap();
    let default_arts = default_res.artifacts().downloaded().collect::<Vec<_>>();
    assert!(!default_arts.is_empty());
    assert!(default_arts.iter().all(|r| r.artifact.url.ends_with(".jar")
        && !r.artifact.url.ends_with("-sources.jar")
        && !r.artifact.url.ends_with("-javadoc.jar")));

    let sources_res = base_fetch()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .add_classifiers([Classifier::sources()])
        .run()
        .await
        .unwrap();
    let sources_arts = sources_res.artifacts().downloaded().collect::<Vec<_>>();
    assert!(!sources_arts.is_empty());
    assert!(
        sources_arts
            .iter()
            .all(|r| r.artifact.url.ends_with("-sources.jar"))
    );

    let main_and_sources_res = base_fetch()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .add_classifiers([Classifier::sources()])
        .with_main_artifacts(MainArtifacts::Include)
        .run()
        .await
        .unwrap();
    let ms_urls = unique_urls(main_and_sources_res.artifacts());
    assert!(ms_urls.iter().any(|u| u.ends_with("-sources.jar")));
    assert!(
        ms_urls
            .iter()
            .any(|u| u.ends_with(".jar") && !u.ends_with("-sources.jar"))
    );

    let javadoc_res = base_fetch()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .add_classifiers([Classifier::javadoc()])
        .run()
        .await
        .unwrap();
    assert!(javadoc_res.artifacts().downloaded().next().is_some());
    assert!(
        javadoc_res
            .artifacts()
            .downloaded()
            .all(|r| r.artifact.url.ends_with("-javadoc.jar"))
    );

    let main_and_javadoc_res = base_fetch()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .add_classifiers([Classifier::javadoc()])
        .with_main_artifacts(MainArtifacts::Include)
        .run()
        .await
        .unwrap();
    let mj_urls = unique_urls(main_and_javadoc_res.artifacts());
    assert!(mj_urls.iter().any(|u| u.ends_with("-javadoc.jar")));
    assert!(
        mj_urls
            .iter()
            .any(|u| u.ends_with(".jar") && !u.ends_with("-javadoc.jar"))
    );

    let both_res = base_fetch()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .add_classifiers([Classifier::sources(), Classifier::javadoc()])
        .run()
        .await
        .unwrap();
    let both_urls = unique_urls(both_res.artifacts());
    assert!(both_urls.iter().any(|u| u.ends_with("-sources.jar")));
    assert!(both_urls.iter().any(|u| u.ends_with("-javadoc.jar")));
    assert!(
        !both_urls
            .iter()
            .any(|u| !u.ends_with("-sources.jar") && !u.ends_with("-javadoc.jar"))
    );

    let orbit_res = base_fetch()
        .add_dependencies([dep_(
            "org.eclipse.jetty.orbit:javax.servlet:3.0.0.v201112011016",
        )])
        .run()
        .await
        .unwrap();
    assert!(unique_urls(orbit_res.artifacts()).contains(
        "https://repo1.maven.org/maven2/org/eclipse/jetty/orbit/javax.servlet/3.0.0.v201112011016/javax.servlet-3.0.0.v201112011016.jar"
    ));

    let klib_res = base_fetch()
        .add_dependencies([dep_("org.jetbrains.kotlinx:kotlinx-html-js:0.11.0")])
        .run()
        .await
        .unwrap();
    let klib_urls = unique_urls(klib_res.artifacts());
    assert!(klib_urls.contains(
        "https://repo1.maven.org/maven2/org/jetbrains/kotlinx/kotlinx-html-js/0.11.0/kotlinx-html-js-0.11.0.klib"
    ));
    assert!(klib_urls.contains(
        "https://repo1.maven.org/maven2/org/jetbrains/kotlin/kotlin-dom-api-compat/1.9.22/kotlin-dom-api-compat-1.9.22.klib"
    ));
}

#[tokio::test]
async fn fetch_test_scope_m2_local() {
    let m2_repo = MavenRepository::new(format!("{}http/abc.com", handmade_metadata_base()));
    let mut dep = dep_("com.thoughtworks:top_2.12:0.1.0-SNAPSHOT");
    dep.configuration = Configuration::test();

    let res = base_fetch()
        .add_repositories([Arc::new(m2_repo) as Arc<dyn Repository>])
        .add_dependencies([dep])
        .run()
        .await
        .unwrap();

    let urls = unique_urls(res.artifacts());
    assert!(
        urls.iter()
            .any(|u| u.ends_with("/common_2.12-0.1.0-SNAPSHOT.jar"))
    );
    assert!(
        urls.iter()
            .any(|u| u.ends_with("/top_2.12-0.1.0-SNAPSHOT.jar"))
    );
    assert!(
        urls.iter()
            .any(|u| u.ends_with("/top_2.12-0.1.0-SNAPSHOT-tests.jar"))
    );
    assert!(urls.contains(
        "https://repo1.maven.org/maven2/com/fasterxml/jackson/core/jackson-annotations/2.9.0/jackson-annotations-2.9.0.jar"
    ));
    assert!(
        !urls
            .iter()
            .any(|u| u.ends_with("/common_2.12-0.1.0-SNAPSHOT-tests.jar"))
    );
    assert!(!urls.contains("https://repo1.maven.org/maven2/junit/junit/4.12/junit-4.12.jar"));
}

#[tokio::test]
async fn fetch_missing_jar_optional_vs_required() {
    let strict_cache = MockCache::new().no_dummy_artifacts();

    let err = Fetch::with_cache(strict_cache.clone())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
        .add_dependencies([dep_("javax.media:jai_core:1.1.3")])
        .run()
        .await
        .expect_err("expected required missing JAR to fail");
    assert!(matches!(
        err,
        Error::Fetch(FetchError::DownloadingArtifacts { .. })
    ));

    for (coord, expected_url) in [
        (
            "com.sun.jdmk:jmxtools:1.2.1",
            "https://repo1.maven.org/maven2/com/sun/jdmk/jmxtools/1.2.1/jmxtools-1.2.1.jar",
        ),
        (
            "com.sun.jmx:jmxri:1.2.1",
            "https://repo1.maven.org/maven2/com/sun/jmx/jmxri/1.2.1/jmxri-1.2.1.jar",
        ),
        (
            "javax.jms:jms:1.1",
            "https://repo1.maven.org/maven2/javax/jms/jms/1.1/jms-1.1.jar",
        ),
    ] {
        let res = Fetch::with_cache(strict_cache.clone())
            .no_mirrors()
            .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
            .add_dependencies([dep_(coord)])
            .run()
            .await
            .unwrap();
        let found: Vec<_> = res
            .artifacts()
            .records()
            .iter()
            .filter(|r| r.artifact.url == expected_url)
            .collect();
        assert!(!found.is_empty());
        assert!(found[0].artifact.optional);
        assert!(found[0].outcome.path().is_none());
        assert!(
            !res.artifacts()
                .downloaded()
                .any(|r| r.artifact.url == expected_url)
        );
    }
}

#[tokio::test]
async fn artifacts_several_extra_transform_dedup_classpath_order_and_group() {
    let cache = MockCache::new();
    let res1 = Resolve::with_cache(cache.clone())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
        .add_dependencies([dep_("io.argonaut:argonaut_2.12:6.2.2")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    let res2 = Resolve::with_cache(cache.clone())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
        .add_dependencies([dep_("com.chuusai:shapeless_2.12:2.3.2")])
        .run()
        .await
        .unwrap()
        .into_resolution();

    let arts_several = Artifacts::with_cache(cache.clone())
        .with_resolutions(vec![res1, res2.clone()])
        .run()
        .await
        .unwrap();
    let mut got_several: Vec<String> = unique_urls(&arts_several).into_iter().collect();
    got_several.sort();
    let expected_several = vec![
        "https://repo1.maven.org/maven2/com/chuusai/shapeless_2.12/2.3.2/shapeless_2.12-2.3.2.jar",
        "https://repo1.maven.org/maven2/io/argonaut/argonaut_2.12/6.2.2/argonaut_2.12-6.2.2.jar",
        "https://repo1.maven.org/maven2/org/scala-lang/scala-library/2.12.0/scala-library-2.12.0.jar",
        "https://repo1.maven.org/maven2/org/scala-lang/scala-library/2.12.6/scala-library-2.12.6.jar",
        "https://repo1.maven.org/maven2/org/scala-lang/scala-reflect/2.12.6/scala-reflect-2.12.6.jar",
        "https://repo1.maven.org/maven2/org/typelevel/macro-compat_2.12/1.1.1/macro-compat_2.12-1.1.1.jar",
    ];
    assert_eq!(got_several, expected_several);

    let arts_dedup = Artifacts::with_cache(cache.clone())
        .with_resolutions(vec![res2.clone(), res2.clone()])
        .run()
        .await
        .unwrap();
    let urls_dedup: Vec<String> = arts_dedup
        .downloaded()
        .map(|r| r.artifact.url.clone())
        .collect();
    assert_eq!(urls_dedup.len(), 3);

    let arts_extra = Artifacts::with_cache(cache.clone())
        .with_resolution(res2.clone())
        .add_extra_artifacts(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.artifact
                        .extra
                        .get("sig")
                        .cloned()
                        .map(|sig| item.extra(sig))
                })
                .collect()
        })
        .run()
        .await
        .unwrap();
    let mut got_extra: Vec<String> = unique_urls(&arts_extra).into_iter().collect();
    got_extra.sort();
    assert_eq!(
        got_extra,
        vec![
            "https://repo1.maven.org/maven2/com/chuusai/shapeless_2.12/2.3.2/shapeless_2.12-2.3.2.jar",
            "https://repo1.maven.org/maven2/com/chuusai/shapeless_2.12/2.3.2/shapeless_2.12-2.3.2.jar.asc",
            "https://repo1.maven.org/maven2/org/scala-lang/scala-library/2.12.0/scala-library-2.12.0.jar",
            "https://repo1.maven.org/maven2/org/scala-lang/scala-library/2.12.0/scala-library-2.12.0.jar.asc",
            "https://repo1.maven.org/maven2/org/typelevel/macro-compat_2.12/1.1.1/macro-compat_2.12-1.1.1.jar",
            "https://repo1.maven.org/maven2/org/typelevel/macro-compat_2.12/1.1.1/macro-compat_2.12-1.1.1.jar.asc",
        ]
    );

    let arts_transform = Artifacts::with_cache(cache.clone())
        .with_resolution(res2)
        .add_transform_artifacts(|items| {
            items
                .into_iter()
                .flat_map(|item| {
                    let sig = item.artifact.extra.get("sig").cloned().map(|artifact| {
                        let mut copy = item.clone();
                        copy.artifact = artifact;
                        copy
                    });
                    std::iter::once(item).chain(sig)
                })
                .collect()
        })
        .run()
        .await
        .unwrap();
    let mut got_transform: Vec<String> = unique_urls(&arts_transform).into_iter().collect();
    got_transform.sort();
    assert_eq!(got_transform, got_extra);

    let res_order = Resolve::with_cache(cache.clone())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
        .add_dependencies([
            dep_("io.get-coursier:coursier-core_2.12:2.0.0-RC6"),
            dep_("io.get-coursier:coursier_2.12:2.0.0-RC6-16"),
        ])
        .run()
        .await
        .unwrap()
        .into_resolution();
    let ordered_arts = Artifacts::with_cache(cache.clone())
        .with_resolution(res_order)
        .run()
        .await
        .unwrap();
    let ordered_urls: Vec<String> = ordered_arts
        .downloaded()
        .map(|r| r.artifact.url.clone())
        .collect();
    assert_eq!(
        ordered_urls,
        vec![
            "https://repo1.maven.org/maven2/io/get-coursier/coursier-core_2.12/2.0.0-RC6-16/coursier-core_2.12-2.0.0-RC6-16.jar",
            "https://repo1.maven.org/maven2/io/get-coursier/coursier_2.12/2.0.0-RC6-16/coursier_2.12-2.0.0-RC6-16.jar",
            "https://repo1.maven.org/maven2/org/scala-lang/scala-library/2.12.10/scala-library-2.12.10.jar",
            "https://repo1.maven.org/maven2/io/get-coursier/coursier-util_2.12/2.0.0-RC6-16/coursier-util_2.12-2.0.0-RC6-16.jar",
            "https://repo1.maven.org/maven2/org/scala-lang/modules/scala-xml_2.12/1.3.0/scala-xml_2.12-1.3.0.jar",
            "https://repo1.maven.org/maven2/io/get-coursier/coursier-cache_2.12/2.0.0-RC6-16/coursier-cache_2.12-2.0.0-RC6-16.jar",
            "https://repo1.maven.org/maven2/com/github/alexarchambault/argonaut-shapeless_6.2_2.12/1.2.0-M12/argonaut-shapeless_6.2_2.12-1.2.0-M12.jar",
            "https://repo1.maven.org/maven2/io/github/alexarchambault/windows-ansi/windows-ansi/0.0.3/windows-ansi-0.0.3.jar",
            "https://repo1.maven.org/maven2/io/argonaut/argonaut_2.12/6.2.4/argonaut_2.12-6.2.4.jar",
            "https://repo1.maven.org/maven2/com/chuusai/shapeless_2.12/2.3.3/shapeless_2.12-2.3.3.jar",
            "https://repo1.maven.org/maven2/org/fusesource/jansi/jansi/1.18/jansi-1.18.jar",
            "https://repo1.maven.org/maven2/org/scala-lang/scala-reflect/2.12.10/scala-reflect-2.12.10.jar",
            "https://repo1.maven.org/maven2/org/typelevel/macro-compat_2.12/1.1.1/macro-compat_2.12-1.1.1.jar",
        ]
    );

    let res_aws = Resolve::with_cache(cache)
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
        .add_dependencies([dep_("com.amazonaws:aws-java-sdk-s3:1.11.507")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    let mut aws_arts: Vec<_> = Vec::new();
    let mut seen_aws = std::collections::HashSet::new();
    for selected in Artifacts::<MockCache>::resolution_artifacts(
        &res_aws,
        &BTreeSet::new(),
        MainArtifacts::Auto,
        None,
        true,
    ) {
        let art = selected.artifact;
        if seen_aws.insert(art.clone()) {
            aws_arts.push(art);
        }
    }
    let databind = aws_arts
        .iter()
        .find(|a| a.url.ends_with("/jackson-databind-2.6.7.2.jar"))
        .unwrap()
        .clone();
    let mut with_dup = aws_arts;
    with_dup.push(databind.clone());
    let grouped = Artifacts::<MockCache>::group_artifacts(&with_dup);
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped[1].len(), 1);
    assert_eq!(grouped[1][0].url, databind.url);
    assert!(grouped[0].iter().any(|a| a.url == databind.url));
}

#[cfg(feature = "blocking")]
#[test]
fn live_http_file_cache_fetch_other_caches_and_blocking() {
    use common::{TestHttpServer, sha1_hex};
    use rustier::FileCache;
    use std::collections::HashMap;

    let pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>hello</artifactId>
  <version>1.0.0</version>
</project>
"#;
    let jar = b"PK\x03\x04hello-jar-bytes";

    let mut routes = HashMap::new();
    routes.insert(
        "/maven/com/example/hello/1.0.0/hello-1.0.0.pom".to_owned(),
        (200, pom.to_vec()),
    );
    routes.insert(
        "/maven/com/example/hello/1.0.0/hello-1.0.0.pom.sha1".to_owned(),
        (200, sha1_hex(pom).into_bytes()),
    );
    routes.insert(
        "/maven/com/example/hello/1.0.0/hello-1.0.0.jar".to_owned(),
        (200, jar.to_vec()),
    );
    routes.insert(
        "/maven/com/example/hello/1.0.0/hello-1.0.0.jar.sha1".to_owned(),
        (200, sha1_hex(jar).into_bytes()),
    );
    let server = TestHttpServer::start(routes);

    let cache_dir = tempfile::TempDir::new().unwrap();
    let file_cache = FileCache::with_location(cache_dir.path());
    let repo: Arc<dyn rustier::Repository> =
        Arc::new(MavenRepository::new(format!("{}/maven", server.base_url)));

    let res_blocking = Resolve::with_cache(file_cache.clone())
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:hello:1.0.0")])
        .run_blocking()
        .unwrap()
        .into_resolution();
    let artifacts_blocking = Artifacts::with_cache(file_cache.clone())
        .with_resolution(res_blocking)
        .run_blocking()
        .unwrap();
    let artifacts_blocking = artifacts_blocking.into_files();
    assert_eq!(artifacts_blocking.len(), 1);
    assert_eq!(std::fs::read(&artifacts_blocking[0]).unwrap(), jar);

    let files = Fetch::with_cache(file_cache.clone())
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:hello:1.0.0")])
        .run_blocking()
        .unwrap()
        .into_files();
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(&files[0]).unwrap(), jar);

    let primary_blocking = MockCache::new()
        .no_dummy_artifacts()
        .with_forbidden_substring("hello-1.0.0.jar");
    let fallback_cache: Arc<dyn Cache> = Arc::new(file_cache.clone());
    let fallback_files = Fetch::with_cache(file_cache)
        .no_mirrors()
        .with_repositories(vec![repo])
        .with_artifacts_cache(primary_blocking)
        .with_other_artifacts_caches(vec![fallback_cache])
        .add_dependencies([dep_("com.example:hello:1.0.0")])
        .run_blocking()
        .unwrap()
        .into_files();
    assert_eq!(fallback_files.len(), 1);
    assert_eq!(std::fs::read(&fallback_files[0]).unwrap(), jar);

    let _unused: BTreeSet<Type> = BTreeSet::new();
}

#[test]
fn main_artifacts_policy_and_artifacts_getters() {
    assert!(MainArtifacts::Auto.resolve(false));
    assert!(!MainArtifacts::Auto.resolve(true));
    assert!(MainArtifacts::Include.resolve(false));
    assert!(MainArtifacts::Include.resolve(true));
    assert!(!MainArtifacts::Exclude.resolve(false));
    assert!(!MainArtifacts::Exclude.resolve(true));
    assert_eq!(MainArtifacts::default(), MainArtifacts::Auto);

    let no_classifiers = BTreeSet::new();
    let with_sources: BTreeSet<Classifier> = [Classifier::sources()].into_iter().collect();
    assert!(
        Artifacts::<MockCache>::default_types(&no_classifiers, MainArtifacts::Auto)
            .contains(&Type::jar())
    );
    assert!(
        !Artifacts::<MockCache>::default_types(&with_sources, MainArtifacts::Auto)
            .contains(&Type::jar())
    );
    assert!(
        Artifacts::<MockCache>::default_types(&with_sources, MainArtifacts::Include)
            .contains(&Type::jar())
    );
    assert!(
        Artifacts::<MockCache>::default_types(&no_classifiers, MainArtifacts::Exclude).is_empty()
    );

    let cache = MockCache::new();
    let other: Arc<dyn Cache> = Arc::new(MockCache::new());
    let arts = Artifacts::with_cache(cache)
        .add_classifiers([Classifier::sources()])
        .with_main_artifacts(MainArtifacts::Include)
        .add_artifact_types([Type::jar(), Type::source()])
        .with_other_caches(vec![other])
        .with_classpath_order(false);

    assert!(arts.resolutions().is_empty());
    assert!(arts.classifiers().contains(&Classifier::sources()));
    assert_eq!(arts.main_artifacts(), MainArtifacts::Include);
    assert_eq!(arts.artifact_types().expect("types").len(), 2);
    assert_eq!(arts.other_caches().len(), 1);
    assert!(!arts.classpath_order());
    let _ = arts.cache();
}

#[tokio::test]
async fn singular_builder_helpers_on_resolve_artifacts_and_fetch() {
    use rustier::{Dependency, Mirror, Resolve, TreeMirror, parse_repository};

    let dep: Dependency = "com.example:lib:1.0.0".parse().unwrap();
    let repo = parse_repository("https://repo.example/maven").unwrap();
    let mirror = Mirror::Tree(TreeMirror::new(
        "https://mirror.example/maven",
        vec!["https://repo.example/maven".to_owned()],
    ));

    let resolve = Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .no_repositories()
        .add_repository(repo.clone())
        .add_mirror(mirror.clone())
        .add_dependency(dep.clone());
    assert_eq!(resolve.dependencies().len(), 1);
    assert_eq!(resolve.repositories().len(), 1);
    assert_eq!(resolve.mirrors().len(), 1);
    let final_repos = resolve.final_repositories().unwrap();
    assert_eq!(
        final_repos[0].as_maven().unwrap().root_url(),
        "https://mirror.example/maven"
    );

    let arts = Artifacts::with_cache(MockCache::new())
        .add_classifier(Classifier::sources())
        .add_classifier(Classifier::javadoc())
        .add_artifact_type(Type::jar())
        .add_artifact_type(Type::source());
    assert_eq!(arts.classifiers().len(), 2);
    assert_eq!(arts.artifact_types().unwrap().len(), 2);

    let fetch = Fetch::with_cache(MockCache::new())
        .no_mirrors()
        .no_repositories()
        .add_repository(repo)
        .add_mirror(mirror)
        .add_dependency(dep)
        .add_classifier(Classifier::sources())
        .add_artifact_type(Type::source());
    assert_eq!(fetch.dependencies().len(), 1);
    assert_eq!(fetch.repositories().len(), 1);
    assert_eq!(fetch.mirrors().len(), 1);
    assert!(fetch.classifiers().contains(&Classifier::sources()));
    assert!(
        fetch
            .artifacts_builder()
            .artifact_types()
            .unwrap()
            .contains(&Type::source())
    );
}
