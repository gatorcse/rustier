use std::collections::BTreeSet;
use std::sync::Arc;

use rustier::core::{ArtifactSource, Authentication, Module, ModuleName, Organization};
use rustier::{
    AlwaysFail, ConstraintReconciliation, DontBumpRootDependencies, FileCache, LocalRepositories,
    ModuleMatcher, ModuleMatchers, ParseError, Repositories, Resolve, Rule, RuleResolution,
    SameVersion, Strict, default_repositories_from_str, parse_dependency, parse_reconciliation,
    parse_repositories, parse_repository, parse_rule, parse_rules,
};

fn m(s: &str) -> Module {
    let (org, name) = s.split_once(':').expect("org:name");
    Module::new(Organization::new(org), ModuleName::new(name))
}

fn mm(s: &str) -> ModuleMatcher {
    let (org, name) = s.split_once(':').expect("org:name");
    ModuleMatcher::new(org, name)
}

#[test]
fn repository_parser_shorthands() {
    assert_eq!(
        parse_repository("central").unwrap(),
        Repositories::central()
    );
    assert_eq!(
        parse_repository("central:maven-snapshots").unwrap(),
        Repositories::central_maven_snapshots()
    );
    assert_eq!(
        parse_repository("central:foo").unwrap(),
        Repositories::central_repository("foo")
    );
    assert_eq!(
        parse_repository("bintray:scalameta/maven").unwrap(),
        Repositories::bintray("scalameta/maven")
    );
    assert_eq!(
        parse_repository("bintray:scalameta").unwrap(),
        Repositories::bintray("scalameta/maven")
    );
    assert_eq!(
        parse_repository("typesafe:releases").unwrap(),
        Repositories::typesafe("releases")
    );
    assert_eq!(
        parse_repository("scala-nightlies").unwrap(),
        Repositories::scala_integration()
    );
    assert_eq!(
        parse_repository("scala-integration").unwrap(),
        Repositories::scala_integration()
    );
    assert_eq!(
        parse_repository("jitpack").unwrap(),
        Repositories::jitpack()
    );
    assert_eq!(
        parse_repository("clojars").unwrap(),
        Repositories::clojars()
    );
    assert_eq!(
        parse_repository("jcenter").unwrap(),
        Repositories::jcenter()
    );
    assert_eq!(parse_repository("google").unwrap(), Repositories::google());
    assert_eq!(
        parse_repository("gcs").unwrap(),
        Repositories::central_gcs()
    );
    assert_eq!(
        parse_repository("gcs-eu").unwrap(),
        Repositories::central_gcs_eu()
    );
    assert_eq!(
        parse_repository("gcs-asia").unwrap(),
        Repositories::central_gcs_asia()
    );
    assert_eq!(
        parse_repository("apache:snapshots").unwrap(),
        Repositories::apache("snapshots")
    );
    assert_eq!(
        parse_repository("apache:releases").unwrap(),
        Repositories::apache("releases")
    );
    let ivy_err = parse_repository("ivy:http://repo/[defaultPattern]").unwrap_err();
    assert!(matches!(ivy_err, ParseError::UnsupportedRepository { .. }));
    assert!(matches!(
        parse_repository("ivy2local").unwrap_err(),
        ParseError::UnsupportedRepository { .. }
    ));
}

#[test]
fn platform_repository_parser_local_and_auth() {
    assert_eq!(
        parse_repository("m2Local").unwrap(),
        LocalRepositories::maven2_local()
    );
    assert_eq!(
        parse_repository("m2local").unwrap(),
        LocalRepositories::maven2_local()
    );
    assert_eq!(
        parse_repository("https://repo1.maven.org/maven2").unwrap(),
        Repositories::central()
    );

    let with_pass = parse_repository(
        "https://aws:pass@domain.d.codeartifact.us-east-1.amazonaws.com/maven/dir",
    )
    .unwrap();
    assert_eq!(
        with_pass.root_url(),
        "https://domain.d.codeartifact.us-east-1.amazonaws.com/maven/dir"
    );
    assert_eq!(
        with_pass.authentication,
        Some(Authentication::from_user_pass("aws", "pass"))
    );

    let without_pass =
        parse_repository("https://aws@domain.d.codeartifact.us-east-1.amazonaws.com/maven/dir")
            .unwrap();
    assert_eq!(
        without_pass.root_url(),
        "https://domain.d.codeartifact.us-east-1.amazonaws.com/maven/dir"
    );
    assert_eq!(
        without_pass.authentication,
        Some(Authentication::from_user("aws"))
    );

    let http_auth = parse_repository("http://user:pw@localhost:8080/maven").unwrap();
    let mut expected_http = Authentication::from_user_pass("user", "pw");
    expected_http.https_only = false;
    assert_eq!(http_auth.root_url(), "http://localhost:8080/maven");
    assert_eq!(http_auth.authentication, Some(expected_http));
}

