mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rustier_core::maven::{MavenRepository, default_configurations};
use rustier_core::parse::parse_dependency;
use rustier_core::versions_lib::{Version, VersionConstraint};
use rustier_core::{
    Activation, ActivationOs, Artifact, ArtifactFetch, ArtifactSource, ArtifactSourceRef,
    BomDependency, BoxFuture, Classifier, Configuration, Conflict, Dependency, DependencyError,
    DependencyFilterFn, DependencyManagementKey, DependencyManagementValues, LayeredProperties,
    MetadataOperation, Module, ModuleName, Organization, Overrides, Profile, Project, PropertyExpr,
    PropertyValueLookup, Repository, RepositoryError, RepositoryFailure, Resolution,
    ResolutionInputs, ResolutionProcess, SyncArtifactFetch, TestRepository, project_properties,
    resolve_properties_map,
};

fn mod_(s: &str) -> Module {
    let parts: Vec<&str> = s.split(':').collect();
    assert_eq!(parts.len(), 2, "invalid module spec: {s}");
    Module::new(Organization::new(parts[0]), ModuleName::new(parts[1]))
}

fn dep_(s: &str) -> Dependency {
    parse_dependency(s, "").unwrap_or_else(|e| panic!("invalid dep {s}: {e}"))
}

fn vc(s: &str) -> VersionConstraint {
    VersionConstraint::new(s)
}

fn project(module: &str, version: &str) -> Project {
    let mut p = Project::new(mod_(module), Version::new(version));
    p.configurations = default_configurations();
    p
}

fn empty_fetch() -> SyncArtifactFetch<impl Fn(Artifact) -> Result<String, RepositoryError>> {
    SyncArtifactFetch(|a: Artifact| {
        Err(RepositoryError::Other(format!(
            "Unexpected artifact fetch: {}",
            a.url
        )))
    })
}

