mod common;

use std::sync::Arc;

use rustier_core::maven::default_configurations;
use rustier_core::versions_lib::{Version, VersionConstraint};
use rustier_core::{
    Activation, ActivationOs, Configuration, DEFAULT_MAX_ITERATIONS, Dependency,
    DependencyManagementValues, ManagementSource, Module, ModuleName, Organization, Profile,
    Project, Repository, Requester, Resolution, ResolutionInputs, ResolutionProcess, Satisfaction,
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

fn platform(name: &str, version: &str) -> Project {
    let mut bom = project(name, "1", vec![]);
    bom.dependency_management
        .push((Configuration::empty(), dep("x", version)));
    bom
}

#[test]
fn managed_root_occurrences_keep_their_own_requests_across_classpaths() {
    let repo = repository(vec![
        platform("first", "1"),
        platform("second", "1"),
        platform("other", "2"),
        project("x", "1", vec![]),
        project("x", "2", vec![]),
    ]);
    let first = dep("first", "1").to_bom_dependency();
    let second = dep("second", "1").to_bom_dependency();
    let other = dep("other", "1").to_bom_dependency();
    let roots = vec![dep("x", ""), dep("x", "1"), dep("x", "")];
    let inputs = ResolutionInputs::new()
        .with_boms(vec![first.clone(), second, other.clone()])
        .with_root_dependencies(roots.clone());
    let compile = solve(&repo, ResolutionProcess::new(inputs.clone()));
    let graph = compile.graph();
    assert_eq!(graph.selected_modules()[&module("x")].version.as_str(), "1");
    assert_eq!(graph.roots()[0].target, graph.roots()[1].target);
    assert!(graph.roots()[1].management.is_none());
    assert_eq!(graph.roots()[1].declared_version.as_str(), "1");
    for index in [0, 2] {
        let edge = &graph.roots()[index];
        assert_eq!(edge.requester, Requester::Root(index));
        assert_eq!(edge.declared_version.as_str(), "");
        let managed = edge.management.as_ref().unwrap();
        assert_eq!(managed.constraint.as_str(), "1");
        assert_eq!(
            managed.source,
            ManagementSource::GlobalBom(Box::new(first.clone()))
        );
    }
    let test = solve(
        &repo,
        ResolutionProcess::new(inputs.with_root_dependencies(vec![dep("x", "2"), dep("x", "")])),
    );
    let graph = test.graph();
    assert_eq!(graph.selected_modules()[&module("x")].version.as_str(), "2");
    let edge = &graph.roots()[1];
    assert_eq!(edge.satisfaction, Satisfaction::Unsatisfied);
    assert_eq!(edge.requested.version_constraint.as_str(), "1");
    assert_eq!(edge.management.as_ref().unwrap().source.bom(), Some(&first));
    let aligned = test.subset(&roots).unwrap().graph();
    assert_eq!(aligned.roots()[0].management, edge.management);
    assert_eq!(
        aligned.selected_modules()[&module("x")].source,
        SelectionSource::Alignment
    );
}

#[test]
fn forced_root_bom_beats_global_even_when_the_declaration_matches() {
    let repo = repository(vec![
        platform("global", "1"),
        platform("local", "2"),
        project("x", "1", vec![]),
        project("x", "2", vec![]),
    ]);
    let global = dep("global", "1").to_bom_dependency();
    let local = dep("local", "1").to_bom_dependency();
    let forced = local.clone().with_force_override_versions(true);
    let inputs = ResolutionInputs::new()
        .with_boms(vec![global.clone()])
        .with_root_dependencies(vec![
            dep("x", "").add_bom(local.clone()),
            dep("x", "").add_bom(global.clone()).add_bom(forced.clone()),
            dep("x", "2").add_bom(forced.clone()),
        ]);
    let graph = solve(&repo, ResolutionProcess::new(inputs)).graph();
    assert_eq!(
        graph.roots()[0].management.as_ref().unwrap().source.bom(),
        Some(&global)
    );
    for edge in &graph.roots()[1..] {
        assert_eq!(edge.requested.version_constraint.as_str(), "2");
        assert_eq!(
            edge.management.as_ref().unwrap().source,
            ManagementSource::RootBom(Box::new(forced.clone()))
        );
    }
    assert_eq!(graph.roots()[1].declared_version.as_str(), "");
    assert_eq!(graph.roots()[2].declared_version.as_str(), "2");
    assert_eq!(
        graph.selected_modules()[&module("x")].source,
        SelectionSource::Reconciled
    );
    let local_only = resolve(&repo, vec![dep("x", "").add_bom(local.clone())]).graph();
    assert_eq!(
        local_only.roots()[0]
            .management
            .as_ref()
            .unwrap()
            .source
            .bom(),
        Some(&local)
    );
}

#[test]
fn management_survives_filtering_mapping_and_reconciliation_without_rerunning_hooks() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut parent = project(
        "parent",
        "1",
        vec![
            dep("excluded", "1"),
            dep("optional", "1").with_optional(Some(true)),
            dep("x", "${original}"),
            dep("y", "1"),
        ],
    );
    parent.properties.push(("original".into(), "1".into()));
    parent
        .dependency_management
        .push((Configuration::import(), dep("platform", "1")));
    let repo = repository(vec![
        parent,
        platform("platform", "2"),
        project("x", "4", vec![]),
        project("y", "3", vec![]),
    ]);
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let root =
        dep("parent", "1").add_exclusion(Organization::new("demo"), ModuleName::new("excluded"));
    let inputs = ResolutionInputs::new()
        .with_root_dependencies(vec![root])
        .with_force_dep_mgmt_versions(true)
        .with_map_dependencies(Some(Arc::new(move |child| {
            counter.fetch_add(1, Ordering::Relaxed);
            child.with_version_constraint(VersionConstraint::new("3"))
        })))
        .with_force_versions([(module("x"), VersionConstraint::new("4"))].into());
    let resolution = solve(&repo, ResolutionProcess::new(inputs));
    let count = calls.load(Ordering::Relaxed);
    assert!(count > 0);
    let graph = resolution.graph();
    let children = &graph.node(graph.roots()[0].target).unwrap().children;
    assert_eq!(children.len(), 2);
    let x = children
        .iter()
        .find(|edge| edge.requested.module == module("x"))
        .unwrap();
    assert_eq!(x.declared_version.as_str(), "1");
    let managed = x.management.as_ref().unwrap();
    assert_eq!(managed.constraint.as_str(), "2");
    assert_eq!(managed.source, ManagementSource::Project);
    assert_eq!(managed.source.bom(), None);
    assert_eq!(x.requested.version_constraint.as_str(), "3");
    assert_eq!(x.satisfaction, Satisfaction::Unsatisfied);
    let selection = &graph.selected_modules()[&module("x")];
    assert_eq!(selection.version.as_str(), "4");
    assert_eq!(selection.source, SelectionSource::ConfiguredForce);
    let y = children
        .iter()
        .find(|edge| edge.requested.module == module("y"))
        .unwrap();
    assert_eq!(y.declared_version.as_str(), "1");
    assert_eq!(y.requested.version_constraint.as_str(), "3");
    assert!(y.management.is_none());
    assert_eq!(calls.load(Ordering::Relaxed), count);
    let parent = &graph.node(graph.roots()[0].target).unwrap().dependency;
    assert_eq!(
        resolution.final_dependencies_cache()[parent],
        children
            .iter()
            .map(|e| e.requested.clone())
            .collect::<Vec<_>>()
    );
    let cleared = resolution.clone().clear_final_dependencies_cache();
    assert!(cleared.final_dependencies_cache().is_empty());
    assert_eq!(
        cleared
            .graph()
            .node(graph.roots()[0].target)
            .unwrap()
            .children,
        *children
    );
}