#[tokio::test]
async fn parse_local_directory_repository_becomes_file_url() {
    let dir = tempfile::TempDir::new().unwrap();
    let dir_str = dir.path().to_str().unwrap();

    let repo = parse_repository(dir_str).unwrap();
    assert!(
        repo.root_url().starts_with("file:///"),
        "expected file:/// URL, got {}",
        repo.root_url()
    );

    let file_path = dir.path().join("not-a-dir.txt");
    std::fs::write(&file_path, b"hello").unwrap();
    assert!(parse_repository(file_path.to_str().unwrap()).is_err());

    let pom_dir = dir.path().join("com/example/local-lib/1.0.0");
    std::fs::create_dir_all(&pom_dir).unwrap();
    std::fs::write(
        pom_dir.join("local-lib-1.0.0.pom"),
        br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>local-lib</artifactId>
  <version>1.0.0</version>
</project>
"#,
    )
    .unwrap();

    let cache_dir = tempfile::TempDir::new().unwrap();
    let res = Resolve::with_cache(FileCache::with_location(cache_dir.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::new(repo)])
        .add_dependencies([parse_dependency("com.example:local-lib:1.0.0", "2.13.16").unwrap()])
        .run()
        .await
        .unwrap();
    assert!(res.errors().is_empty());
    assert_eq!(res.project_cache.len(), 1);
}

#[test]
fn repositories_default_expansion_and_errors() {
    let defaults: Vec<Arc<dyn rustier::Repository>> = vec![Arc::new(Repositories::central())];
    let parsed = parse_repositories(&["default", "jitpack"], Some(&defaults)).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].repr(), Repositories::central().repr());
    assert_eq!(parsed[1].repr(), Repositories::jitpack().repr());

    assert!(matches!(
        parse_repositories(&["default"], None).unwrap_err(),
        ParseError::InvalidRepository { .. }
    ));
    let multi_repo_err = parse_repositories(&["bad", "also-bad"], None).unwrap_err();
    assert!(matches!(multi_repo_err, ParseError::Multiple { .. }));
    assert_eq!(multi_repo_err.flatten().len(), 2);

    let default_str_err = default_repositories_from_str("bad|also-bad").unwrap_err();
    assert_eq!(default_str_err.flatten().len(), 2);
}

#[test]
fn reconciliation_parser() {
    let parsed = parse_reconciliation(
        &[
            "*:*:strict",
            "com.example:foo:relaxed",
            "org.typelevel::cats-core:semver",
        ],
        "2.13.16",
    )
    .unwrap();
    assert_eq!(parsed.len(), 3);
    assert_eq!(
        parsed[0],
        (ModuleMatchers::all(), ConstraintReconciliation::Strict)
    );
    assert_eq!(
        parsed[1],
        (
            ModuleMatchers::only("com.example", "foo"),
            ConstraintReconciliation::Relaxed
        )
    );
    assert_eq!(
        parsed[2],
        (
            ModuleMatchers::only("org.typelevel", "cats-core_2.13"),
            ConstraintReconciliation::SemVer
        )
    );

    assert!(matches!(
        parse_reconciliation(&["*:*:bogus"], "2.13.16").unwrap_err(),
        ParseError::InvalidReconciliation { .. }
    ));
}

#[test]
fn rule_parser_always_fail() {
    assert_eq!(
        parse_rule("AlwaysFail", RuleResolution::TryResolve),
        Ok((
            Rule::AlwaysFail(AlwaysFail::default()),
            RuleResolution::TryResolve
        ))
    );
    assert!(matches!(
        parse_rule("AlwaysFailz", RuleResolution::TryResolve).unwrap_err(),
        ParseError::InvalidRule { .. }
    ));
}