fn build_test_repo() -> Arc<TestRepository> {
    let mut list: Vec<((Module, VersionConstraint), Project)> = Vec::new();

    let mut push_proj = |p: Project| {
        let key = (
            p.module.clone(),
            VersionConstraint::from_version(p.version.clone()),
        );
        list.push((key, p));
    };

    push_proj(project("acme:config", "1.3.0"));

    {
        let mut p = project("acme:play", "2.4.0");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:play-json:2.4.0"))];
        push_proj(p);
    }

    push_proj(project("acme:play-json", "2.4.0"));

    {
        let mut p = project("acme:play", "2.4.1");
        p.dependencies = vec![
            (
                Configuration::empty(),
                dep_("acme:play-json:${play_json_version}"),
            ),
            (
                Configuration::empty(),
                dep_("${project.groupId}:${WithSpecialChar©}:1.3.0"),
            ),
        ];
        p.properties = vec![
            ("play_json_version".to_owned(), "2.4.0".to_owned()),
            ("WithSpecialChar©".to_owned(), "config".to_owned()),
        ];
        push_proj(p);
    }

    {
        let mut p = project("acme:play-extra-no-config", "2.4.1");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("acme:play:2.4.1")
                .add_exclusion(Organization::new("acme"), ModuleName::new("config")),
        )];
        push_proj(p);
    }

    {
        let mut p = project("acme:play-extra-no-config-no", "2.4.1");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("acme:play:2.4.1")
                .add_exclusion(Organization::new("*"), ModuleName::new("config")),
        )];
        push_proj(p);
    }

    {
        let mut p = project("acme:module-with-missing-pom", "1.0.0");
        p.dependency_management = vec![(Configuration::import(), dep_("acme:missing-pom:1.0.0"))];
        push_proj(p);
    }

    {
        let mut p = project("hudsucker:mail", "10.0");
        p.dependencies = vec![(
            Configuration::test(),
            dep_("${project.groupId}:test-util:${project.version}"),
        )];
        push_proj(p);
    }

    push_proj(project("hudsucker:test-util", "10.0"));

    {
        let mut p = project("se.ikea:parent", "18.0");
        p.dependency_management = vec![(
            Configuration::empty(),
            dep_("acme:play:2.4.0")
                .add_exclusion(Organization::new("acme"), ModuleName::new("play-json")),
        )];
        push_proj(p);
    }

    {
        let mut p = project("se.ikea:billy", "18.0");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:play:"))];
        p.parent = Some((mod_("se.ikea:parent"), vc("18.0")));
        push_proj(p);
    }

    {
        let mut p = project("org.gnome:parent", "7.0");
        p.dependencies = vec![(Configuration::empty(), dep_("org.gnu:glib:13.4"))];
        push_proj(p);
    }

    {
        let mut p = project("org.gnome:panel-legacy", "7.0");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("org.gnome:desktop:${project.version}"),
        )];
        p.parent = Some((mod_("org.gnome:parent"), vc("7.0")));
        push_proj(p);
    }

    {
        let mut p = project("com.example:ranged-parent", "1.5");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:config:1.3.0"))];
        push_proj(p);
    }
    {
        let mut p = project("com.example:ranged-parent", "2.5");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:play-json:2.4.0"))];
        push_proj(p);
    }
    {
        let mut p = project("com.example:ranged-child", "1.0");
        p.parent = Some((mod_("com.example:ranged-parent"), vc("[1.0,2.0)")));
        push_proj(p);
    }

    {
        let mut p = project("acme:self-parent", "1.0");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:config:1.3.0"))];
        p.parent = Some((mod_("acme:self-parent"), vc("1.0")));
        push_proj(p);
    }
    {
        let mut p = project("acme:cycle-a", "1.0");
        p.parent = Some((mod_("acme:cycle-b"), vc("1.0")));
        push_proj(p);
    }
    {
        let mut p = project("acme:cycle-b", "1.0");
        p.parent = Some((mod_("acme:cycle-a"), vc("1.0")));
        push_proj(p);
    }
    {
        let mut p = project("acme:cycle-child", "1.0");
        p.parent = Some((mod_("acme:cycle-a"), vc("1.0")));
        push_proj(p);
    }
    {
        let mut p = project("acme:version-cycle", "1.0");
        p.parent = Some((mod_("acme:version-cycle"), vc("2.0")));
        push_proj(p);
    }
    {
        let mut p = project("acme:version-cycle", "2.0");
        p.parent = Some((mod_("acme:version-cycle"), vc("1.0")));
        push_proj(p);
    }

    {
        let mut p = project("acme:bom-cycle-a", "1.0");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:config:1.3.0"))];
        p.dependency_management = vec![(Configuration::import(), dep_("acme:bom-cycle-b:1.0"))];
        push_proj(p);
    }
    {
        let mut p = project("acme:bom-cycle-b", "1.0");
        p.dependency_management = vec![(Configuration::import(), dep_("acme:bom-cycle-a:1.0"))];
        push_proj(p);
    }

    {
        let mut p = project("gov.nsa:secure-pgp", "10.0");
        p.dependencies = vec![(Configuration::empty(), dep_("gov.nsa:crypto:536.89"))];
        push_proj(p);
    }
    {
        let mut p = project("com.mailapp:mail-client", "2.1");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("gov.nsa:secure-pgp:10.0")
                .add_exclusion(Organization::new("*"), ModuleName::new("${crypto.name}")),
        )];
        p.properties = vec![
            ("crypto.name".to_owned(), "crypto".to_owned()),
            ("dummy".to_owned(), "2".to_owned()),
        ];
        push_proj(p);
    }

    {
        let mut p = project("com.thoughtworks.paranamer:paranamer-parent", "2.6");
        p.dependencies = vec![(Configuration::empty(), dep_("junit:junit:"))];
        p.dependency_management = vec![(Configuration::test(), dep_("junit:junit:4.11"))];
        push_proj(p);
    }
    {
        let mut p = project("com.thoughtworks.paranamer:paranamer", "2.6");
        p.parent = Some((
            mod_("com.thoughtworks.paranamer:paranamer-parent"),
            vc("2.6"),
        ));
        push_proj(p);
    }

    {
        let mut p = project("com.github.dummy:libb", "0.3.3");
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: Some(true),
            activation: Activation::empty(),
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.4.2");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("org.scalaverification:scala-verification:1.12.4"),
        )];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: Some(true),
            activation: Activation::empty(),
            dependencies: vec![
                (
                    Configuration::empty(),
                    dep_("org.escalier:librairie-standard:2.11.6"),
                ),
                (
                    Configuration::test(),
                    dep_("org.scalaverification:scala-verification:1.12.4"),
                ),
            ],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.5.3");
        p.properties = vec![("special".to_owned(), "true".to_owned())];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: None,
            activation: Activation {
                properties: vec![("special".to_owned(), None)],
                os: ActivationOs::empty(),
                jdk: None,
            },
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.5.4");
        p.properties = vec![("special".to_owned(), "true".to_owned())];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: None,
            activation: Activation {
                properties: vec![("special".to_owned(), Some("true".to_owned()))],
                os: ActivationOs::empty(),
                jdk: None,
            },
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.5.5");
        p.properties = vec![("special".to_owned(), "true".to_owned())];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: None,
            activation: Activation {
                properties: vec![("special".to_owned(), Some("!false".to_owned()))],
                os: ActivationOs::empty(),
                jdk: None,
            },
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb-parent", "0.5.6");
        p.properties = vec![("special".to_owned(), "true".to_owned())];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.5.6");
        p.parent = Some((mod_("com.github.dummy:libb-parent"), vc("0.5.6")));
        p.properties = vec![("special".to_owned(), "true".to_owned())];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: None,
            activation: Activation {
                properties: vec![("special".to_owned(), Some("!false".to_owned()))],
                os: ActivationOs::empty(),
                jdk: None,
            },
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.5.7");
        p.properties = vec![
            ("special".to_owned(), "true".to_owned()),
            ("!special".to_owned(), "true".to_owned()),
        ];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: None,
            activation: Activation {
                properties: vec![("!special".to_owned(), None)],
                os: ActivationOs::empty(),
                jdk: None,
            },
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }
    {
        let mut p = project("com.github.dummy:libb", "0.5.8");
        p.properties = vec![("!special".to_owned(), "true".to_owned())];
        p.profiles = vec![Profile {
            id: "default".to_owned(),
            active_by_default: None,
            activation: Activation {
                properties: vec![("!special".to_owned(), None)],
                os: ActivationOs::empty(),
                jdk: None,
            },
            dependencies: vec![(
                Configuration::empty(),
                dep_("org.escalier:librairie-standard:2.11.6"),
            )],
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }];
        push_proj(p);
    }

    push_proj(project("an-org:a-name", "1.0"));
    push_proj(project("an-org:a-name", "1.2"));
    {
        let mut p = project("an-org:a-lib", "1.0");
        p.dependencies = vec![(Configuration::empty(), dep_("an-org:a-name:1.0"))];
        push_proj(p);
    }
    push_proj(project("an-org:a-lib", "1.1"));
    {
        let mut p = project("an-org:a-lib", "1.2");
        p.dependencies = vec![(Configuration::empty(), dep_("an-org:a-name:1.2"))];
        push_proj(p);
    }
    {
        let mut p = project("an-org:another-lib", "1.0");
        p.dependencies = vec![(Configuration::empty(), dep_("an-org:a-name:1.0"))];
        push_proj(p);
    }
    {
        let mut p = project("an-org:an-app", "1.0");
        p.dependencies = vec![
            (
                Configuration::empty(),
                dep_("an-org:a-lib:1.0")
                    .add_exclusion(Organization::new("an-org"), ModuleName::new("a-name")),
            ),
            (
                Configuration::empty(),
                dep_("an-org:another-lib:1.0").with_optional(Some(true)),
            ),
        ];
        push_proj(p);
    }
    {
        let mut p = project("an-org:an-app", "1.1");
        p.dependencies = vec![(Configuration::empty(), dep_("an-org:a-lib:1.1"))];
        push_proj(p);
    }
    {
        let mut p = project("an-org:an-app", "1.2");
        p.dependencies = vec![(Configuration::empty(), dep_("an-org:a-lib:1.2"))];
        push_proj(p);
    }

    push_proj(project("an-org:my-lib-1", "1.0.0+build.027"));
    push_proj(project("an-org:my-lib-1", "1.1.0+build.018"));
    push_proj(project("an-org:my-lib-1", "1.2.0"));
    {
        let mut p = project("an-org:my-lib-2", "1.0");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("an-org:my-lib-1:1.0.0+build.027"),
        )];
        push_proj(p);
    }
    {
        let mut p = project("an-org:my-lib-3", "1.0");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("an-org:my-lib-1:1.1.0+build.018"),
        )];
        push_proj(p);
    }
    {
        let mut p = project("an-org:my-lib-3", "1.1");
        p.dependencies = vec![(Configuration::empty(), dep_("an-org:my-lib-1:1.2.0"))];
        push_proj(p);
    }
    {
        let mut p = project("an-org:my-app", "1.0");
        p.dependencies = vec![
            (Configuration::empty(), dep_("an-org:my-lib-2:1.0")),
            (Configuration::empty(), dep_("an-org:my-lib-3:1.0")),
        ];
        push_proj(p);
    }
    {
        let mut p = project("an-org:my-app", "1.1");
        p.dependencies = vec![
            (Configuration::empty(), dep_("an-org:my-lib-2:1.0")),
            (Configuration::empty(), dep_("an-org:my-lib-3:1.1")),
        ];
        push_proj(p);
    }

    // Properties in artifactId
    {
        let mut p = project("acme:${bare.name}-scala", "1.0");
        p.dependencies = vec![(Configuration::empty(), dep_("acme:config:1.3.0"))];
        p.properties = vec![("bare.name".to_owned(), "frobnicator".to_owned())];
        list.push(((mod_("acme:frobnicator-scala"), vc("1.0")), p));
    }
    {
        let mut p = project("acme:frobnicator-parent", "1.0");
        p.properties = vec![("bare.name".to_owned(), "frobnicator".to_owned())];
        list.push(((mod_("acme:frobnicator-parent"), vc("1.0")), p));
    }
    {
        let mut p = project("acme:${bare.name}-utils", "1.0");
        p.dependencies = vec![(
            Configuration::empty(),
            dep_("acme:${project.artifactId}-api:1.0"),
        )];
        p.parent = Some((mod_("acme:frobnicator-parent"), vc("1.0")));
        list.push(((mod_("acme:frobnicator-utils"), vc("1.0")), p));
    }
    list.push((
        (mod_("acme:frobnicator-utils-api"), vc("1.0")),
        project("acme:frobnicator-utils-api", "1.0"),
    ));

    let map: HashMap<(Module, VersionConstraint), Project> = list.into_iter().collect();
    Arc::new(TestRepository::new(map))
}

fn resolve0(
    deps: Vec<Dependency>,
    filter: Option<DependencyFilterFn>,
    force_versions: HashMap<Module, VersionConstraint>,
    force_properties: BTreeMap<String, String>,
) -> Resolution {
    let repo: Arc<dyn Repository> = build_test_repo();
    let repos = vec![repo];
    let fetcher = empty_fetch();

    let res = ResolutionInputs::new()
        .with_root_dependencies(deps)
        .with_filter(filter)
        .with_force_versions(force_versions)
        .with_force_properties(force_properties)
        .with_os_info(ActivationOs::empty());

    ResolutionProcess::new(res).run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                &repos, &fetcher, batch,
            ))
        },
        rustier_core::DEFAULT_MAX_ITERATIONS,
    )
}