#[test]
fn inherited_overrides_and_project_management_are_specific_to_each_path() {
    let mut parent = platform("parent", "2");
    parent
        .dependencies
        .push((Configuration::empty(), dep("x", "")));
    let repo = repository(vec![
        parent,
        project("x", "2", vec![]),
        project("x", "3", vec![]),
    ]);
    let with_override = |dep0: Dependency| {
        dep("parent", "1").add_override(
            dep0.dep_management_key(),
            DependencyManagementValues::from_dependency(Configuration::empty(), &dep0),
        )
    };
    let graph = resolve(
        &repo,
        vec![
            with_override(dep("x", "3")),
            with_override(
                dep("x", "").add_exclusion(Organization::new("demo"), ModuleName::new("z")),
            ),
        ],
    )
    .graph();
    let child = |i: usize| &graph.node(graph.roots()[i].target).unwrap().children[0];
    let inherited = child(0).management.as_ref().unwrap();
    assert_eq!(inherited.source, ManagementSource::InheritedOverride);
    assert_eq!(inherited.source.bom(), None);
    assert_eq!(inherited.constraint.as_str(), "3");
    let project = child(1).management.as_ref().unwrap();
    assert_eq!(project.source, ManagementSource::Project);
    assert_eq!(project.constraint.as_str(), "2");
}

#[test]
fn independent_environments_keep_their_own_profile_management() {
    let mut parent = project("parent", "1", vec![dep("x", "")]);
    let os = |name: &str| ActivationOs {
        name: Some(name.into()),
        ..Default::default()
    };
    for (name, version) in [("linux", "1"), ("windows", "2")] {
        parent.profiles.push(Profile {
            id: name.into(),
            active_by_default: None,
            activation: Activation {
                os: os(name),
                ..Default::default()
            },
            dependencies: vec![],
            dependency_management: vec![(Configuration::empty(), dep("x", version))],
            properties: Default::default(),
        });
    }
    let repo = repository(vec![
        parent,
        project("x", "1", vec![]),
        project("x", "2", vec![]),
    ]);
    for (name, version) in [("linux", "1"), ("windows", "2")] {
        let inputs = ResolutionInputs::new()
            .with_root_dependencies(vec![dep("parent", "1")])
            .with_os_info(os(name));
        let graph = solve(&repo, ResolutionProcess::new(inputs)).graph();
        let edge = &graph.node(graph.roots()[0].target).unwrap().children[0];
        assert_eq!(edge.declared_version.as_str(), "");
        assert_eq!(
            edge.management.as_ref().unwrap().constraint.as_str(),
            version
        );
        assert_eq!(
            graph.selected_modules()[&module("x")].version.as_str(),
            version
        );
    }
}
