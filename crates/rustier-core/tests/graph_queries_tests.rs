mod common;

use std::sync::Arc;

use rustier_core::maven::default_configurations;
use rustier_core::versions_lib::{Version, VersionConstraint};
use rustier_core::{
    Configuration, DEFAULT_MAX_ITERATIONS, Dependency, Module, ModuleName, Organization, Project,
    Repository, Requester, Resolution, ResolutionInputs, ResolutionProcess, Satisfaction,
    SelectionSource, SyncArtifactFetch, TestRepository,
};

fn module(name: &str) -> Module {
    Module::new(Organization::new("demo"), ModuleName::new(name))
}

fn dep(name: &str, version: &str) -> Dependency {
    Dependency::new(module(name), VersionConstraint::new(version))
}

fn project(name: &str, version: &str, children: Vec<Dependency>) -> Project {
    let mut p = Project::new(module(name), Version::new(version));
    p.configurations = default_configurations();
    p.dependencies = children
        .into_iter()
        .map(|dep| (Configuration::empty(), dep))
        .collect();
    p
}

fn repository(projects: Vec<Project>) -> Arc<dyn Repository> {
    let map = projects
        .into_iter()
        .map(|project| {
            (
                (
                    project.module.clone(),
                    VersionConstraint::from_version(project.version.clone()),
                ),
                project,
            )
        })
        .collect();
    Arc::new(TestRepository::new(map))
}

fn solve(repo: &Arc<dyn Repository>, process: ResolutionProcess) -> Resolution {
    let fetch = SyncArtifactFetch(|_| panic!("in-memory POMs only"));
    process.run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                std::slice::from_ref(repo),
                &fetch,
                batch,
            ))
        },
        DEFAULT_MAX_ITERATIONS,
    )
}

fn resolve(repo: &Arc<dyn Repository>, roots: Vec<Dependency>) -> Resolution {
    solve(
        repo,
        ResolutionProcess::new(ResolutionInputs::new().with_root_dependencies(roots)),
    )
}

#[test]
fn paths_respect_exclusions_intransitivity_repeated_roots_and_cycles() {
    let x = dep("x", "1");
    let a = dep("a", "1");
    let b = dep("b", "1");
    let repo = repository(vec![
        project(
            "a",
            "1",
            vec![
                x.clone()
                    .add_exclusion(Organization::new("demo"), ModuleName::new("y")),
            ],
        ),
        project("b", "1", vec![x.clone()]),
        project("x", "1", vec![dep("y", "1")]),
        project("y", "1", vec![x.clone()]),
    ]);
    let resolution = resolve(
        &repo,
        vec![
            a.clone(),
            b.clone(),
            b.clone().with_transitive(false),
            b.clone(),
        ],
    );
    let graph = resolution.graph();
    assert_eq!(graph.roots().len(), 4);
    assert_eq!(graph.selected_modules().len(), 4);
    assert_eq!(graph.evictions().count(), 0);
    let paths: Vec<_> = graph.paths_to(&module("y")).collect();
    assert_eq!(paths.len(), 2);
    for (path, index) in paths.iter().zip([1, 3]) {
        assert_eq!(path[0].requester, Requester::Root(index));
        assert_eq!(path.len(), 3);
        assert_eq!(path[1].requested.module, module("x"));
        assert_eq!(path[2].requester, Requester::Dependency(path[1].target));
        assert_eq!(
            graph.node(path[2].target).unwrap().children[0].target,
            path[1].target
        );
    }
    assert_eq!(graph.paths_to(&module("x")).count(), 3);
    let sub = resolution
        .subset(&[b.clone().with_transitive(false), a.clone(), a.clone()])
        .unwrap();
    assert_eq!(
        sub.root_dependencies(),
        &[b.with_transitive(false), a.clone(), a]
    );
    assert!(!sub.graph().selected_modules().contains_key(&module("y")));
}