fn clear_project_properties(res: &mut Resolution) {
    const PROJ_PROPS: &[&str] = &[
        "pom.groupId",
        "pom.artifactId",
        "pom.version",
        "groupId",
        "artifactId",
        "version",
        "project.groupId",
        "project.artifactId",
        "project.version",
        "project.packaging",
        "project.parent.groupId",
        "project.parent.artifactId",
        "project.parent.version",
        "parent.groupId",
        "parent.artifactId",
        "parent.version",
    ];
    for (_, proj) in res.project_cache_mut().values_mut() {
        proj.properties
            .retain(|(k, _)| !PROJ_PROPS.contains(&k.as_str()));
    }
}

#[test]
fn empty() {
    let res = resolve0(Vec::new(), None, HashMap::new(), BTreeMap::new());
    assert_eq!(res, Resolution::default());
}

#[test]
fn not_found() {
    let dep = dep_("acme:playy:2.4.0");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new());

    let mut err_cache = HashMap::new();
    err_cache.insert(
        dep.module_version_constraint(),
        vec![
            RepositoryFailure::from(RepositoryError::NotFound("Not found".into()))
                .at(build_test_repo().source_match(), Some(0)),
        ],
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies([dep.with_default_configuration()].into_iter().collect())
        .add_to_error_cache(err_cache);

    assert_eq!(res, expected);
}

#[test]
fn missing_pom() {
    let dep = dep_("acme:module-with-missing-pom:1.0.0");
    let res = resolve0(vec![dep], None, HashMap::new(), BTreeMap::new());

    let direct_dep_errors: Vec<_> = res
        .dependencies()
        .iter()
        .filter_map(|d| res.error_cache().get(&d.module_version_constraint()))
        .collect();
    assert!(direct_dep_errors.is_empty());

    assert_eq!(
        res.errors(),
        vec![(
            (mod_("acme:missing-pom"), vc("1.0.0")),
            vec![
                RepositoryFailure::from(RepositoryError::NotFound("Not found".into()))
                    .at(build_test_repo().source_match(), Some(0))
            ]
        )]
    );
}

#[test]
fn parent_cycle() {
    let check = |spec: &str, cycle_mod: &str| {
        let dep = dep_(spec);
        let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new());
        let errors = res.errors();
        let err_keys: Vec<_> = errors.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(err_keys, vec![dep.module_version_constraint()]);
        let failures = &errors[0].1;
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].operation, MetadataOperation::Graph);
        let RepositoryError::Graph(DependencyError::ParentCycle(chain)) = &failures[0].error else {
            panic!("Expected a parent cycle");
        };
        assert!(chain.iter().any(|(module, _)| module == &mod_(cycle_mod)));
    };

    check("acme:self-parent:1.0", "acme:self-parent");
    check("acme:cycle-a:1.0", "acme:cycle-b");
    check("acme:cycle-child:1.0", "acme:cycle-b");
    check("acme:version-cycle:1.0", "acme:version-cycle");
}

#[test]
fn bom_import_cycle() {
    let dep = dep_("acme:bom-cycle-a:1.0");
    let res = resolve0(vec![dep], None, HashMap::new(), BTreeMap::new());
    assert!(res.is_done());
    assert!(res.errors().is_empty());
    assert!(
        res.project_cache()
            .contains_key(&(mod_("acme:bom-cycle-b"), vc("1.0")))
    );
    assert!(
        res.min_dependencies()
            .iter()
            .any(|d| d.module == mod_("acme:config"))
    );
}

#[test]
fn single() {
    let dep = dep_("acme:config:1.3.0");
    let mut res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new())
        .clear_final_dependencies_cache();
    clear_project_properties(&mut res);

    let repo = build_test_repo();
    let proj = project("acme:config", "1.3.0");
    let mut expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [dep.clone().with_default_configuration()]
                .into_iter()
                .collect(),
        );
    expected.project_cache_mut().insert(
        dep.module_version_constraint(),
        (
            ArtifactSourceRef::from(repo as Arc<dyn ArtifactSource>),
            proj,
        ),
    );

    assert_eq!(res, expected);
}

#[test]
fn one_transitive_dependency() {
    let dep = dep_("acme:play:2.4.0");
    let tr_dep = dep_("acme:play-json:2.4.0");
    let mut res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new())
        .clear_final_dependencies_cache();
    clear_project_properties(&mut res);

    let repo: Arc<dyn ArtifactSource> = build_test_repo();
    let mut p1 = project("acme:play", "2.4.0");
    p1.dependencies = vec![(Configuration::empty(), dep_("acme:play-json:2.4.0"))];
    let p2 = project("acme:play-json", "2.4.0");

    let mut expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.clone().with_default_configuration(),
                tr_dep.clone().with_default_configuration(),
            ]
            .into_iter()
            .collect(),
        );
    expected.project_cache_mut().insert(
        dep.module_version_constraint(),
        (ArtifactSourceRef(Arc::clone(&repo)), p1),
    );
    expected.project_cache_mut().insert(
        tr_dep.module_version_constraint(),
        (ArtifactSourceRef(repo), p2),
    );

    assert_eq!(res, expected);
}

#[test]
fn two_transitive_dependencies_with_props() {
    let dep = dep_("acme:play:2.4.1");
    let tr_deps = [dep_("acme:play-json:2.4.0"), dep_("acme:config:1.3.0")];
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();

    let mut expected_deps: HashSet<Dependency> = [dep.clone().with_default_configuration()].into();
    expected_deps.extend(
        tr_deps
            .into_iter()
            .map(Dependency::with_default_configuration),
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep])
        .with_dependencies(expected_deps);

    assert_eq!(res, expected);
}

#[test]
fn exclude() {
    let dep = dep_("acme:play-extra-no-config:2.4.1");
    let tr_deps = [
        dep_("acme:play:2.4.1").add_exclusion(Organization::new("acme"), ModuleName::new("config")),
        dep_("acme:play-json:2.4.0")
            .add_exclusion(Organization::new("acme"), ModuleName::new("config")),
    ];
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();

    let mut expected_deps: HashSet<Dependency> = [dep.clone().with_default_configuration()].into();
    expected_deps.extend(
        tr_deps
            .into_iter()
            .map(Dependency::with_default_configuration),
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep])
        .with_dependencies(expected_deps);

    assert_eq!(res, expected);
}

#[test]
fn exclude_org_wildcard() {
    let dep = dep_("acme:play-extra-no-config-no:2.4.1");
    let tr_deps = [
        dep_("acme:play:2.4.1").add_exclusion(Organization::new("*"), ModuleName::new("config")),
        dep_("acme:play-json:2.4.0")
            .add_exclusion(Organization::new("*"), ModuleName::new("config")),
    ];
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();

    let mut expected_deps: HashSet<Dependency> = [dep.clone().with_default_configuration()].into();
    expected_deps.extend(
        tr_deps
            .into_iter()
            .map(Dependency::with_default_configuration),
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep])
        .with_dependencies(expected_deps);

    assert_eq!(res, expected);
}

#[test]
fn filter() {
    let dep = dep_("hudsucker:mail:10.0");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies([dep.with_default_configuration()].into());
    assert_eq!(res, expected);
}

