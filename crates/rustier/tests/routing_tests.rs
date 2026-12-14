use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use rustier::{
    Artifact, Artifacts, Cache, Classifier, Fetch, FetchError, MainArtifacts, MavenMirror,
    MavenRepository, Mirror, Repository, Resolve, Resolver, Versions,
    cache::ArtifactError,
    core::{ArtifactFetch, Authentication, BoxFuture, RepositoryError},
    routing::{Attempt, Lookup, RepositoryRouting, Selection, SourceId, source_for},
};

#[derive(Clone, Default)]
struct Memory {
    data: HashMap<String, String>,
    requests: Arc<Mutex<Vec<(usize, String)>>>,
    passes: usize,
}

impl Memory {
    fn put(&mut self, path: &str, body: &str) {
        self.data.insert(format!("https://{path}"), body.to_owned());
    }

    fn pom(&mut self, host: &str, name: &str, body: &str) {
        self.put(&format!("{host}/org/{name}/1/{name}-1.pom"),
        &format!("<project><modelVersion>4.0.0</modelVersion><groupId>org</groupId><artifactId>{name}</artifactId><version>1</version>{body}</project>"));
    }
}

impl ArtifactFetch for Memory {
    fn fetch_passes(&self) -> usize {
        self.passes.max(1)
    }
    fn fetch_pass<'a>(
        &'a self,
        pass: usize,
        artifact: Artifact,
    ) -> BoxFuture<'a, Result<String, RepositoryError>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            self.requests
                .lock()
                .unwrap()
                .push((pass, artifact.url.clone()));
            if pass + 1 < self.fetch_passes() {
                return Err(RepositoryError::NotFound("cold".into()));
            }
            self.data
                .get(&artifact.url)
                .cloned()
                .ok_or(RepositoryError::NotFound(artifact.url))
        })
    }
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        self.fetch_pass(self.fetch_passes() - 1, artifact)
    }
}

impl Cache for Memory {
    fn file<'a>(&'a self, artifact: &'a Artifact) -> BoxFuture<'a, Result<PathBuf, ArtifactError>> {
        Box::pin(async move {
            self.requests
                .lock()
                .unwrap()
                .push((0, artifact.url.clone()));
            if artifact.url.contains("missing") {
                return Err(ArtifactError::Forbidden {
                    file: artifact.url.clone(),
                });
            }
            Ok(PathBuf::from(&artifact.url))
        })
    }
}

fn named(id: &str) -> (SourceId, Arc<dyn Repository>) {
    (
        SourceId::new(id),
        Arc::new(MavenRepository::new(format!("https://{id}"))),
    )
}

fn only(id: &str) -> Selection {
    Selection::only([SourceId::new(id)])
}

fn mirror() -> Mirror {
    Mirror::Maven(MavenMirror::new(
        "https://shared",
        ["https://a", "https://b"],
    ))
}

fn observe(routes: RepositoryRouting) -> (RepositoryRouting, Arc<Mutex<Vec<Attempt>>>) {
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let log = attempts.clone();
    (
        routes.with_observer(move |attempt| log.lock().unwrap().push(attempt)),
        attempts,
    )
}

#[test]
fn invalid_ids_are_rejected() {
    assert!(RepositoryRouting::new([named("a"), named("a")]).is_err());
    assert!(RepositoryRouting::new([named(" ")]).is_err());
}

#[tokio::test]
async fn each_project_uses_its_own_route_before_any_io() {
    let mut cache = Memory::default();
    cache.pom("roots","app",r#"
        <parent><groupId>org</groupId><artifactId>parent</artifactId><version>1</version></parent>
        <dependencyManagement><dependencies><dependency>
          <groupId>org</groupId><artifactId>bom</artifactId><version>1</version>
          <type>pom</type><scope>import</scope>
        </dependency></dependencies></dependencyManagement>
        <dependencies><dependency><groupId>org</groupId><artifactId>child</artifactId></dependency></dependencies>
    "#);
    cache.pom("parents", "parent", "<packaging>pom</packaging>");
    cache.pom(
        "platforms",
        "bom",
        r#"<packaging>pom</packaging><dependencyManagement><dependencies><dependency>
        <groupId>org</groupId><artifactId>child</artifactId><version>1</version>
    </dependency></dependencies></dependencyManagement>"#,
    );
    cache.pom("libraries", "child", "");
    let routes =
        RepositoryRouting::new(["unused", "roots", "parents", "platforms", "libraries"].map(named))
            .unwrap()
            .with_selector(|module, _| {
                only(match module.name.as_str() {
                    "app" => "roots",
                    "parent" => "parents",
                    "bom" => "platforms",
                    "child" => "libraries",
                    _ => unreachable!(),
                })
            });
    let graph = Resolve::with_cache(cache.clone())
        .with_routing(routes)
        .add_dependency("org:app:1".parse().unwrap())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(graph.retained_versions().len(), 2);
    let requests = cache.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests.iter().all(|(_, url)| cache.data.contains_key(url)));
}