#[test]
fn evictions_keep_both_schemes_and_satisfied_intervals_are_accepted() {
    let mut x1 = project("x", "1", vec![]);
    x1.properties = vec![
        ("scheme".into(), "early-semver".into()),
        ("info.versionScheme".into(), "${scheme}".into()),
    ];
    for scheme in [None, Some("always")] {
        let mut x2 = project("x", "2", vec![]);
        if let Some(value) = scheme {
            x2.properties
                .push(("info.versionScheme".into(), value.into()));
        }
        let repo = repository(vec![x1.clone(), x2, project("a", "1", vec![dep("x", "2")])]);
        // X 1 is fetched alongside A. A's transitive edge then evicts it.
        let resolution = resolve(&repo, vec![dep("x", "1"), dep("a", "1")]);
        let graph = resolution.graph();
        let selection = &graph.selected_modules()[&module("x")];
        assert_eq!(selection.version, Version::new("2"));
        assert_eq!(selection.version_scheme.as_deref(), scheme);
        assert_eq!(selection.source, SelectionSource::Reconciled);
        let evictions: Vec<_> = graph.evictions().collect();
        assert_eq!(evictions.len(), 1);
        assert_eq!(evictions[0].requester, Requester::Root(0));
        assert_eq!(evictions[0].requested.version_constraint.as_str(), "1");
        assert_eq!(
            evictions[0].requested_version_scheme.as_deref(),
            Some("early-semver")
        );
        let interval = resolve(&repo, vec![dep("x", "[1,3)")]).graph();
        assert_eq!(
            interval.selected_modules()[&module("x")].version,
            Version::new("2")
        );
        assert_eq!(interval.roots()[0].satisfaction, Satisfaction::Satisfied);
        assert_eq!(interval.evictions().count(), 0);
    }
}

#[test]
fn independent_and_aligned_classpaths_have_distinct_selection_sources() {
    let repo = repository(vec![
        project("a", "1", vec![dep("x", "1")]),
        project("b", "1", vec![dep("x", "2")]),
        project("x", "1", vec![]),
        project("x", "2", vec![]),
    ]);
    let compile = resolve(&repo, vec![dep("a", "1")]);
    let test = resolve(&repo, vec![dep("a", "1"), dep("b", "1")]);
    assert_eq!(compile.retained_versions()[&module("x")].as_str(), "1");
    assert_eq!(test.retained_versions()[&module("x")].as_str(), "2");
    let aligned = test.subset(compile.root_dependencies()).unwrap();
    assert!(aligned.is_done());
    assert!(aligned.force_versions().is_empty());
    assert_eq!(aligned.alignment_versions()[&module("x")].as_str(), "2");
    let graph = aligned.graph();
    let x = &graph.selected_modules()[&module("x")];
    assert_eq!(x.version.as_str(), "2");
    assert_eq!(x.source, SelectionSource::Alignment);
    let request = graph.evictions().next().unwrap();
    assert_eq!(
        request.requester,
        Requester::Dependency(graph.roots()[0].target)
    );
    assert_eq!(request.requested.version_constraint.as_str(), "1");
    assert_eq!(request.requested_version_scheme, None);
    let root = test.subset(&[dep("x", "1")]).unwrap();
    assert_eq!(root.graph().evictions().count(), 1);
    let again = solve(&repo, ResolutionProcess::retry(&aligned, []));
    assert_eq!(again.retained_versions(), aligned.retained_versions());
    let retry = solve(
        &repo,
        ResolutionProcess::retry(&compile, [dep("x", "2").module_version_constraint()]),
    );
    assert_eq!(
        retry.graph().selected_modules()[&module("x")].source,
        SelectionSource::Rule
    );

    let wildcard = Module::new(Organization::new("*"), ModuleName::new("x"));
    let forced_inputs = compile
        .inputs()
        .clone()
        .with_force_versions([(wildcard, VersionConstraint::new("2"))].into());
    let forced = solve(&repo, ResolutionProcess::new(forced_inputs))
        .subset(compile.root_dependencies())
        .unwrap();
    assert_eq!(
        forced.graph().selected_modules()[&module("x")].source,
        SelectionSource::ConfiguredForce
    );
    assert!(!forced.alignment_versions().contains_key(&module("x")));
}