#[test]
fn parent_dep_mgmt() {
    let dep = dep_("se.ikea:billy:18.0");
    let tr = dep_("acme:play:2.4.0")
        .add_exclusion(Organization::new("acme"), ModuleName::new("play-json"));
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new())
        .clear_caches()
        .clear_dependency_overrides();

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                tr.with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn parent_dependencies() {
    let dep = dep_("org.gnome:panel-legacy:7.0");
    let tr_deps = [dep_("org.gnu:glib:13.4"), dep_("org.gnome:desktop:7.0")];
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();

    let mut expected_deps: HashSet<Dependency> = [dep.clone().with_default_configuration()].into();
    expected_deps.extend(
        tr_deps
            .into_iter()
            .map(Dependency::with_default_configuration),
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep])
        .with_dependencies(expected_deps);
    assert_eq!(res, expected);
}

#[test]
fn parent_version_interval() {
    let dep = dep_("com.example:ranged-child:1.0");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("acme:config:1.3.0").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn properties_in_exclusions() {
    let dep = dep_("com.mailapp:mail-client:2.1");
    let tr = dep_("gov.nsa:secure-pgp:10.0")
        .add_exclusion(Organization::new("*"), ModuleName::new("crypto"));
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                tr.with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn properties_in_artifact_id() {
    let dep = dep_("acme:frobnicator-scala:1.0");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new());

    let proj = &res
        .project_cache()
        .get(&dep.module_version_constraint())
        .expect("project cached")
        .1;
    assert_eq!(proj.module, mod_("acme:frobnicator-scala"));

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("acme:config:1.3.0").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res.clear_caches(), expected);
}

#[test]
fn properties_in_artifact_id_from_parent() {
    let dep = dep_("acme:frobnicator-utils:1.0");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new());

    let proj = &res
        .project_cache()
        .get(&dep.module_version_constraint())
        .expect("project cached")
        .1;
    assert_eq!(proj.module, mod_("acme:frobnicator-utils"));

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("acme:frobnicator-utils-api:1.0").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res.clear_caches(), expected);
}

#[test]
fn properties_in_artifact_id_artifact_names() {
    let dep = dep_("acme:frobnicator-scala:1.0");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new());
    let proj = &res.project_cache()[&dep.module_version_constraint()].1;
    let repo = MavenRepository::central();
    let urls: Vec<String> = repo
        .artifacts(&dep, proj, None)
        .into_iter()
        .map(|(_, a)| a.url)
        .collect();
    assert_eq!(
        urls,
        vec!["https://repo1.maven.org/maven2/acme/frobnicator-scala/1.0/frobnicator-scala-1.0.jar"]
    );
}

#[test]
fn dep_mgmt_in_parent_deps() {
    let dep = dep_("com.thoughtworks.paranamer:paranamer:2.6");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies([dep.with_default_configuration()].into());
    assert_eq!(res, expected);
}