#[tokio::test]
async fn concurrent_policies_retain_only_eligible_aliases_and_ignore_ineligible_hints() {
    let mut cache = Memory::default();
    cache.pom("shared", "app", "");
    let routes = RepositoryRouting::new([named("a"), named("b")]).unwrap();
    let resolver = Resolver::with_cache(cache.clone()).with_mirrors([
        mirror(),
        Mirror::Maven(MavenMirror::new("https://ignored", ["*"])),
    ]);
    let base = resolver.resolve(["org:app:1".parse().unwrap()]);
    let first = base.clone().with_routing(
        routes
            .clone()
            .with_selector(|_, _| only("b").with_hint(SourceId::new("a"))),
    );
    let second = base
        .clone()
        .with_routing(routes.with_selector(|_, _| Selection::all().with_hint(SourceId::new("b"))));
    let (a, b) = tokio::join!(first.run(), second.run());
    let dep = &base.dependencies()[0];
    let a = a.unwrap().into_resolution();
    let b = b.unwrap().into_resolution();
    let origin = source_for(&a, dep).unwrap();
    assert_eq!(origin.id.as_str(), "b");
    assert_eq!(origin.aliases, [SourceId::new("b")]);
    let origin = source_for(&b, dep).unwrap();
    assert_eq!(origin.id.as_str(), "b");
    assert_eq!(origin.aliases, [SourceId::new("a"), SourceId::new("b")]);
    assert_eq!(cache.requests.lock().unwrap().len(), 2);
    assert!(base.routing().is_none());
}

#[tokio::test]
async fn versions_return_partial_success_for_distinct_access_contexts() {
    let mut cache = Memory::default();
    cache.put(
        "shared/org/app/maven-metadata.xml",
        "<metadata><groupId>org</groupId><artifactId>app</artifactId><versioning><latest>1</latest><release>1</release><versions><version>1</version></versions></versioning></metadata>",
    );
    let auth = |id| -> (SourceId, Arc<dyn Repository>) {
        (
            SourceId::new(id),
            Arc::new(
                MavenRepository::new("https://shared")
                    .with_authentication(Some(Authentication::from_user_pass("test", id))),
            ),
        )
    };
    let (routes, attempts) = observe(
        RepositoryRouting::new([named("missing"), auth("a"), auth("b"), named("excluded")])
            .unwrap()
            .with_selector(|_, lookup| {
                assert!(matches!(lookup, Lookup::Versions));
                Selection::only(["b", "missing", "a"].map(SourceId::new))
            }),
    );
    let result = Versions::with_cache(cache.clone())
        .with_routing(routes)
        .with_module("org:app".parse().unwrap())
        .run()
        .await
        .unwrap();
    assert_eq!(result.results().len(), 3);
    let winner = &result.results()[0].repository;
    assert!(winner.as_maven().is_some());
    assert!(winner.source_key().is_some());
    assert_eq!(result.versions().unwrap().available.len(), 1);
    assert_eq!(
        cache
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, url)| url.starts_with("https://shared"))
            .count(),
        2
    );
    assert!(
        !cache
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(_, url)| url.starts_with("https://excluded"))
    );
    let attempts = attempts.lock().unwrap();
    assert_eq!(attempts.len(), 3);
    assert!(attempts.iter().any(|a|matches!(a,Attempt::Versions{source,result:Err(RepositoryError::NotFound(_)),..} if source.id.as_str()=="missing")));
}

