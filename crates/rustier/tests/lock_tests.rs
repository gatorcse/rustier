#![cfg(feature = "lock")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustier::{
    Configuration, ConstraintReconciliation, Dependency, ModuleName, Organization, Project,
    Repository, Resolution, ResolutionInputs, Version, VersionConstraint,
    core::{
        ActivationOs, ResolutionProcess, Satisfaction, SelectionSource, SyncArtifactFetch,
        TestRepository, maven::default_configurations,
    },
    lock::{LockError, LockedResolution, ManagementOrigin},
};

fn dep(name: &str, version: &str) -> Dependency {
    Dependency::new(
        format!("org:{name}").parse().unwrap(),
        VersionConstraint::new(version),
    )
}

fn project(name: &str, version: &str, children: Vec<Dependency>) -> Project {
    let mut p = Project::new(dep(name, version).module, Version::new(version));
    p.configurations = default_configurations();
    p.dependencies = children
        .into_iter()
        .map(|d| (Configuration::empty(), d))
        .collect();
    p
}

async fn solve(inputs: ResolutionInputs, projects: Vec<Project>) -> Resolution {
    let repo: Arc<dyn Repository> = Arc::new(TestRepository::new(
        projects
            .into_iter()
            .map(|p| {
                (
                    (
                        p.module.clone(),
                        VersionConstraint::from_version(p.version.clone()),
                    ),
                    p,
                )
            })
            .collect(),
    ));
    let fetch = SyncArtifactFetch(|_| panic!("unexpected download"));
    let repos = [repo];
    ResolutionProcess::new(inputs)
        .run_async(
            |batch| ResolutionProcess::fetch_from_repositories(&repos, &fetch, batch),
            100,
        )
        .await
}

fn capture(res: &Resolution) -> LockedResolution {
    let locked = LockedResolution::capture(res).unwrap();
    #[cfg(feature = "serde")]
    {
        let bytes = serde_json::to_vec(&locked).unwrap();
        let decoded: LockedResolution = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(locked, decoded);
        assert_eq!(bytes, serde_json::to_vec(&decoded).unwrap());
    }
    locked
}

#[tokio::test]
async fn bom_requests_evictions_and_aligned_views_keep_distinct_evidence() {
    let mut platform = project("platform", "1", vec![]);
    platform
        .dependency_management
        .push((Configuration::empty(), dep("x", "1")));
    let projects = vec![
        platform,
        project("x", "1", vec![]),
        project("x", "2", vec![]),
    ];
    let roots = vec![dep("x", ""), dep("x", "")];
    let inputs = ResolutionInputs::new()
        .with_root_dependencies(roots.clone())
        .with_boms(vec![dep("platform", "1").to_bom_dependency()])
        .with_jdk_version(Some(Version::new("17")))
        .with_os_info(ActivationOs {
            name: Some("Linux".into()),
            ..Default::default()
        });
    let compile = capture(&solve(inputs.clone(), projects.clone()).await);
    assert_eq!(compile.environment().os.name.as_deref(), Some("Linux"));
    assert_eq!(compile.environment().jdk.as_deref(), Some("17"));
    assert_eq!(compile.selections()[0].version, "1");
    let mut test_roots = roots.clone();
    test_roots.push(dep("x", "2"));
    let result = solve(inputs.with_root_dependencies(test_roots), projects).await;
    let test = capture(&result);
    assert_eq!(test.selections()[0].version, "2");
    assert_eq!(test.roots().len(), 3);
    assert_eq!(test.roots()[0], test.roots()[1]);
    assert_eq!(test.roots()[0].target, test.roots()[2].target);
    let requested = &test.roots()[0];
    assert_eq!(requested.declared_version, "");
    assert_eq!(requested.requested_version, "1");
    assert_eq!(requested.satisfaction, Satisfaction::Unsatisfied);
    let managed = requested.management.as_ref().unwrap();
    assert!(
        matches!(&managed.origin,ManagementOrigin::GlobalBom(bom) if bom.module.name=="platform")
    );
    assert!(test.roots()[2].management.is_none());
    let view = capture(&result.subset(&roots).unwrap());
    assert_eq!(view.roots(), &test.roots()[..2]);
    assert_eq!(view.selections()[0].source, SelectionSource::Alignment);
}