#[test]
fn deps_from_default_profile() {
    let dep = dep_("com.github.dummy:libb:0.3.3");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("org.escalier:librairie-standard:2.11.6").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn deps_from_property_activated_profile() {
    for version in ["0.5.3", "0.5.4", "0.5.5", "0.5.6", "0.5.8"] {
        let dep = Dependency::new(mod_("com.github.dummy:libb"), vc(version));
        let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(vec![dep.clone()])
            .with_dependencies(
                [
                    dep.with_default_configuration(),
                    dep_("org.escalier:librairie-standard:2.11.6").with_default_configuration(),
                ]
                .into(),
            );
        assert_eq!(res, expected, "version {version}");
    }
}

#[test]
fn deps_from_profile_disactivated_by_property_absence() {
    let dep = dep_("com.github.dummy:libb:0.5.7");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies([dep.with_default_configuration()].into());
    assert_eq!(res, expected);
}

#[test]
fn deps_scope_override_from_profile() {
    let dep = dep_("com.github.dummy:libb:0.4.2");
    let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("org.escalier:librairie-standard:2.11.6").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn exclusions_and_optional_should_go_along() {
    let dep = dep_("an-org:an-app:1.0");
    let tr_deps = [
        dep_("an-org:a-lib:1.0")
            .add_exclusion(Organization::new("an-org"), ModuleName::new("a-name")),
        dep_("an-org:another-lib:1.0").with_optional(Some(true)),
        dep_("an-org:a-name:1.0").with_optional(Some(true)),
    ];
    let res = resolve0(
        vec![dep.clone()],
        Some(Arc::new(|_| true)),
        HashMap::new(),
        BTreeMap::new(),
    )
    .clear_caches();

    let mut expected_deps: HashSet<Dependency> = [dep.clone().with_default_configuration()].into();
    expected_deps.extend(
        tr_deps
            .into_iter()
            .map(Dependency::with_default_configuration),
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep])
        .with_dependencies(expected_deps);
    assert_eq!(res, expected);
}

#[test]
fn exclusions_of_dependencies_from_different_paths_should_not_collide() {
    let deps = vec![
        dep_("an-org:an-app:1.0"),
        dep_("an-org:a-lib:1.0").with_optional(Some(true)),
    ];
    let tr_deps = [
        dep_("an-org:a-lib:1.0")
            .add_exclusion(Organization::new("an-org"), ModuleName::new("a-name")),
        dep_("an-org:another-lib:1.0").with_optional(Some(true)),
        dep_("an-org:a-name:1.0").with_optional(Some(true)),
    ];
    let res = resolve0(
        deps.clone(),
        Some(Arc::new(|_| true)),
        HashMap::new(),
        BTreeMap::new(),
    )
    .clear_caches();

    let mut expected_deps: HashSet<Dependency> = deps
        .iter()
        .cloned()
        .map(Dependency::with_default_configuration)
        .collect();
    expected_deps.extend(
        tr_deps
            .into_iter()
            .map(Dependency::with_default_configuration),
    );
    let expected = ResolutionInputs::new()
        .with_root_dependencies(deps)
        .with_dependencies(expected_deps);
    assert_eq!(res, expected);
}

#[test]
fn dependency_overrides() {
    // Direct
    {
        let deps = vec![dep_("an-org:a-name:1.1")];
        let force: HashMap<Module, VersionConstraint> = [(mod_("an-org:a-name"), vc("1.0"))].into();
        let res = resolve0(deps.clone(), None, force.clone(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(deps)
            .with_force_versions(force)
            .with_dependencies([dep_("an-org:a-name:1.0").with_default_configuration()].into());
        assert_eq!(res, expected);
    }

    // Transitive
    {
        let deps = vec![dep_("an-org:an-app:1.1")];
        let force: HashMap<Module, VersionConstraint> = [(mod_("an-org:a-lib"), vc("1.0"))].into();
        let res = resolve0(deps.clone(), None, force.clone(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(deps)
            .with_force_versions(force)
            .with_dependencies(
                [
                    dep_("an-org:an-app:1.1").with_default_configuration(),
                    dep_("an-org:a-lib:1.0").with_default_configuration(),
                    dep_("an-org:a-name:1.0").with_default_configuration(),
                ]
                .into(),
            );
        assert_eq!(res, expected);
    }

    // Wildcard org
    {
        let deps = vec![dep_("an-org:an-app:1.1")];
        let force: HashMap<Module, VersionConstraint> = [(mod_("*:a-lib"), vc("1.0"))].into();
        let res = resolve0(deps.clone(), None, force.clone(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(deps)
            .with_force_versions(force)
            .with_dependencies(
                [
                    dep_("an-org:an-app:1.1").with_default_configuration(),
                    dep_("an-org:a-lib:1.0").with_default_configuration(),
                    dep_("an-org:a-name:1.0").with_default_configuration(),
                ]
                .into(),
            );
        assert_eq!(res, expected);
    }

    // Downgrade dropping transitive
    {
        let deps = vec![dep_("an-org:an-app:1.2")];
        let force: HashMap<Module, VersionConstraint> = [(mod_("an-org:a-lib"), vc("1.1"))].into();
        let res = resolve0(deps.clone(), None, force.clone(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(deps)
            .with_force_versions(force)
            .with_dependencies(
                [
                    dep_("an-org:an-app:1.2").with_default_configuration(),
                    dep_("an-org:a-lib:1.1").with_default_configuration(),
                ]
                .into(),
            );
        assert_eq!(res, expected);
    }
}

#[test]
fn property_parts_and_duplicates() {
    let empty_map: BTreeMap<String, String> = BTreeMap::new();
    let res1 = PropertyExpr::parse("prefix-${missing}-suffix").substitute(&empty_map, false);
    assert_eq!(res1, "prefix-${missing}-suffix");

    let missing_map: BTreeMap<String, String> = [("missing".to_owned(), "value".to_owned())].into();
    let res2 = PropertyExpr::parse("prefix-${missing").substitute(&missing_map, false);
    assert_eq!(res2, "prefix-${missing");

    let mut p1 = Project::new(mod_("acme:dupe-props"), Version::new("1.0"));
    p1.properties = vec![
        ("a".to_owned(), "1".to_owned()),
        ("a".to_owned(), "2".to_owned()),
        ("b".to_owned(), "${a}".to_owned()),
    ];
    let props1 = project_properties(&p1);
    assert_eq!(
        &props1[..3],
        &[
            ("a".to_owned(), "1".to_owned()),
            ("a".to_owned(), "2".to_owned()),
            ("b".to_owned(), "${a}".to_owned()),
        ]
    );
    assert_eq!(
        resolve_properties_map(&props1).get("a").map(String::as_str),
        Some("2")
    );

    let mut p2 = Project::new(mod_("acme:dupe-props"), Version::new("1.0"));
    p2.properties = vec![
        ("a".to_owned(), "1".to_owned()),
        ("a".to_owned(), "${a}2".to_owned()),
    ];
    let props2 = project_properties(&p2);
    assert_eq!(
        &props2[..2],
        &[
            ("a".to_owned(), "1".to_owned()),
            ("a".to_owned(), "${a}2".to_owned()),
        ]
    );
    let lookup = LayeredProperties::new(vec![&props2]);
    assert_eq!(
        lookup
            .lookup("a")
            .map(|e| e.substitute(&lookup, false))
            .as_deref(),
        Some("${a}2")
    );
}

#[test]
fn forced_properties() {
    let deps = vec![dep_("com.github.dummy:libb:0.5.4")];
    let force_props: BTreeMap<String, String> = [("special".to_owned(), "false".to_owned())].into();
    let res = resolve0(deps.clone(), None, HashMap::new(), force_props.clone()).clear_caches();
    let expected = ResolutionInputs::new()
        .with_root_dependencies(deps)
        .with_force_properties(force_props)
        .with_dependencies(
            [dep_("com.github.dummy:libb:0.5.4").with_default_configuration()].into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn merging_transitive_deps() {
    {
        let dep = dep_("an-org:my-app:1.0");
        let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(vec![dep.clone()])
            .with_dependencies(
                [
                    dep.with_default_configuration(),
                    dep_("an-org:my-lib-1:1.1.0+build.018").with_default_configuration(),
                    dep_("an-org:my-lib-2:1.0").with_default_configuration(),
                    dep_("an-org:my-lib-3:1.0").with_default_configuration(),
                ]
                .into(),
            );
        assert_eq!(res, expected);
    }

    {
        let dep = dep_("an-org:my-app:1.1");
        let res = resolve0(vec![dep.clone()], None, HashMap::new(), BTreeMap::new()).clear_caches();
        let expected = ResolutionInputs::new()
            .with_root_dependencies(vec![dep.clone()])
            .with_dependencies(
                [
                    dep.with_default_configuration(),
                    dep_("an-org:my-lib-1:1.2.0").with_default_configuration(),
                    dep_("an-org:my-lib-2:1.0").with_default_configuration(),
                    dep_("an-org:my-lib-3:1.1").with_default_configuration(),
                ]
                .into(),
            );
        assert_eq!(res, expected);
    }
}

#[test]
fn explicitly_non_optional() {
    // rootAndTransitive
    {
        let res = resolve0(
            vec![
                dep_("acme:play-json:2.4.0").with_optional(Some(false)),
                dep_("acme:play:2.4.1"),
            ],
            None,
            HashMap::new(),
            BTreeMap::new(),
        );
        let play_json_deps: Vec<_> = res
            .dependencies()
            .iter()
            .filter(|d| d.module == mod_("acme:play-json"))
            .collect();
        let play_json_min: Vec<_> = res
            .min_dependencies()
            .into_iter()
            .filter(|d| d.module == mod_("acme:play-json"))
            .collect();
        assert_eq!(play_json_deps.len(), 1);
        assert_eq!(play_json_min.len(), 1);
        assert!(play_json_deps[0].optional.is_none());
    }

    // conflicts
    {
        let res = resolve0(
            vec![
                dep_("acme:play:2.4.0").with_optional(Some(false)),
                dep_("acme:play-extra-no-config:2.4.1"),
            ],
            None,
            HashMap::new(),
            BTreeMap::new(),
        );
        let play_min: Vec<_> = res
            .min_dependencies()
            .into_iter()
            .filter(|d| d.module == mod_("acme:play"))
            .collect();
        assert_eq!(play_min.len(), 1);

        let conflicts = Conflict::find(&res, false, false);
        assert_eq!(
            conflicts,
            vec![Conflict {
                module: mod_("acme:play"),
                version: Version::new("2.4.1"),
                wanted_version_constraint: vc("2.4.0"),
                was_excluded: false,
                dependee_module: mod_("acme:play"),
                dependee_version_constraint: vc("2.4.0"),
            }]
        );
    }

    // subset
    {
        let res = resolve0(
            vec![
                dep_("acme:play-json:2.4.0").with_optional(Some(false)),
                dep_("acme:play:2.4.1"),
            ],
            None,
            HashMap::new(),
            BTreeMap::new(),
        );
        let sub_res = res
            .subset(&[
                dep_("acme:play-json:2.4.0").with_optional(Some(false)),
                dep_("acme:play:2.4.1"),
            ])
            .expect("subset");
        let play_json_deps: Vec<_> = sub_res
            .dependencies()
            .iter()
            .filter(|d| d.module == mod_("acme:play-json"))
            .collect();
        let play_json_min: Vec<_> = sub_res
            .min_dependencies()
            .into_iter()
            .filter(|d| d.module == mod_("acme:play-json"))
            .collect();
        assert_eq!(play_json_deps.len(), 1);
        assert_eq!(play_json_min.len(), 1);
    }
}

#[test]
fn boms_global_and_per_dep_override() {
    let mut map = HashMap::new();
    let mut bom_global = project("com.example:global-bom", "1.0.0");
    bom_global.dependency_management = vec![
        (Configuration::empty(), dep_("com.example:lib-a:1.2.3")),
        (Configuration::empty(), dep_("com.example:lib-b:2.0.0")),
    ];
    map.insert((mod_("com.example:global-bom"), vc("1.0.0")), bom_global);

    let mut bom_forced = project("com.example:forced-bom", "1.0.0");
    bom_forced.dependency_management =
        vec![(Configuration::empty(), dep_("com.example:lib-a:1.9.9"))];
    map.insert((mod_("com.example:forced-bom"), vc("1.0.0")), bom_forced);

    let mut lib_a_old = project("com.example:lib-a", "1.2.3");
    lib_a_old.dependencies = vec![(Configuration::empty(), dep_("com.example:lib-b:"))];
    map.insert((mod_("com.example:lib-a"), vc("1.2.3")), lib_a_old);

    let mut lib_a_new = project("com.example:lib-a", "1.9.9");
    lib_a_new.dependencies = vec![(Configuration::empty(), dep_("com.example:lib-b:"))];
    map.insert((mod_("com.example:lib-a"), vc("1.9.9")), lib_a_new);

    map.insert(
        (mod_("com.example:lib-b"), vc("2.0.0")),
        project("com.example:lib-b", "2.0.0"),
    );

    let repo: Arc<dyn Repository> = Arc::new(TestRepository::new(map));
    let repos = vec![repo];
    let fetcher = empty_fetch();

    // Global BOM fills empty version + transitive version from BOM overrides
    let res1 = ResolutionInputs::new()
        .with_boms(vec![BomDependency::new(
            mod_("com.example:global-bom"),
            vc("1.0.0"),
        )])
        .with_root_dependencies(vec![dep_("com.example:lib-a:")]);
    let done1 = ResolutionProcess::new(res1).run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                &repos, &fetcher, batch,
            ))
        },
        rustier_core::DEFAULT_MAX_ITERATIONS,
    );
    assert!(done1.is_done());
    assert!(done1.errors().is_empty());
    assert_eq!(
        done1.retained_versions()[&mod_("com.example:lib-a")],
        Version::new("1.2.3")
    );
    assert_eq!(
        done1.retained_versions()[&mod_("com.example:lib-b")],
        Version::new("2.0.0")
    );

    // Per-dependency BOM with force_override_versions overrides explicit root version
    let root_with_forced_bom = dep_("com.example:lib-a:1.2.3").add_bom(
        BomDependency::new(mod_("com.example:forced-bom"), vc("1.0.0"))
            .with_force_override_versions(true),
    );
    let res2 = ResolutionInputs::new()
        .with_boms(vec![BomDependency::new(
            mod_("com.example:global-bom"),
            vc("1.0.0"),
        )])
        .with_root_dependencies(vec![root_with_forced_bom]);
    let done2 = ResolutionProcess::new(res2).run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                &repos, &fetcher, batch,
            ))
        },
        rustier_core::DEFAULT_MAX_ITERATIONS,
    );
    assert!(done2.is_done());
    assert!(done2.errors().is_empty());
    assert_eq!(
        done2.retained_versions()[&mod_("com.example:lib-a")],
        Version::new("1.9.9")
    );
    assert_eq!(
        done2.retained_versions()[&mod_("com.example:lib-b")],
        Version::new("2.0.0")
    );
}

#[test]
fn latest_integration_picks_highest_across_repositories() {
    let mut map1 = HashMap::new();
    map1.insert(
        (mod_("com.example:multi"), vc("1.2.0-SNAPSHOT")),
        project("com.example:multi", "1.2.0-SNAPSHOT"),
    );
    let mut map2 = HashMap::new();
    map2.insert(
        (mod_("com.example:multi"), vc("1.5.0-SNAPSHOT")),
        project("com.example:multi", "1.5.0-SNAPSHOT"),
    );

    let repo1: Arc<dyn Repository> = Arc::new(TestRepository::with_name("repo1", map1));
    let repo2: Arc<dyn Repository> = Arc::new(TestRepository::with_name("repo2", map2));
    let repos = vec![repo1, repo2];
    let fetcher = empty_fetch();

    let res = ResolutionInputs::new()
        .with_root_dependencies(vec![dep_("com.example:multi:latest.integration")]);
    let done = ResolutionProcess::new(res).run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                &repos, &fetcher, batch,
            ))
        },
        rustier_core::DEFAULT_MAX_ITERATIONS,
    );
    assert!(done.is_done());
    assert!(done.errors().is_empty());
    assert_eq!(
        done.retained_versions()[&mod_("com.example:multi")],
        Version::new("1.5.0-SNAPSHOT")
    );
    let _unused: (
        DependencyManagementKey,
        DependencyManagementValues,
        Overrides,
        BTreeSet<Classifier>,
    ) = (
        DependencyManagementKey::from_dependency(&dep_("a:b:1")),
        DependencyManagementValues::empty(),
        Overrides::empty(),
        BTreeSet::new(),
    );
}