#[tokio::test]
async fn passes_preserve_order_and_alias_attribution_for_classifiers() {
    let mut cache = Memory {
        passes: 2,
        ..Memory::default()
    };
    cache.pom("shared", "app", "");
    let (routes, attempts) = observe(
        RepositoryRouting::new(["a", "b", "other", "docs", "missing"].map(named))
            .unwrap()
            .with_selector(|_, lookup| match lookup {
                Lookup::Project(_) => Selection::only(["other", "b", "a"].map(SourceId::new)),
                Lookup::Publication { publication, .. }
                    if publication.classifier.as_str() == "sources" =>
                {
                    only("docs")
                }
                Lookup::Publication { publication, .. }
                    if publication.classifier.as_str() == "missing" =>
                {
                    only("missing")
                }
                _ => Selection::all(),
            }),
    );
    let resolve = Resolve::with_cache(cache.clone())
        .with_mirrors([mirror()])
        .with_routing(routes)
        .add_dependency("org:app:1".parse().unwrap());
    let artifacts = Artifacts::with_cache(cache.clone())
        .with_main_artifacts(MainArtifacts::Include)
        .add_classifiers([Classifier::sources(), Classifier::new("missing")])
        .all_artifact_types();
    let result = Fetch::from_parts(resolve, artifacts).run().await.unwrap();
    assert_eq!(result.into_files().len(), 2);
    let attempts = attempts.lock().unwrap();
    let metadata: Vec<_> = attempts
        .iter()
        .filter_map(|a| match a {
            Attempt::Project {
                pass,
                source,
                result,
                ..
            } => Some((pass.unwrap(), source.id.as_str(), result.is_ok())),
            _ => None,
        })
        .collect();
    assert_eq!(
        metadata,
        [
            (0, "other", false),
            (0, "b", false),
            (1, "other", false),
            (1, "b", true)
        ]
    );
    assert!(attempts.iter().any(|a|matches!(a,Attempt::Publication{source,result:Ok(()),..} if source.id.as_str()=="b" && source.aliases.len()==2)));
    assert!(attempts.iter().any(
        |a| matches!(a,Attempt::Publication{source,result:Ok(()),..} if source.id.as_str()=="docs")
    ));
    assert!(attempts.iter().any(|a|matches!(a,Attempt::Publication{source,result:Err(ArtifactError::Forbidden{..}),..} if source.id.as_str()=="missing")));
    assert!(
        cache
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(_, url)| url == "https://docs/org/app/1/app-1-sources.jar")
    );
}

#[tokio::test]
async fn deny_publication_without_contacting_the_origin() {
    let mut cache = Memory::default();
    cache.pom("a", "app", "<packaging>jar</packaging>");
    let routes = RepositoryRouting::new([named("a")])
        .unwrap()
        .with_selector(|_, lookup| match lookup {
            Lookup::Publication { .. } => Selection::only([]),
            _ => Selection::all(),
        });
    let graph = Resolve::with_cache(cache.clone())
        .with_routing(routes)
        .add_dependency("org:app:1".parse().unwrap())
        .run()
        .await
        .unwrap()
        .into_resolution();
    let artifacts = Artifacts::with_cache(cache.clone()).with_resolution(graph);
    let result = artifacts
        .add_transform_artifacts(|_| panic!("denied publication reached a transform"))
        .run()
        .await;
    assert!(matches!(result, Err(FetchError::NoEligibleSource { .. })));
    assert_eq!(cache.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn snapshot_metadata_and_timestamped_publications_follow_the_selected_repository() {
    let mut cache = Memory::default();
    cache.put("b/org/app/1-SNAPSHOT/maven-metadata.xml", r#"<metadata><groupId>org</groupId><artifactId>app</artifactId><version>1-SNAPSHOT</version>
        <versioning><snapshot><timestamp>20261101.123456</timestamp><buildNumber>1</buildNumber></snapshot>
        <snapshotVersions><snapshotVersion><extension>jar</extension><value>1-20261101.123456-1</value></snapshotVersion></snapshotVersions>
        </versioning></metadata>"#);
    cache.put("b/org/app/1-SNAPSHOT/app-1-20261101.123456-1.pom",
        "<project><groupId>org</groupId><artifactId>app</artifactId><version>1-SNAPSHOT</version></project>");
    let routes = RepositoryRouting::new([named("a"), named("b")])
        .unwrap()
        .with_selector(|_, _| only("b"));
    let resolve = Resolve::with_cache(cache.clone())
        .with_routing(routes)
        .add_dependency("org:app:1-SNAPSHOT".parse().unwrap());
    Fetch::from_parts(resolve, Artifacts::with_cache(cache.clone()))
        .run()
        .await
        .unwrap();
    let requests = cache.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|(_, url)| url.starts_with("https://b/"))
    );
    assert!(
        requests
            .iter()
            .any(|(_, url)| url.ends_with("app-1-20261101.123456-1.jar"))
    );
}

#[tokio::test]
async fn debug_fetch_can_opt_in_to_central_without_changing_workspace_routes() {
    let mut cache = Memory::default();
    cache.pom("workspace", "app", "");
    cache.pom("repo1.maven.org/maven2", "debug", "");
    let dep: rustier::Dependency = "org:app:1".parse().unwrap();
    let resolver = Resolver::with_cache(cache.clone())
        .with_routing(RepositoryRouting::new([named("workspace")]).unwrap())
        .no_repositories();
    let workspace = resolver.resolve([dep.clone()]);
    let debug = resolver
        .fetch(["org:debug:1".parse().unwrap()])
        .map_resolve(|r| {
            r.without_routing()
                .add_repository(MavenRepository::central())
        });
    let (graph, files) = tokio::join!(workspace.run(), debug.run());
    let graph = graph.unwrap().into_resolution();
    assert_eq!(source_for(&graph, &dep).unwrap().id.as_str(), "workspace");
    assert_eq!(files.unwrap().file_paths().count(), 1);
    assert_eq!(
        resolver
            .resolve([dep.clone()])
            .run()
            .await
            .unwrap()
            .into_resolution(),
        graph
    );
    assert!(resolver.versions(dep.module).routing().is_some());
    assert_eq!(resolver.final_repositories().unwrap().len(), 1);
    assert!(resolver.repositories().is_empty());
    let requests = cache.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        requests
            .iter()
            .all(|(_, url)| url.contains("workspace/org/app/")
                || url.contains("repo1.maven.org/maven2/org/debug/"))
    );
}