#[tokio::test]
async fn context_ids_preserve_cycles_exclusions_and_intransitive_paths() {
    let x = dep("x", "1");
    let y = dep("y", "1");
    let roots = vec![
        x.clone()
            .add_exclusion(Organization::new("org"), ModuleName::new("y")),
        x.clone(),
        x.clone().with_transitive(false),
    ];
    let graph = capture(
        &solve(
            ResolutionInputs::new().with_root_dependencies(roots),
            vec![project("x", "1", vec![y]), project("y", "1", vec![x])],
        )
        .await,
    );
    let context = |i: usize| &graph.nodes()[graph.roots()[i].target.0];
    assert_eq!(context(0).exclusions[0].name, "y");
    assert!(context(0).children.is_empty());
    assert!(!context(2).transitive);
    assert!(context(2).children.is_empty());
    let y = &graph.nodes()[context(1).children[0].target.0];
    assert_eq!(y.children[0].target, graph.roots()[1].target);
}

#[tokio::test]
async fn capture_never_reenters_user_callbacks_or_copies_properties() {
    let count = Arc::new(AtomicUsize::new(0));
    let mapper = count.clone();
    let reconciliation = count.clone();
    let filter = count.clone();
    let inputs = ResolutionInputs::new()
        .with_root_dependencies(vec![dep("a", "1"), dep("a", "1")])
        .with_force_properties([("private".into(), "hidden-property".into())].into())
        .with_reconciliation(Some(Arc::new(move |_| {
            reconciliation.fetch_add(1, Ordering::Relaxed);
            ConstraintReconciliation::Default
        })))
        .with_filter(Some(Arc::new(move |_| {
            filter.fetch_add(1, Ordering::Relaxed);
            true
        })))
        .with_map_dependencies(Some(Arc::new(move |d| {
            mapper.fetch_add(1, Ordering::Relaxed);
            d
        })));
    let res = solve(
        inputs,
        vec![
            project("a", "1", vec![dep("b", "1")]),
            project("b", "1", vec![]),
        ],
    )
    .await;
    let before = count.load(Ordering::Relaxed);
    assert!(before > 0);
    let graph = capture(&res);
    assert_eq!(graph.nodes().len(), 2);
    assert!(!format!("{graph:?}").contains("hidden-property"));
    assert!(matches!(
        LockedResolution::capture(&res.clear_final_dependencies_cache()),
        Err(LockError::IncompleteResolution)
    ));
    assert_eq!(count.load(Ordering::Relaxed), before);
}

#[tokio::test]
async fn partial_and_failed_resolutions_have_no_lock() {
    let inputs = ResolutionInputs::new().with_root_dependencies(vec![dep("missing", "1")]);
    let process = ResolutionProcess::new(inputs.clone());
    assert!(matches!(
        LockedResolution::capture(process.current()),
        Err(LockError::IncompleteResolution)
    ));
    let failed = solve(inputs, vec![]).await;
    assert!(matches!(
        LockedResolution::capture(&failed),
        Err(LockError::IncompleteResolution)
    ));
}

#[cfg(feature = "serde")]
#[tokio::test]
async fn decoding_checks_versions_reachability_and_selection_consistency() {
    let inputs = ResolutionInputs::new().with_root_dependencies(vec![dep("a", "1")]);
    let graph = capture(&solve(inputs, vec![project("a", "1", vec![])]).await);
    let original = serde_json::to_value(graph).unwrap();
    for (path, invalid) in [
        ("/format", serde_json::json!(99)),
        ("/roots/0/target", serde_json::json!(1)),
        ("/nodes/0/selection", serde_json::json!(10)),
        ("/roots", serde_json::json!([])),
        ("/selections/0/version", serde_json::json!("2")),
        (
            "/environment/os/name",
            serde_json::json!("file:///tmp/private"),
        ),
    ] {
        let mut value = original.clone();
        *value.pointer_mut(path).unwrap() = invalid;
        assert!(
            serde_json::from_value::<LockedResolution>(value).is_err(),
            "{path}"
        );
    }
}