#[test]
fn latest_integration_tie_breaks_by_earliest_repository() {
    let mut map1 = HashMap::new();
    let mut p1 = project("com.example:tied", "1.2-SNAPSHOT");
    p1.dependencies = vec![(Configuration::compile(), dep_("com.example:from-repo1:1.0"))];
    map1.insert((mod_("com.example:tied"), vc("1.2-SNAPSHOT")), p1);
    map1.insert(
        (mod_("com.example:from-repo1"), vc("1.0")),
        project("com.example:from-repo1", "1.0"),
    );

    let mut map2 = HashMap::new();
    let mut p2 = project("com.example:tied", "1.2-SNAPSHOT");
    p2.dependencies = vec![(Configuration::compile(), dep_("com.example:from-repo2:1.0"))];
    map2.insert((mod_("com.example:tied"), vc("1.2-SNAPSHOT")), p2);
    map2.insert(
        (mod_("com.example:from-repo2"), vc("1.0")),
        project("com.example:from-repo2", "1.0"),
    );

    let repo1: Arc<dyn Repository> = Arc::new(TestRepository::with_name("repo1", map1));
    let repo2: Arc<dyn Repository> = Arc::new(TestRepository::with_name("repo2", map2));
    let repos = vec![repo1, repo2];
    let fetcher = empty_fetch();

    let res = ResolutionInputs::new()
        .with_root_dependencies(vec![dep_("com.example:tied:latest.integration")]);
    let done = ResolutionProcess::new(res).run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                &repos, &fetcher, batch,
            ))
        },
        rustier_core::DEFAULT_MAX_ITERATIONS,
    );
    assert!(done.is_done());
    assert!(done.errors().is_empty());
    let mods: HashSet<Module> = done
        .dependencies()
        .iter()
        .map(|d| d.module.clone())
        .collect();
    assert!(mods.contains(&mod_("com.example:from-repo1")));
    assert!(!mods.contains(&mod_("com.example:from-repo2")));
}

#[test]
fn property_substituted_invalid_coordinates_are_rejected() {
    let mut map = HashMap::new();
    let mut bad_org_parent = project("com.example:parent-bad-org", "1.0");
    bad_org_parent.properties = vec![("evil.org".to_owned(), "../../evil".to_owned())];
    bad_org_parent.dependencies = vec![(
        Configuration::compile(),
        Dependency::new(
            Module::new(Organization::new("${evil.org}"), ModuleName::new("foo")),
            vc("1.0"),
        ),
    )];
    map.insert(
        (mod_("com.example:parent-bad-org"), vc("1.0")),
        bad_org_parent,
    );

    let mut bad_ver_parent = project("com.example:parent-bad-ver", "1.0");
    bad_ver_parent.properties = vec![("evil.ver".to_owned(), "1.0\\bad".to_owned())];
    bad_ver_parent.dependencies = vec![(
        Configuration::compile(),
        Dependency::new(mod_("com.example:bar"), vc("${evil.ver}")),
    )];
    map.insert(
        (mod_("com.example:parent-bad-ver"), vc("1.0")),
        bad_ver_parent,
    );

    let repo: Arc<dyn Repository> = Arc::new(TestRepository::new(map));
    let repos = vec![repo];
    let fetcher = empty_fetch();

    for root in [
        dep_("com.example:parent-bad-org:1.0"),
        dep_("com.example:parent-bad-ver:1.0"),
    ] {
        let done =
            ResolutionProcess::new(ResolutionInputs::new().with_root_dependencies(vec![root]))
                .run_sync(
                    |batch| {
                        common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                            &repos, &fetcher, batch,
                        ))
                    },
                    rustier_core::DEFAULT_MAX_ITERATIONS,
                );
        assert!(done.is_done());
        let errs = done.errors();
        assert!(!errs.is_empty());
        assert!(matches!(
            &errs[0].1[0].error,
            RepositoryError::Graph(DependencyError::InvalidCoordinate(_))
        ));
    }

    // MavenRepository validates coordinates before touching ArtifactFetch.
    let maven = rustier_core::maven::MavenRepository::central();
    let invalid_mod = Module {
        organization: Organization::new("../../evil"),
        name: ModuleName::new("foo"),
        attributes: BTreeMap::new(),
    };
    let find_err = common::block_on_ready(maven.find(&invalid_mod, &Version::new("1.0"), &fetcher))
        .unwrap_err();
    assert!(find_err.to_string().contains("invalid '/' character"));
}