#[tokio::test]
async fn optional_denials_and_artifact_transforms_preserve_publication_outcomes() {
    let mut cache = Memory::default();
    cache.pom("a", "app", "");
    let (routes, attempts) = observe(RepositoryRouting::new([named("a")]).unwrap().with_selector(
        |_, lookup| match lookup {
            Lookup::Publication { publication, .. } if !publication.classifier.is_empty() => {
                Selection::only([])
            }
            _ => Selection::all(),
        },
    ));
    let result = Fetch::with_cache(cache.clone())
        .with_routing(routes)
        .add_dependency("org:app:1".parse().unwrap())
        .map_artifacts(|a| {
            a.with_main_artifacts(MainArtifacts::Include)
                .add_classifier(Classifier::sources())
                .all_artifact_types()
                .add_transform_artifacts(|mut items| {
                    assert_eq!(items.len(), 1, "denied classifier must not reach transform");
                    items.push(items[0].clone());
                    for item in &mut items {
                        item.artifact.changing = true;
                    }
                    items
                })
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(result.len(), 1);
    assert_eq!(cache.requests.lock().unwrap().len(), 2);
    assert_eq!(
        attempts
            .lock()
            .unwrap()
            .iter()
            .filter(|a| matches!(a,
        Attempt::Publication{publication,result: Ok(()),..} if publication.classifier.is_empty()))
            .count(),
        1
    );
}

#[tokio::test]
async fn latest_integration_does_not_invent_a_cache_pass() {
    let mut cache = Memory {
        passes: 2,
        ..Memory::default()
    };
    cache.pom("a", "app", "");
    cache.put("a/org/app/maven-metadata.xml", "<metadata><groupId>org</groupId><artifactId>app</artifactId><versioning><latest>1</latest><versions><version>1</version></versions></versioning></metadata>");
    let (routes, attempts) = observe(RepositoryRouting::new([named("a")]).unwrap());
    Resolve::with_cache(cache)
        .with_routing(routes)
        .add_dependency("org:app:latest.integration".parse().unwrap())
        .run()
        .await
        .unwrap();
    let attempts = attempts.lock().unwrap();
    assert!(attempts.iter().any(|a| matches!(
        a,
        Attempt::Versions {
            pass: None,
            result: Ok(_),
            ..
        }
    )));
    assert!(attempts.iter().any(|a| matches!(
        a,
        Attempt::Project {
            pass: Some(1),
            result: Ok(_),
            ..
        }
    )));
}

#[tokio::test]
async fn denied_metadata_reports_the_policy_without_io() {
    let cache = Memory::default();
    let routes = RepositoryRouting::new([named("a")])
        .unwrap()
        .with_selector(|_, _| Selection::only([]));
    let resolver = Resolver::with_cache(cache.clone()).with_routing(routes);
    let dep: rustier::Dependency = "org:app:1".parse().unwrap();
    let err = resolver.resolve([dep.clone()]).run().await.unwrap_err();
    assert!(err.to_string().contains("routing policy"), "{err}");
    let versions = resolver.versions(dep.module).run().await.unwrap_err();
    assert!(
        versions.to_string().contains("routing policy"),
        "{versions}"
    );
    assert!(cache.requests.lock().unwrap().is_empty());
}
