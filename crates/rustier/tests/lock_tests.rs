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
    let why = test.explain(
        &dep("x", "1").module,
        rustier::lock::PathLimits {
            max_paths: 10,
            max_steps: 10,
        },
    );
    assert_eq!(why.paths.len(), 3);
    assert_eq!(why.paths[0][0].edge.management, requested.management);
    assert_eq!(why.paths[0][0].selection.version, "2");
    assert_eq!(test.evictions().count(), 2);
    let x = dep("x", "1").module;
    assert_eq!(test.requests_for(&x).count(), 3);
    assert_eq!(test.selection(&x).unwrap().version, "2");
    let mut variant = x;
    variant.attributes.insert("variant".into(), "other".into());
    assert!(test.selection(&variant).is_none());
    assert_eq!(test.requests_for(&variant).count(), 0);
    let view = capture(&result.subset(&roots).unwrap());
    assert_eq!(view.roots(), &test.roots()[..2]);
    assert!(matches!(
        test.diff(&view).selections.as_slice(),
        [rustier::lock::Change::Changed { before, after }]
            if before.version == after.version && after.source == SelectionSource::Alignment
    ));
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

#[tokio::test]
async fn explanations_preserve_distinct_roots_and_bound_work_even_in_cycles() {
    use rustier::lock::{NodeId, PathLimits, Requester};
    let a = dep("a", "1");
    let b = dep("b", "1");
    let excluded = a
        .clone()
        .add_exclusion(Organization::new("org"), ModuleName::new("b"));
    let res = solve(
        ResolutionInputs::new().with_root_dependencies(vec![
            excluded,
            a.clone(),
            a.clone().with_transitive(false),
            a.clone(),
        ]),
        vec![
            project("a", "1", vec![b.clone()]),
            project("b", "1", vec![a]),
        ],
    )
    .await;
    let graph = capture(&res);
    let paths: Vec<_> = graph.paths_to(&b.module).collect();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0][0].requester, Requester::Root(1));
    assert_eq!(paths[1][0].requester, Requester::Root(3));
    assert_eq!(
        paths[0][1].requester,
        Requester::Dependency {
            parent: graph.roots()[1].target,
            child_index: 0
        }
    );
    assert_eq!(
        paths[0][1].target,
        graph.node(paths[0][1].edge.target).unwrap()
    );
    assert!(graph.node(NodeId(usize::MAX)).is_none());
    let live = res.graph();
    assert_eq!(live.edges().count(), graph.edges().count());
    for (historical, current) in paths.iter().zip(live.paths_to(&b.module)) {
        assert_eq!(historical.len(), current.len());
        for (step, edge) in historical.iter().zip(current) {
            assert_eq!(step.edge.target.0, edge.target.index());
            assert_eq!(step.edge.satisfaction, edge.satisfaction);
        }
    }
    let limited = graph.explain(
        &b.module,
        PathLimits {
            max_paths: 1,
            max_steps: 100,
        },
    );
    assert_eq!(limited.paths, paths[..1]);
    assert_eq!(limited.omitted, 1);
    assert!(!limited.step_limit_hit);
    let counted = graph.explain(
        &b.module,
        PathLimits {
            max_paths: 0,
            max_steps: 3,
        },
    );
    assert!(counted.paths.is_empty());
    assert_eq!(counted.omitted, 1);
    assert!(counted.step_limit_hit);
    let absent = graph.explain(
        &dep("missing", "1").module,
        PathLimits {
            max_paths: 1,
            max_steps: 0,
        },
    );
    assert!(absent.selection.is_none());
    assert!(!absent.step_limit_hit);
}

#[tokio::test]
async fn exact_step_limit_and_satisfied_intervals_do_not_report_false_positives() {
    use rustier::lock::PathLimits;
    let x = dep("x", "[1,3)");
    let graph = capture(
        &solve(
            ResolutionInputs::new().with_root_dependencies(vec![x.clone()]),
            vec![project("x", "2", vec![])],
        )
        .await,
    );
    let explanation = graph.explain(
        &x.module,
        PathLimits {
            max_paths: 1,
            max_steps: 1,
        },
    );
    assert_eq!(explanation.selection.unwrap().version, "2");
    assert_eq!(explanation.paths[0][0].edge.requested_version, "[1,3)");
    assert!(!explanation.step_limit_hit);
    assert_eq!(graph.evictions().count(), 0);
}