#[test]
fn iteration_limit_counts_missing_and_continue_matching_upstream() {
    let mut map = HashMap::new();
    let mut a = project("com.example:hop-a", "1.0");
    a.dependencies = vec![(Configuration::compile(), dep_("com.example:hop-b:1.0"))];
    map.insert((mod_("com.example:hop-a"), vc("1.0")), a);

    let mut b = project("com.example:hop-b", "1.0");
    b.dependencies = vec![(Configuration::compile(), dep_("com.example:hop-c:1.0"))];
    map.insert((mod_("com.example:hop-b"), vc("1.0")), b);

    map.insert(
        (mod_("com.example:hop-c"), vc("1.0")),
        project("com.example:hop-c", "1.0"),
    );

    let repo: Arc<dyn Repository> = Arc::new(TestRepository::new(map));
    let repos = vec![repo];
    let fetcher = empty_fetch();

    let run = |max_iters| {
        ResolutionProcess::new(
            ResolutionInputs::new().with_root_dependencies(vec![dep_("com.example:hop-a:1.0")]),
        )
        .run_sync(
            |batch| {
                common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                    &repos, &fetcher, batch,
                ))
            },
            max_iters,
        )
    };

    // 1st Missing + 1st Continue = 2 iterations: hop-a loaded, hop-b discovered, hop-c not fetched yet.
    let partial = run(2);
    assert!(!partial.is_done());
    assert!(
        partial
            .project_cache()
            .contains_key(&(mod_("com.example:hop-a"), vc("1.0")))
    );
    assert!(
        !partial
            .project_cache()
            .contains_key(&(mod_("com.example:hop-c"), vc("1.0")))
    );

    let complete = run(6);
    assert!(complete.is_done());
    assert!(
        complete
            .project_cache()
            .contains_key(&(mod_("com.example:hop-c"), vc("1.0")))
    );
}

#[test]
fn errors_and_dependency_artifacts_non_classpath_order_are_deterministic() {
    let mut map = HashMap::new();
    map.insert(
        (mod_("com.example:z-mod"), vc("1.0")),
        project("com.example:z-mod", "1.0"),
    );
    map.insert(
        (mod_("com.example:a-mod"), vc("1.0")),
        project("com.example:a-mod", "1.0"),
    );
    let maven_source: rustier_core::ArtifactSourceRef =
        rustier_core::ArtifactSourceRef::new(rustier_core::maven::MavenRepository::central());

    let mut res = ResolutionInputs::new()
        .with_dependencies([dep_("com.example:z-mod:1.0"), dep_("com.example:a-mod:1.0")].into());
    res.project_cache_mut().insert(
        (mod_("com.example:z-mod"), vc("1.0")),
        (maven_source.clone(), project("com.example:z-mod", "1.0")),
    );
    res.project_cache_mut().insert(
        (mod_("com.example:a-mod"), vc("1.0")),
        (maven_source, project("com.example:a-mod", "1.0")),
    );
    let res = res.add_to_error_cache([
        (
            (mod_("com.example:err-z"), vc("1.0")),
            vec!["missing z".into()],
        ),
        (
            (mod_("com.example:err-a"), vc("1.0")),
            vec!["missing a".into()],
        ),
    ]);

    let errs = res.errors();
    assert_eq!(errs.len(), 2);
    assert_eq!(errs[0].0.0, mod_("com.example:err-a"));
    assert_eq!(errs[1].0.0, mod_("com.example:err-z"));

    let arts = res.dependency_artifacts(None, false);
    let mod_names: Vec<&str> = arts
        .iter()
        .map(|(d, _, _)| d.module.name.as_str())
        .collect();
    assert_eq!(mod_names, vec!["a-mod", "z-mod"]);
}

type MultiPassHandler =
    Box<dyn Fn(Option<usize>, &Artifact) -> Result<String, String> + Send + Sync>;

struct MultiPassMockFetch {
    passes: usize,
    calls: Mutex<Vec<(Option<usize>, String)>>,
    handler: MultiPassHandler,
}