#[test]
fn subsets_keep_only_reachable_failures_including_parent_and_imported_poms() {
    let mut a = project("a", "1", vec![dep("missing", "1")]);
    a.parent = Some(dep("parent", "1").module_version_constraint());
    a.dependency_management
        .push((Configuration::import(), dep("bom", "1")));
    let repo = repository(vec![
        a,
        project("ok", "1", vec![]),
        project("other", "1", vec![dep("other-missing", "1")]),
    ]);
    let res = resolve(
        &repo,
        vec![dep("a", "1"), dep("ok", "1"), dep("other", "1")],
    );
    assert_eq!(res.errors().len(), 4);
    let ok = res.subset(&[dep("ok", "1")]).unwrap();
    assert!(ok.errors().is_empty());
    assert!(ok.is_done());
    let sub = res.subset(&[dep("a", "1")]).unwrap();
    let keys: Vec<_> = sub.errors().into_iter().map(|((m, _), _)| m).collect();
    assert_eq!(
        keys,
        vec![module("bom"), module("missing"), module("parent")]
    );
    let graph = sub.graph();
    let missing = graph.paths_to(&module("missing")).next().unwrap();
    assert_eq!(missing[1].satisfaction, Satisfaction::Unknown);
    assert!(!graph.selected_modules().contains_key(&module("missing")));
}

#[test]
fn aligned_subsets_filter_conflicting_constraints_by_reachable_context() {
    let repo = repository(vec![project("ok", "1", vec![])]);
    let conflicts = [dep("x", "[1,2)"), dep("x", "[3,4)")];
    let res = resolve(
        &repo,
        vec![dep("ok", "1"), conflicts[0].clone(), conflicts[1].clone()],
    );
    assert_eq!(res.conflicts().len(), 2);
    let ok = res.subset(&[dep("ok", "1")]).unwrap();
    assert!(ok.conflicts().is_empty());
    let failed = res.subset(&conflicts).unwrap();
    assert_eq!(failed.conflicts(), res.conflicts());
    assert!(failed.alignment_versions().is_empty());
    let one_side = res.subset(&conflicts[..1]).unwrap();
    assert_eq!(one_side.conflicts().len(), 1);
    assert!(!one_side.reconciled_versions().contains_key(&module("x")));
    assert!(!one_side.retained_versions().contains_key(&module("x")));
    assert_eq!(
        one_side.graph().roots()[0].satisfaction,
        Satisfaction::Unknown
    );
    assert!(one_side.is_done());
}

#[test]
fn aligned_views_keep_reachable_errors_even_for_an_evicted_pom() {
    let repo = repository(vec![
        project("a", "1", vec![dep("x", "2")]),
        project("x", "2", vec![]),
    ]);
    let res = resolve(&repo, vec![dep("x", "1"), dep("a", "1")]);
    assert_eq!(res.retained_versions()[&module("x")].as_str(), "2");
    assert_eq!(res.errors().len(), 1);
    let whole = res.subset(res.root_dependencies()).unwrap();
    assert_eq!(whole.errors(), res.errors());
    let only_a = res.subset(&[dep("a", "1")]).unwrap();
    assert!(only_a.errors().is_empty());
}

#[test]
fn one_malformed_pom_does_not_hide_unrelated_paths() {
    let mut bad = project("cycle", "1", vec![]);
    bad.parent = Some(dep("cycle", "1").module_version_constraint());
    let repo = repository(vec![
        bad,
        project("ok", "1", vec![dep("x", "1")]),
        project("x", "1", vec![]),
    ]);
    let result = resolve(&repo, vec![dep("cycle", "1"), dep("ok", "1")]);
    let graph = result.graph();
    assert!(matches!(
        graph.node(graph.roots()[0].target).unwrap().error,
        Some(rustier_core::DependencyError::ParentCycle(_))
    ));
    assert_eq!(graph.paths_to(&module("x")).count(), 1);
    assert!(
        result
            .subset(&[dep("ok", "1")])
            .unwrap()
            .errors()
            .is_empty()
    );
    assert!(result.subset(&[dep("cycle", "1")]).is_err());
}