#[test]
fn rule_parser_same_version() {
    assert_eq!(
        parse_rule(
            "SameVersion(com.michael:jackson-core)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([m("com.michael:jackson-core")])),
            RuleResolution::TryResolve
        ))
    );
    assert!(parse_rule("SameVersion()", RuleResolution::TryResolve).is_err());
    assert_eq!(
        parse_rule(
            "SameVersion(com.michael:jackson-core, com.michael:jackson-databind)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([
                m("com.michael:jackson-core"),
                m("com.michael:jackson-databind"),
            ])),
            RuleResolution::TryResolve
        ))
    );
    assert_eq!(
        parse_rule(
            "SameVersion(com.michael:jackson-core,com.michael:jackson-databind)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([
                m("com.michael:jackson-core"),
                m("com.michael:jackson-databind"),
            ])),
            RuleResolution::TryResolve
        ))
    );
    assert_eq!(
        parse_rule(
            "SameVersion(com.michael:jackson-*)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([m("com.michael:jackson-*")])),
            RuleResolution::TryResolve
        ))
    );
}

#[test]
fn rule_parser_strict() {
    assert_eq!(
        parse_rule("Strict", RuleResolution::TryResolve),
        Ok((Rule::Strict(Strict::default()), RuleResolution::TryResolve))
    );
    assert_eq!(
        parse_rule("Strict()", RuleResolution::TryResolve),
        Ok((Rule::Strict(Strict::default()), RuleResolution::TryResolve))
    );
    assert_eq!(
        parse_rule("Strict(org:name)", RuleResolution::TryResolve),
        Ok((
            Rule::Strict(Strict::new(
                [mm("org:name")].into_iter().collect(),
                BTreeSet::new()
            )),
            RuleResolution::TryResolve
        ))
    );
    assert_eq!(
        parse_rule(
            "Strict(org:*, !org:name, !org:foo)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::Strict(Strict::new(
                [mm("org:*")].into_iter().collect(),
                [mm("org:name"), mm("org:foo")].into_iter().collect(),
            )),
            RuleResolution::TryResolve
        ))
    );
}

#[test]
fn rule_parser_explicit_resolution_and_rules_lists() {
    assert_eq!(
        parse_rule(
            "resolve:SameVersion(com.michael:jackson-core)",
            RuleResolution::Fail
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([m("com.michael:jackson-core")])),
            RuleResolution::TryResolve
        ))
    );
    assert_eq!(
        parse_rule(
            "fail:SameVersion(com.michael:jackson-core)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([m("com.michael:jackson-core")])),
            RuleResolution::Fail
        ))
    );
    assert_eq!(
        parse_rule(
            "warn:SameVersion(com.michael:jackson-core)",
            RuleResolution::TryResolve
        ),
        Ok((
            Rule::SameVersion(SameVersion::from_modules([m("com.michael:jackson-core")])),
            RuleResolution::Warn
        ))
    );

    assert_eq!(
        parse_rules("AlwaysFail, AlwaysFail", RuleResolution::TryResolve),
        Ok(vec![
            (
                Rule::AlwaysFail(AlwaysFail::default()),
                RuleResolution::TryResolve
            ),
            (
                Rule::AlwaysFail(AlwaysFail::default()),
                RuleResolution::TryResolve
            ),
        ])
    );
    assert_eq!(
        parse_rules("DontBumpRootDependencies", RuleResolution::TryResolve),
        Ok(vec![(
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::default()),
            RuleResolution::TryResolve
        )])
    );
    assert_eq!(
        parse_rules("DontBumpRootDependencies()", RuleResolution::TryResolve),
        Ok(vec![(
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::default()),
            RuleResolution::TryResolve
        )])
    );
    assert_eq!(
        parse_rules(
            "DontBumpRootDependencies(exclude=[])",
            RuleResolution::TryResolve
        ),
        Ok(vec![(
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::default()),
            RuleResolution::TryResolve
        )])
    );
    assert_eq!(
        parse_rules(
            "DontBumpRootDependencies(exclude=[], include=[])",
            RuleResolution::TryResolve
        ),
        Ok(vec![(
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::default()),
            RuleResolution::TryResolve
        )])
    );
    assert_eq!(
        parse_rules(
            "DontBumpRootDependencies(exclude=[org.scala-lang:*], include=[])",
            RuleResolution::TryResolve
        ),
        Ok(vec![(
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::new(ModuleMatchers::new(
                [mm("org.scala-lang:*")].into_iter().collect()
            ))),
            RuleResolution::TryResolve
        )])
    );
    assert_eq!(
        parse_rules(
            "DontBumpRootDependencies(exclude=[org.scala-lang:*], include=[org.scala-lang:scala-library])",
            RuleResolution::TryResolve
        ),
        Ok(vec![(
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::new(
                ModuleMatchers::with_include_and_default(
                    [mm("org.scala-lang:*")].into_iter().collect(),
                    [mm("org.scala-lang:scala-library")].into_iter().collect(),
                    true
                )
            )),
            RuleResolution::TryResolve
        )])
    );
    assert_eq!(
        parse_rules(
            "DontBumpRootDependencies, SameVersion(com.michael:jackson-core), SameVersion(com.a:b,com.a:c,com.a:d)",
            RuleResolution::TryResolve
        ),
        Ok(vec![
            (
                Rule::DontBumpRootDependencies(DontBumpRootDependencies::default()),
                RuleResolution::TryResolve
            ),
            (
                Rule::SameVersion(SameVersion::from_modules([m("com.michael:jackson-core")])),
                RuleResolution::TryResolve
            ),
            (
                Rule::SameVersion(SameVersion::from_modules([
                    m("com.a:b"),
                    m("com.a:c"),
                    m("com.a:d")
                ])),
                RuleResolution::TryResolve
            ),
        ])
    );

    assert!(matches!(
        parse_rules("AlwaysFail, AlwaysFailzzz", RuleResolution::TryResolve).unwrap_err(),
        ParseError::InvalidRule { .. }
    ));
    assert!(parse_rules("AlwaysFail, AlwaysFail zzz", RuleResolution::TryResolve).is_err());
    assert!(
        parse_rules(
            "DontBumpRootDependencies, SameVersion(com.michael:jackson-core)zzz",
            RuleResolution::TryResolve
        )
        .is_err()
    );
}