impl MultiPassMockFetch {
    fn new<F>(passes: usize, handler: F) -> Self
    where
        F: Fn(Option<usize>, &Artifact) -> Result<String, String> + Send + Sync + 'static,
    {
        Self {
            passes,
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    fn calls(&self) -> Vec<(Option<usize>, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ArtifactFetch for MultiPassMockFetch {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        self.calls
            .lock()
            .unwrap()
            .push((None, artifact.url.clone()));
        Box::pin(std::future::ready(
            (self.handler)(None, &artifact).map_err(RepositoryError::from),
        ))
    }

    fn fetch_passes(&self) -> usize {
        self.passes
    }

    fn fetch_pass<'a>(
        &'a self,
        pass: usize,
        artifact: Artifact,
    ) -> BoxFuture<'a, Result<String, RepositoryError>> {
        self.calls
            .lock()
            .unwrap()
            .push((Some(pass), artifact.url.clone()));
        Box::pin(std::future::ready(
            (self.handler)(Some(pass), &artifact).map_err(RepositoryError::from),
        ))
    }
}

fn minimal_pom(group: &str, artifact: &str, version: &str) -> String {
    format!(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>{group}</groupId>
  <artifactId>{artifact}</artifactId>
  <version>{version}</version>
</project>"#
    )
}

fn metadata_xml(group: &str, artifact: &str, latest: &str, versions: &[&str]) -> String {
    let vers: String = versions
        .iter()
        .map(|v| format!("<version>{v}</version>"))
        .collect::<Vec<_>>()
        .join("");
    format!(
        r#"<metadata>
  <groupId>{group}</groupId>
  <artifactId>{artifact}</artifactId>
  <versioning>
    <latest>{latest}</latest>
    <versions>{vers}</versions>
  </versioning>
</metadata>"#
    )
}

#[test]
fn fetch_one_uses_pass_outer_repo_inner_ordering() {
    let repo1: Arc<dyn Repository> = Arc::new(MavenRepository::new("https://repo1.example/m2"));
    let repo2: Arc<dyn Repository> = Arc::new(MavenRepository::new("https://repo2.example/m2"));
    let repos = vec![repo1, repo2];

    let module = mod_("com.example:demo");
    let constraint = vc("1.0.0");

    // Pass 0 hits repo2 (absent from repo1 in pass 0, even though repo1 would hit in pass 1).
    let fetcher =
        MultiPassMockFetch::new(2, |pass, artifact| match (pass, artifact.url.as_str()) {
            (Some(0), "https://repo2.example/m2/com/example/demo/1.0.0/demo-1.0.0.pom") => {
                Ok(minimal_pom("com.example", "demo", "1.0.0"))
            }
            (Some(1), "https://repo1.example/m2/com/example/demo/1.0.0/demo-1.0.0.pom") => {
                Ok(minimal_pom("com.example", "demo", "1.0.0"))
            }
            (Some(p), url) => Err(format!("pass {p} miss for {url}")),
            (None, url) => Err(format!("unexpected combined fetch for {url}")),
        });

    let (source, proj) = common::block_on_ready(ResolutionProcess::fetch_one(
        &repos,
        &module,
        &constraint,
        &fetcher,
    ))
    .expect("pass 0 on repo2 should succeed");

    assert_eq!(proj.version, Version::new("1.0.0"));
    assert!(source.repr().contains("https://repo2.example/m2"));
    assert_eq!(
        fetcher.calls(),
        vec![
            (
                Some(0),
                "https://repo1.example/m2/com/example/demo/1.0.0/demo-1.0.0.pom".to_owned(),
            ),
            (
                Some(0),
                "https://repo2.example/m2/com/example/demo/1.0.0/demo-1.0.0.pom".to_owned(),
            ),
        ]
    );
}

#[test]
fn fetch_one_returns_last_pass_errors_on_total_failure() {
    let repo1: Arc<dyn Repository> = Arc::new(MavenRepository::new("https://repo1.example/m2"));
    let repo2: Arc<dyn Repository> = Arc::new(MavenRepository::new("https://repo2.example/m2"));
    let repos = vec![repo1, repo2];

    let module = mod_("com.example:missing");
    let constraint = vc("1.0.0");

    let fetcher = MultiPassMockFetch::new(2, |pass, artifact| {
        let p = pass.expect("fetch_one should invoke fetch_pass");
        let repo_tag = if artifact.url.contains("repo1.example") {
            "repo1"
        } else {
            "repo2"
        };
        Err(format!("pass-{p} {repo_tag} error"))
    });

    let errs = common::block_on_ready(ResolutionProcess::fetch_one(
        &repos,
        &module,
        &constraint,
        &fetcher,
    ))
    .expect_err("all passes should fail");

    assert_eq!(
        errs.iter().map(|f| f.error.clone()).collect::<Vec<_>>(),
        vec![
            RepositoryError::Other("pass-1 repo1 error".to_owned()),
            RepositoryError::Other("pass-1 repo2 error".to_owned()),
        ]
    );
}

#[test]
fn fetch_one_latest_integration_discovers_across_repos_and_fetches_pom_multipass() {
    let repo1: Arc<dyn Repository> = Arc::new(MavenRepository::new("https://repo1.example/m2"));
    let repo2: Arc<dyn Repository> = Arc::new(MavenRepository::new("https://repo2.example/m2"));
    let repos = vec![repo1, repo2];

    let module = mod_("com.example:snap");
    let constraint = vc("latest.integration");

    // 1) Discovery runs combined fetch() across all repos; winning POM fetch runs pass 0 -> pass 1 on repo2.
    let fetcher =
        MultiPassMockFetch::new(2, |pass, artifact| match (pass, artifact.url.as_str()) {
            (None, "https://repo1.example/m2/com/example/snap/maven-metadata.xml") => Ok(
                metadata_xml("com.example", "snap", "1.0-SNAPSHOT", &["1.0-SNAPSHOT"]),
            ),
            (None, "https://repo2.example/m2/com/example/snap/maven-metadata.xml") => Ok(
                metadata_xml("com.example", "snap", "2.0-SNAPSHOT", &["2.0-SNAPSHOT"]),
            ),
            (
                Some(0),
                "https://repo2.example/m2/com/example/snap/2.0-SNAPSHOT/snap-2.0-SNAPSHOT.pom",
            ) => Err("pass-0 local miss".to_owned()),
            (
                Some(1),
                "https://repo2.example/m2/com/example/snap/2.0-SNAPSHOT/snap-2.0-SNAPSHOT.pom",
            ) => Ok(minimal_pom("com.example", "snap", "2.0-SNAPSHOT")),
            (Some(p), url) => Err(format!("pass-{p} miss for {url}")),
            (None, url) => Err(format!("combined miss for {url}")),
        });

    let (source, proj) = common::block_on_ready(ResolutionProcess::fetch_one(
        &repos,
        &module,
        &constraint,
        &fetcher,
    ))
    .expect("latest.integration should resolve winning repo2 2.0-SNAPSHOT on pass 1");

    assert_eq!(proj.version, Version::new("2.0-SNAPSHOT"));
    assert!(source.repr().contains("https://repo2.example/m2"));
    assert_eq!(
        fetcher.calls(),
        vec![
            (
                None,
                "https://repo1.example/m2/com/example/snap/maven-metadata.xml".to_owned(),
            ),
            (
                None,
                "https://repo2.example/m2/com/example/snap/maven-metadata.xml".to_owned(),
            ),
            (
                Some(0),
                "https://repo2.example/m2/com/example/snap/2.0-SNAPSHOT/snap-2.0-SNAPSHOT.pom"
                    .to_owned(),
            ),
            (
                Some(0),
                "https://repo2.example/m2/com/example/snap/2.0-SNAPSHOT/maven-metadata.xml"
                    .to_owned(),
            ),
            (
                Some(1),
                "https://repo2.example/m2/com/example/snap/2.0-SNAPSHOT/snap-2.0-SNAPSHOT.pom"
                    .to_owned(),
            ),
        ]
    );

    // 2) If all POM passes fail, Latest::Integration returns the last pass's error at selected_repo_idx.
    let fail_pom_fetcher =
        MultiPassMockFetch::new(2, |pass, artifact| match (pass, artifact.url.as_str()) {
            (None, "https://repo1.example/m2/com/example/snap/maven-metadata.xml") => Ok(
                metadata_xml("com.example", "snap", "1.0-SNAPSHOT", &["1.0-SNAPSHOT"]),
            ),
            (None, "https://repo2.example/m2/com/example/snap/maven-metadata.xml") => Ok(
                metadata_xml("com.example", "snap", "2.0-SNAPSHOT", &["2.0-SNAPSHOT"]),
            ),
            (Some(p), _) => Err(format!("pom pass-{p} failed")),
            (None, url) => Err(format!("combined miss for {url}")),
        });

    let errs = common::block_on_ready(ResolutionProcess::fetch_one(
        &repos,
        &module,
        &constraint,
        &fail_pom_fetcher,
    ))
    .expect_err("all POM passes failed");
    assert_eq!(
        errs,
        [
            RepositoryFailure::from(RepositoryError::Other("pom pass-1 failed".to_owned()))
                .at(repos[1].source_match(), Some(1))
        ]
    );
}

#[test]
fn fetch_one_handles_zero_passes_gracefully() {
    let mut map1 = HashMap::new();
    map1.insert(
        (mod_("com.example:zero"), vc("1.0-SNAPSHOT")),
        project("com.example:zero", "1.0-SNAPSHOT"),
    );
    let repo1: Arc<dyn Repository> = Arc::new(TestRepository::with_name("repo1", map1));
    let repo2: Arc<dyn Repository> = Arc::new(TestRepository::with_name("repo2", HashMap::new()));
    let repos = vec![repo1, repo2];

    let zero_fetcher = MultiPassMockFetch::new(0, |_, _| Err("should not be called".to_owned()));

    let err_exact = common::block_on_ready(ResolutionProcess::fetch_one(
        &repos,
        &mod_("com.example:zero"),
        &vc("1.0-SNAPSHOT"),
        &zero_fetcher,
    ))
    .expect_err("0 passes should fail gracefully for exact constraint");
    assert!(!err_exact.is_empty());

    let err_latest = common::block_on_ready(ResolutionProcess::fetch_one(
        &repos,
        &mod_("com.example:zero"),
        &vc("latest.integration"),
        &zero_fetcher,
    ))
    .expect_err("0 passes should fail gracefully for latest.integration");
    assert_eq!(err_latest.len(), 2);
    assert_eq!(err_latest[0].operation, MetadataOperation::Versions);
    assert_eq!(err_latest[0].source, Some(repos[1].source_match()));
    assert_eq!(err_latest[1].operation, MetadataOperation::Project);
    assert_eq!(err_latest[1].source, Some(repos[0].source_match()));
    assert_eq!(err_latest[1].pass, None);
    assert!(zero_fetcher.calls().is_empty());
}
