use std::fs;
use std::sync::Arc;

use rustier::{FileCache, MavenRepository, Repository, Resolution, Resolve, VersionConstraint};
use tempfile::TempDir;
use url::Url;

fn repository(root_body: &str) -> (TempDir, Resolve) {
    let dir = TempDir::new().unwrap();
    for (name, version, body) in [
        ("root", "1", root_body),
        ("child", "1", ""),
        ("child", "2", ""),
    ] {
        let path = dir.path().join(format!("demo/{name}/{version}"));
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join(format!("{name}-{version}.pom")),
            format!(
                "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>
                <artifactId>{name}</artifactId><version>{version}</version>{body}</project>"
            ),
        )
        .unwrap();
    }
    let url = Url::from_directory_path(dir.path()).unwrap();
    let repo = Arc::new(MavenRepository::new(url.as_str())) as Arc<dyn Repository>;
    let resolve = Resolve::with_cache(FileCache::with_location(dir.path().join("cache")))
        .with_repositories([repo])
        .add_dependency("demo:root:1".parse().unwrap());
    (dir, resolve)
}

fn child(version: &str, optional: bool) -> String {
    format!(
        "<dependencies><dependency><groupId>demo</groupId><artifactId>child</artifactId>
        <version>{version}</version><optional>{optional}</optional></dependency></dependencies>"
    )
}

#[allow(deprecated)] // Exercise the seed API while it remains available.
async fn compare_with_cold(request: &Resolve, seed: &Resolution) {
    let cold = request.run().await.unwrap();
    let seeded = request
        .clone()
        .with_initial_resolution(Some(seed.clone()))
        .run()
        .await
        .unwrap();
    assert_eq!(seeded.retained_versions(), cold.retained_versions());
    assert_eq!(
        seeded.dependency_artifacts(None, true),
        cold.dependency_artifacts(None, true)
    );
    for dep in cold.ordered_dependencies(true) {
        assert_eq!(
            seeded.dependencies_of(&dep, false, false, false).unwrap(),
            cold.dependencies_of(&dep, false, false, false).unwrap()
        );
    }
    assert_eq!(seeded.errors(), cold.errors());
}

async fn compare_both_ways(a: &Resolve, b: &Resolve) {
    let first = a.run().await.unwrap();
    let second = b.run().await.unwrap();
    assert_ne!(first.retained_versions(), second.retained_versions());
    compare_with_cold(b, &first).await;
    compare_with_cold(a, &second).await;
}

#[tokio::test]
async fn changed_filters_and_mappings_recompute_edges() {
    let (_dir, root) = repository(&child("1", true));
    let keep = root
        .clone()
        .map_resolution_params(|p| p.with_keep_optional_dependencies(true));
    compare_both_ways(&root, &keep).await;
    let mapped = keep
        .clone()
        .with_map_dependencies(|d| d.with_version_constraint(VersionConstraint::new("2")));
    compare_both_ways(&keep, &mapped).await;
}

#[tokio::test]
async fn processed_projects_are_specific_to_properties_profiles_and_repository() {
    let body = format!(
        "<properties><v>1</v></properties><profiles><profile><id>extra</id>{}</profile></profiles>",
        child("${v}", false)
    );
    let (_dir, root) = repository(&body);
    let active = root
        .clone()
        .map_resolution_params(|p| p.add_profiles(["extra".into()]));
    compare_both_ways(&root, &active).await;
    let forced = active
        .clone()
        .map_resolution_params(|p| p.add_forced_properties([("v".into(), "2".into())]));
    compare_both_ways(&active, &forced).await;
    let (_other_dir, other) = repository(&child("2", false));
    compare_both_ways(&root, &other).await;
}

#[tokio::test]
#[allow(deprecated)]
async fn errors_follow_the_current_roots() {
    let (_dir, valid) = repository("");
    let missing = valid
        .clone()
        .add_dependency("demo:missing:1".parse().unwrap());
    let error = missing.run().await.unwrap_err();
    compare_with_cold(&valid, error.resolution()).await;

    let still_missing = missing
        .with_initial_resolution(Some(error.resolution().clone()))
        .run()
        .await
        .unwrap_err();
    assert_eq!(
        still_missing.resolution().errors(),
        error.resolution().errors()
    );
}

#[test]
#[allow(deprecated)]
fn absent_overrides_revert_to_defaults() {
    let request = Resolve::new();
    let seed = request
        .clone()
        .map_resolution_params(|p| {
            p.with_keep_provided_dependencies(true)
                .with_force_dep_mgmt_versions(true)
                .with_enable_dependency_overrides(false)
        })
        .initial_resolution();
    assert!(
        seed.keep_provided_dependencies
            && seed.force_dep_mgmt_versions
            && !seed.enable_dependency_overrides
    );
    let cold = request.initial_resolution();
    assert_eq!(
        Resolve::<FileCache>::build_initial_resolution(
            vec![],
            request.resolution_params(),
            Some(seed.clone()),
            None,
            vec![],
        ),
        cold
    );
    assert_eq!(
        request
            .with_initial_resolution(Some(seed))
            .initial_resolution(),
        cold
    );
}

#[tokio::test]
async fn warming_a_clone_does_not_change_the_original() {
    let (_dir, root) = repository(&child("1", true));
    let original = root.run().await.unwrap().clear_final_dependencies_cache();
    let mut clone = original.clone();
    clone.filter = Some(Arc::new(|_| true));
    let dep = &original.root_dependencies[0];
    assert_eq!(
        clone
            .dependencies_of(dep, false, false, false)
            .unwrap()
            .len(),
        1
    );
    assert!(
        original
            .dependencies_of(dep, false, false, false)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn reconfiguring_a_completed_clone_invalidates_memoized_edges() {
    let (_dir, root) = repository(&child("1", false));
    let original = root.run().await.unwrap();
    let dep = &original.ordered_dependencies(true)[0];
    let edges = |res: &Resolution| res.dependencies_of(dep, false, false, false).unwrap();
    assert_eq!(edges(&original).len(), 1);

    let filtered = original.clone().with_filter(Some(Arc::new(|_| false)));
    assert!(edges(&filtered).is_empty());
    let mapped = original.clone().with_map_dependencies(Some(Arc::new(|dep| {
        dep.with_version_constraint(VersionConstraint::new("2"))
    })));
    assert_eq!(edges(&mapped)[0].version_constraint.as_str(), "2");
    assert_eq!(edges(&original)[0].version_constraint.as_str(), "1");
}