#[test]
fn coordinate_parse_wrappers_and_error_conversions() {
    use rustier::{
        Configuration, CoursierError, Dependency, parse_dependency_params,
        parse_dependency_with_config, parse_java_or_scala_dependency_params,
        parse_java_or_scala_module, parse_module, parse_module_version,
    };

    fn assert_std_error<E: std::error::Error>(_: &E) {}

    let mod_err = parse_module("bad", "2.13.16").unwrap_err();
    assert_std_error(&mod_err);
    assert!(matches!(mod_err, ParseError::Coordinate(_)));

    let jsm_err = parse_java_or_scala_module("bad").unwrap_err();
    assert!(matches!(jsm_err, ParseError::Coordinate(_)));

    let mv_err = parse_module_version("bad", "2.13.16").unwrap_err();
    assert!(matches!(mv_err, ParseError::Coordinate(_)));

    let dep_err = parse_dependency("bad", "2.13.16").unwrap_err();
    assert!(matches!(dep_err, ParseError::Coordinate(_)));

    let dep_cfg_err =
        parse_dependency_with_config("bad", "2.13.16", Configuration::compile()).unwrap_err();
    assert!(matches!(dep_cfg_err, ParseError::Coordinate(_)));

    let dep_params_err =
        parse_dependency_params("bad", "2.13.16", Configuration::compile()).unwrap_err();
    assert!(matches!(dep_params_err, ParseError::Coordinate(_)));

    let jsd_err =
        parse_java_or_scala_dependency_params("bad", Configuration::compile()).unwrap_err();
    assert!(matches!(jsd_err, ParseError::Coordinate(_)));

    // `?` conversion from both rustier::ParseError and rustier_core::ParseError into CoursierError.
    fn via_parse_wrapper() -> Result<Dependency, CoursierError> {
        Ok(parse_dependency("bad", "2.13.16")?)
    }
    fn via_from_str() -> Result<Dependency, CoursierError> {
        Ok("bad".parse()?)
    }
    assert!(matches!(
        via_parse_wrapper().unwrap_err(),
        CoursierError::Parse(ParseError::Coordinate(_))
    ));
    assert!(matches!(
        via_from_str().unwrap_err(),
        CoursierError::Parse(ParseError::Coordinate(_))
    ));
}