#[tokio::test]
async fn ordinary_upgrade_exposes_reconciliation_and_transitive_additions_and_removals() {
    use rustier::lock::Change;
    let projects = vec![
        project("app", "1", vec![dep("shared", "1"), dep("old", "1")]),
        project("app", "2", vec![dep("shared", "2"), dep("new", "1")]),
        project("tool", "1", vec![dep("shared", "1")]),
        project("shared", "1", vec![]),
        project("shared", "2", vec![]),
        project("old", "1", vec![]),
        project("new", "1", vec![]),
    ];
    let inputs = |v: &str| {
        ResolutionInputs::new().with_root_dependencies(vec![dep("app", v), dep("tool", "1")])
    };
    let before = capture(&solve(inputs("1"), projects.clone()).await);
    let after = capture(&solve(inputs("2"), projects).await);
    assert!(before.diff(&before).is_empty());
    let diff = before.diff(&after);
    assert!(diff.environment.is_none());
    assert_eq!(diff.selections.len(), 4);
    assert!(
        diff.selections
            .iter()
            .any(|c| matches!(c, Change::Added(s) if s.module.name == "new"))
    );
    assert!(
        diff.selections
            .iter()
            .any(|c| matches!(c, Change::Removed(s) if s.module.name == "old"))
    );
    assert!(diff.selections.iter().any(|change| matches!(
        change, Change::Changed { before, after }
            if before.module.name == "shared" && before.version == "1" && after.version == "2"
    )));
    let evicted = after.evictions().next().unwrap();
    assert_eq!(evicted.selection.module.name, "shared");
    assert_eq!(evicted.edge.requested_version, "1");
    assert!(diff.requests.iter().any(|change| matches!(
        change, Change::Changed { before, after }
            if before.edge.satisfaction == Satisfaction::Satisfied && *after == evicted
    )));
    assert_eq!(after.paths_to(&dep("shared", "1").module).count(), 2);
    assert_eq!(after.diff(&before).requests.len(), diff.requests.len());
}

#[tokio::test]
async fn diff_ignores_index_shifts_but_keeps_root_order_multiplicity_and_context() {
    use rustier::lock::Change;
    let x = dep("x", "1");
    let y = dep("y", "1");
    let projects = vec![
        project("a", "1", vec![]),
        project("x", "1", vec![y.clone()]),
        project("y", "1", vec![]),
    ];
    let graph = |roots| {
        solve(
            ResolutionInputs::new().with_root_dependencies(roots),
            projects.clone(),
        )
    };
    let initial = capture(&graph(vec![x.clone(), y.clone()]).await);
    let inserted = capture(&graph(vec![dep("a", "1"), x.clone(), y.clone()]).await);
    let diff = initial.diff(&inserted);
    assert_eq!(diff.selections.len(), 1);
    assert!(
        matches!(diff.requests.as_slice(), [Change::Added(r)] if r.selection.module.name == "a")
    );
    let duplicated = capture(&graph(vec![x.clone(), x.clone(), y.clone()]).await);
    assert!(matches!(
        initial.diff(&duplicated).requests.as_slice(),
        [Change::Added(_)]
    ));
    let swapped = capture(&graph(vec![y.clone(), x.clone()]).await);
    assert_eq!(initial.diff(&swapped).requests.len(), 1);
    let rotated = capture(&graph(vec![y.clone(), dep("a", "1"), x.clone()]).await);
    assert!(matches!(
        inserted.diff(&rotated).requests.as_slice(),
        [Change::Changed {before,after}] if before.selection.module.name == "y"
            && before.requester == rustier::lock::Requester::Root(2)
            && after.requester == rustier::lock::Requester::Root(0)
    ));
    assert!(initial.diff(&swapped).selections.is_empty());
    let hidden = capture(&graph(vec![x.with_transitive(false), y]).await);
    let diff = initial.diff(&hidden);
    assert!(diff.selections.is_empty());
    assert!(
        diff.requests
            .iter()
            .any(|change| matches!(change, Change::Removed(r) if r.selection.module.name == "y"))
    );
    assert!(
        diff.requests
            .iter()
            .any(|change| matches!(change, Change::Added(r) if !r.target.transitive))
    );
}

#[tokio::test]
async fn repeated_module_in_a_distinct_context_matches_the_live_graph() {
    use rustier::lock::PathLimits;

    // The direct b request and c's restricted request for b are different
    // explanations. The subsequent cycle back to the same node must stop.
    let b = dep("b", "1");
    let restricted = b
        .clone()
        .add_exclusion(Organization::new("org"), ModuleName::new("d"));
    let resolution = solve(
        ResolutionInputs::new().with_root_dependencies(vec![b.clone()]),
        vec![
            project("b", "1", vec![dep("c", "1"), dep("d", "1")]),
            project("c", "1", vec![restricted]),
            project("d", "1", vec![]),
        ],
    )
    .await;
    let live = resolution.graph();
    let expected: Vec<Vec<_>> = live
        .paths_to(&b.module)
        .map(|path| path.iter().map(|edge| edge.target.index()).collect())
        .collect();
    assert_eq!(expected.len(), 2);
    let saved = capture(&resolution);
    let actual: Vec<Vec<_>> = saved
        .paths_to(&b.module)
        .map(|path| path.iter().map(|step| step.edge.target.0).collect())
        .collect();
    assert_eq!(actual, expected);
    assert_ne!(actual[0].last(), actual[1].last());
    let report = saved.explain(
        &b.module,
        PathLimits {
            max_paths: 1,
            max_steps: 50,
        },
    );
    assert_eq!(report.omitted, 1);
    assert!(!report.step_limit_hit);
}
