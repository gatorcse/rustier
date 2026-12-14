use std::fs;
use std::sync::Arc;

use rustier::core::ResolutionProcess;
use rustier::{FileCache, MavenRepository, Repository, Resolution, Resolve, VersionConstraint};
use tempfile::TempDir;
use url::Url;

fn repository(root_body: &str) -> (TempDir, Resolve) {
    let dir = TempDir::new().unwrap();
    for (name, version, body) in [
        ("root", "1", root_body),
        ("child", "1", ""),
        ("child", "2", ""),
        ("other", "2", ""),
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
    let cold = request.run().await.unwrap().into_resolution();
    let seeded = request
        .clone()
        .with_initial_resolution(Some(seed.clone()))
        .run()
        .await
        .unwrap()
        .into_resolution();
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
    let first = a.run().await.unwrap().into_resolution();
    let second = b.run().await.unwrap().into_resolution();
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
        seed.inputs().keep_provided_dependencies()
            && seed.inputs().force_dep_mgmt_versions()
            && !seed.inputs().enable_dependency_overrides()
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
    let original = root.run().await.unwrap().into_resolution();
    let clone_inputs = original
        .inputs()
        .clone()
        .with_filter(Some(Arc::new(|_| true)));
    let clone = solve_inputs(&root, clone_inputs).await;
    let dep = &original.root_dependencies()[0];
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
    let original = root.run().await.unwrap().into_resolution();
    let dep = &original.ordered_dependencies(true)[0];
    let edges = |res: &Resolution| res.dependencies_of(dep, false, false, false).unwrap();
    assert_eq!(edges(&original).len(), 1);

    let filtered = original
        .inputs()
        .clone()
        .with_filter(Some(Arc::new(|_| false)));
    assert!(edges(&solve_inputs(&root, filtered).await).is_empty());
    let mapped = original
        .inputs()
        .clone()
        .with_map_dependencies(Some(Arc::new(|dep| {
            dep.with_version_constraint(VersionConstraint::new("2"))
        })));
    let mapped = solve_inputs(&root, mapped).await;
    assert_eq!(edges(&mapped)[0].version_constraint.as_str(), "2");
    assert_eq!(edges(&original)[0].version_constraint.as_str(), "1");
}

async fn solve_inputs(root: &Resolve, inputs: rustier::ResolutionInputs) -> Resolution {
    ResolutionProcess::new(inputs)
        .run_async(
            |batch| {
                ResolutionProcess::fetch_from_repositories(root.repositories(), root.cache(), batch)
            },
            rustier::core::DEFAULT_MAX_ITERATIONS,
        )
        .await
}

#[tokio::test]
async fn alignment_prevents_incompatible_rule_retries() {
    let (_dir, root) = repository(&child("1", false));
    let child: rustier::Dependency = "demo:child:1".parse().unwrap();
    let request = root.add_dependency("demo:child:2".parse().unwrap());
    let resolved = solve_inputs(&request, request.inputs()).await;
    let root = request.final_dependencies()[0].clone();
    let view = resolved.subset(&[root.clone(), child.clone()]).unwrap();
    assert!(view.force_versions().is_empty());
    let same = rustier::SameVersion::from_modules([root.module, child.module]);
    let conflict = same.check(&view).unwrap();
    assert!(matches!(
        *same.try_resolve(&view, &conflict).unwrap_err(),
        rustier::UnsatisfiableRule::CantForceSameVersion { .. }
    ));
    let dont_bump = rustier::DontBumpRootDependencies::default();
    let conflict = dont_bump.check(&view).unwrap();
    assert!(matches!(
        *dont_bump.try_resolve(&view, &conflict).unwrap_err(),
        rustier::UnsatisfiableRule::CantForceRootDependencyVersions { .. }
    ));
}

#[tokio::test]
async fn concurrent_jdk_and_os_profiles_are_request_local() {
    let profile = format!(
        "<profiles><profile><id>native</id>
        <activation><jdk>[9,)</jdk><os><name>linux</name><arch>amd64</arch></os></activation>
        {}</profile></profiles>",
        child("1", false)
    );
    let (_dir, request) = repository(&profile);
    let target = |os, jdk| {
        request.clone().map_resolution_params(|p| {
            p.with_os_info(rustier::os_info_for(os, "x86_64"))
                .with_jdk_version(rustier::Version::new(jdk))
        })
    };
    let linux = target("linux", "17");
    let older = target("linux", "8");
    let mac = target("macos", "17");
    let failing = linux
        .clone()
        .add_dependency("demo:missing:1".parse().unwrap());

    let cold = linux.run().await.unwrap().into_resolution();
    assert_eq!(cold.retained_versions().len(), 2);
    let (a, b, c, err) = tokio::join!(linux.run(), older.run(), mac.run(), failing.run());
    let (a, b, c) = (
        a.unwrap().into_resolution(),
        b.unwrap().into_resolution(),
        c.unwrap().into_resolution(),
    );
    assert_eq!(
        a.dependency_artifacts(None, true),
        cold.dependency_artifacts(None, true)
    );
    assert_eq!(b.retained_versions().len(), 1);
    assert_eq!(c.retained_versions().len(), 1);
    assert!(err.is_err());
    assert_eq!(b.inputs().jdk_version().unwrap().as_str(), "8");
    assert_eq!(
        c.inputs().os_info(),
        &rustier::os_info_for("macos", "x86_64")
    );
    assert_eq!(linux.run().await.unwrap().into_resolution(), cold);
}

#[tokio::test]
async fn independent_classpaths_only_align_on_explicit_subset() {
    let (_dir, compile) = repository(&child("1", false));
    let added: rustier::Dependency = "demo:child:2".parse().unwrap();
    let test = compile.clone().add_dependency(added.clone());
    let first = compile.run().await.unwrap().into_resolution();
    let (compile_res, test_res) = tokio::join!(compile.run(), test.run());
    let compile_res = compile_res.unwrap().into_resolution();
    let test_res = test_res.unwrap().into_resolution();
    assert_eq!(compile_res, first);
    assert_eq!(compile_res.retained_versions()[&added.module].as_str(), "1");
    assert_eq!(test_res.retained_versions()[&added.module].as_str(), "2");
    assert_eq!(
        test_res.inputs().root_dependencies(),
        test.final_dependencies()
    );
    let aligned = test_res.subset(compile_res.root_dependencies()).unwrap();
    assert_eq!(aligned.retained_versions()[&added.module].as_str(), "2");
    assert!(aligned.inputs().force_versions().is_empty());
    assert_eq!(
        aligned.inputs().root_dependencies(),
        test.final_dependencies()
    );
    assert_eq!(aligned.root_dependencies().len(), 1);
    let retry = ResolutionProcess::retry(&aligned, []);
    assert_eq!(
        retry.current().root_dependencies(),
        aligned.root_dependencies()
    );
    assert_eq!(retry.current().force_versions(), aligned.force_versions());
    let fresh = solve_inputs(&test, aligned.inputs().clone()).await;
    assert_eq!(fresh, test_res);
    assert_eq!(compile.run().await.unwrap().into_resolution(), first);
}

#[tokio::test]
async fn rule_retries_preserve_original_inputs_and_isolate_derived_forces() {
    let (_dir, root) = repository(&child("1", false));
    let higher: rustier::Dependency = "demo:other:2".parse().unwrap();
    let child: rustier::Dependency = "demo:child:1".parse().unwrap();
    let explicit = root.final_dependencies()[0].module_version_constraint();
    let request = root
        .add_dependency(higher.clone())
        .map_resolution_params(|p| {
            p.add_force_version([explicit.clone()]).add_rule(
                rustier::Rule::SameVersion(rustier::SameVersion::from_modules([
                    child.module.clone(),
                    higher.module.clone(),
                ])),
                rustier::RuleResolution::TryResolve,
            )
        });

    let result = request.run().await.unwrap().into_resolution();
    assert_eq!(result.inputs().force_versions(), &[explicit.clone()].into());
    assert_eq!(result.force_versions()[&explicit.0], explicit.1);
    assert_eq!(result.retained_versions()[&child.module].as_str(), "2");
    assert_eq!(result.force_versions()[&child.module].as_str(), "2");
    assert!(
        !result
            .project_cache()
            .contains_key(&child.module_version_constraint())
    );

    let retry = ResolutionProcess::retry(&result, []);
    assert_eq!(retry.current().force_versions(), result.force_versions());
    assert!(retry.current().project_cache().is_empty());
    assert!(!retry.missing().is_empty());
    let plain = solve_inputs(&request, result.inputs().clone()).await;
    assert_eq!(plain.retained_versions()[&child.module].as_str(), "1");
    assert_eq!(plain.force_versions(), result.inputs().force_versions());
}
