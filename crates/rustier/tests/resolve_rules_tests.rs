mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::{MockCache, assert_resolution_clean, dep_, mod_, version_of};
use rustier::{
    AlwaysFail, Conflict, ConstraintReconciliation, DontBumpRootDependencies, ModuleMatcher,
    ModuleMatchers, Repository, ResolutionError, ResolutionParams, Resolve, Rule, RuleResolution,
    SameVersion, Strict, UnsatisfiableRule, UnsatisfiedRule, Version, VersionConstraint,
    repositories,
};

fn base_resolve() -> Resolve<MockCache> {
    Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
}

#[tokio::test]
async fn always_fail_wrong_rule_try_resolve() {
    let rule = AlwaysFail::new(true);
    let params =
        ResolutionParams::new().add_rule(Rule::AlwaysFail(rule), RuleResolution::TryResolve);
    let err = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params)
        .run()
        .await
        .expect_err("expected AlwaysFail to fail");

    match err {
        ResolutionError::UnsatisfiedRule { conflict, .. } => match *conflict {
            UnsatisfiedRule::AlwaysFail { rule: got_rule } => assert_eq!(got_rule, rule),
            other => panic!("unexpected conflict: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn always_fail_rule_try_resolve() {
    let rule = AlwaysFail::new(false);
    let params =
        ResolutionParams::new().add_rule(Rule::AlwaysFail(rule), RuleResolution::TryResolve);
    let err = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params)
        .run()
        .await
        .expect_err("expected AlwaysFail to fail");

    match err {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::NopityNope {
                rule: got_rule,
                conflict,
                ..
            } => {
                assert_eq!(got_rule, rule);
                assert!(matches!(*conflict, UnsatisfiedRule::AlwaysFail { .. }));
            }
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn always_fail_rule_resolution_fail() {
    let rule = AlwaysFail::default();
    let params = ResolutionParams::new().add_rule(Rule::AlwaysFail(rule), RuleResolution::Fail);
    let err = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params)
        .run()
        .await
        .expect_err("expected AlwaysFail to fail");

    match err {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                rule: got_rule,
                conflict,
                ..
            } => {
                assert_eq!(got_rule, Rule::AlwaysFail(rule));
                assert!(matches!(conflict, UnsatisfiedRule::AlwaysFail { .. }));
            }
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn same_version_rule_explicit_and_glob() {
    let params_explicit = ResolutionParams::new()
        .with_scala_version("2.12.7")
        .add_rule(
            Rule::SameVersion(SameVersion::from_modules([
                mod_("com.fasterxml.jackson.core:jackson-annotations"),
                mod_("com.fasterxml.jackson.core:jackson-core"),
                mod_("com.fasterxml.jackson.core:jackson-databind"),
            ])),
            RuleResolution::TryResolve,
        );

    let res1 = base_resolve()
        .add_dependencies([dep_("sh.almond:scala-kernel_2.12.7:0.2.2")])
        .add_repositories([Arc::new(repositories::jitpack()) as Arc<dyn Repository>])
        .with_resolution_params(params_explicit.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res1, &params_explicit);

    let jackson_versions: BTreeSet<String> = [
        "com.fasterxml.jackson.core:jackson-annotations",
        "com.fasterxml.jackson.core:jackson-core",
        "com.fasterxml.jackson.core:jackson-databind",
    ]
    .into_iter()
    .filter_map(|m| version_of(&res1, &mod_(m)))
    .collect();
    assert_eq!(jackson_versions.len(), 1);

    let params_glob = ResolutionParams::new()
        .with_scala_version("2.12.7")
        .add_rule(
            Rule::SameVersion(SameVersion::from_modules([mod_(
                "com.fasterxml.jackson.core:jackson-*",
            )])),
            RuleResolution::TryResolve,
        );
    let res2 = base_resolve()
        .add_dependencies([dep_("sh.almond:scala-kernel_2.12.7:0.2.2")])
        .add_repositories([Arc::new(repositories::jitpack()) as Arc<dyn Repository>])
        .with_resolution_params(params_glob.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res2, &params_glob);
}

#[tokio::test]
async fn strict_rule_fail_and_for_roots() {
    let rule = Strict::default();
    let params = ResolutionParams::new().add_rule(Rule::Strict(rule.clone()), RuleResolution::Fail);
    let err = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .expect_err("expected strict rule to fail");

    match err {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                rule: got_rule,
                conflict: UnsatisfiedRule::EvictedDependencies { .. },
                ..
            } => assert_eq!(got_rule, Rule::Strict(rule.clone())),
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    }

    let err_roots = base_resolve()
        .add_dependencies([
            dep_("org.typelevel:cats-effect_2.11:1.3.1"),
            dep_("org.typelevel:cats-core_2.11:1.5.0"),
        ])
        .with_resolution_params(params)
        .run()
        .await
        .expect_err("expected strict rule on roots to fail");

    let evicted = match err_roots {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                conflict: UnsatisfiedRule::EvictedDependencies { evicted, .. },
                ..
            } => evicted
                .into_iter()
                .map(|c| c.conflict())
                .collect::<Vec<_>>(),
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    };
    assert_eq!(
        evicted,
        vec![Conflict {
            module: mod_("org.typelevel:cats-core_2.11"),
            version: Version::new("1.6.0"),
            wanted_version_constraint: VersionConstraint::new("1.5.0"),
            was_excluded: false,
            dependee_module: mod_("org.typelevel:cats-core_2.11"),
            dependee_version_constraint: VersionConstraint::new("1.5.0"),
        }]
    );
}

#[tokio::test]
async fn strict_rule_intervals_and_ignore_if_forced_version() {
    let mut exclude = BTreeSet::new();
    exclude.insert(ModuleMatcher::new("org.scala-lang", "*"));
    let rule = Strict::new(
        [ModuleMatcher::all()].into_iter().collect(),
        exclude.clone(),
    );
    let params = ResolutionParams::new().add_rule(Rule::Strict(rule), RuleResolution::Fail);

    let err = base_resolve()
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M4"),
            dep_("com.chuusai:shapeless_2.12:[2.3.3,2.3.4)"),
        ])
        .with_resolution_params(params)
        .run()
        .await
        .expect_err("expected strict interval conflict");

    let evicted = match err {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                conflict: UnsatisfiedRule::EvictedDependencies { evicted, .. },
                ..
            } => evicted
                .into_iter()
                .map(|c| c.conflict())
                .collect::<Vec<_>>(),
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    };
    assert_eq!(
        evicted,
        vec![Conflict {
            module: mod_("com.chuusai:shapeless_2.12"),
            version: Version::new("2.3.4-M1"),
            wanted_version_constraint: VersionConstraint::new("2.3.2"),
            was_excluded: false,
            dependee_module: mod_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12"),
            dependee_version_constraint: VersionConstraint::new("1.2.0-M4"),
        }]
    );

    let params_ignored = ResolutionParams::new()
        .add_rule(
            Rule::Strict(Strict::new(
                [ModuleMatcher::all()].into_iter().collect(),
                exclude.clone(),
            )),
            RuleResolution::Fail,
        )
        .add_force_version([(
            mod_("com.chuusai:shapeless_2.12"),
            VersionConstraint::new("2.3.3"),
        )]);
    let res = base_resolve()
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M4"),
            dep_("com.chuusai:shapeless_2.12:[2.3.3,2.3.4)"),
        ])
        .with_resolution_params(params_ignored.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res, &params_ignored);

    let params_not_ignored = ResolutionParams::new()
        .add_rule(
            Rule::Strict(
                Strict::new([ModuleMatcher::all()].into_iter().collect(), exclude)
                    .with_ignore_if_forced_version(false),
            ),
            RuleResolution::Fail,
        )
        .add_force_version([(
            mod_("com.chuusai:shapeless_2.12"),
            VersionConstraint::new("2.3.3"),
        )]);
    let err_not_ignored = base_resolve()
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M4"),
            dep_("com.chuusai:shapeless_2.12:[2.3.3,2.3.4)"),
        ])
        .with_resolution_params(params_not_ignored)
        .run()
        .await
        .expect_err("expected strict error when ignore_if_forced_version=false");

    let evicted2 = match err_not_ignored {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                conflict: UnsatisfiedRule::EvictedDependencies { evicted, .. },
                ..
            } => evicted
                .into_iter()
                .map(|c| c.conflict())
                .collect::<Vec<_>>(),
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    };
    assert_eq!(
        evicted2,
        vec![Conflict {
            module: mod_("com.chuusai:shapeless_2.12"),
            version: Version::new("2.3.3"),
            wanted_version_constraint: VersionConstraint::new("2.3.2"),
            was_excluded: false,
            dependee_module: mod_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12"),
            dependee_version_constraint: VersionConstraint::new("1.2.0-M4"),
        }]
    );
}

#[tokio::test]
async fn strict_via_reconciliation_and_semver_reconciliation() {
    let params_strict = ResolutionParams::new()
        .add_reconciliation([(ModuleMatchers::all(), ConstraintReconciliation::Strict)]);
    let err_cli = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params_strict.clone())
        .run()
        .await
        .expect_err("expected strict reconciliation failure");
    assert!(matches!(
        err_cli,
        ResolutionError::UnsatisfiableRule(u)
            if matches!(
                *u,
                UnsatisfiableRule::StrictRule {
                    conflict: UnsatisfiedRule::EvictedDependencies { .. },
                    ..
                }
            )
    ));

    let bom = dep_("org.apache.logging.log4j:log4j-bom:2.23.1");
    let err_strict_bom = base_resolve()
        .add_bom(bom.module.clone(), bom.version_constraint.clone())
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.11:1.2.0-M11"),
            dep_("io.argonaut:argonaut_2.11:6.1"),
            dep_("org.apache.logging.log4j:log4j-api"),
        ])
        .with_resolution_params(params_strict)
        .run()
        .await
        .expect_err("expected strict conflict");
    let evicted_mods: BTreeSet<_> = match err_strict_bom {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                conflict: UnsatisfiedRule::EvictedDependencies { evicted, .. },
                ..
            } => evicted.into_iter().map(|c| c.conflict().module).collect(),
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    };
    assert_eq!(
        evicted_mods,
        [
            mod_("io.argonaut:argonaut_2.11"),
            mod_("org.scala-lang:scala-library")
        ]
        .into_iter()
        .collect()
    );

    let params_semver = ResolutionParams::new()
        .add_reconciliation([(ModuleMatchers::all(), ConstraintReconciliation::SemVer)]);
    let err_semver = base_resolve()
        .add_bom(bom.module.clone(), bom.version_constraint.clone())
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.11:1.2.0-M11"),
            dep_("io.argonaut:argonaut_2.11:6.1"),
            dep_("org.apache.logging.log4j:log4j-api"),
        ])
        .with_resolution_params(params_semver.clone())
        .run()
        .await
        .expect_err("expected semver conflict");
    let evicted_semver = match err_semver {
        ResolutionError::UnsatisfiableRule(u) => match *u {
            UnsatisfiableRule::StrictRule {
                conflict: UnsatisfiedRule::EvictedDependencies { evicted, .. },
                ..
            } => evicted
                .into_iter()
                .map(|c| c.conflict())
                .collect::<Vec<_>>(),
            other => panic!("unexpected unsatisfiable rule: {other:?}"),
        },
        other => panic!("unexpected error: {other:?}"),
    };
    assert_eq!(
        evicted_semver,
        vec![Conflict {
            module: mod_("io.argonaut:argonaut_2.11"),
            version: Version::new("6.2.3"),
            wanted_version_constraint: VersionConstraint::new("6.1"),
            was_excluded: false,
            dependee_module: mod_("io.argonaut:argonaut_2.11"),
            dependee_version_constraint: VersionConstraint::new("6.1"),
        }]
    );

    let res_ok = base_resolve()
        .add_bom(bom.module, bom.version_constraint)
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.11:1.2.0-M11"),
            dep_("io.argonaut:argonaut_2.11:6.2"),
            dep_("org.apache.logging.log4j:log4j-api"),
        ])
        .with_resolution_params(params_semver.clone())
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_resolution_clean(&res_ok, &params_semver);
}

#[tokio::test]
async fn dont_bump_root_dependencies() {
    let bom = dep_("org.apache.logging.log4j:log4j-bom:2.23.1");
    let params = ResolutionParams::new().add_rule(
        Rule::DontBumpRootDependencies(DontBumpRootDependencies::default()),
        RuleResolution::TryResolve,
    );
    let res = base_resolve()
        .add_bom(bom.module, bom.version_constraint)
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M9"),
            dep_("com.chuusai:shapeless_2.12:2.3.2"),
            dep_("org.apache.logging.log4j:log4j-api"),
        ])
        .with_resolution_params(params)
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(
        version_of(&res, &mod_("com.chuusai:shapeless_2.12")),
        Some("2.3.2".to_owned())
    );

    let mut excl = BTreeSet::new();
    excl.insert(ModuleMatcher::new("org.scala-lang", "scala-library"));
    let params_excl = ResolutionParams::new().add_rule(
        Rule::DontBumpRootDependencies(DontBumpRootDependencies::new(ModuleMatchers::new(excl))),
        RuleResolution::TryResolve,
    );
    let res_excl = base_resolve()
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M9"),
            dep_("com.chuusai:shapeless_2.12:2.3.2"),
            dep_("org.scala-lang:scala-library:2.12.1"),
        ])
        .with_resolution_params(params_excl)
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(
        version_of(&res_excl, &mod_("com.chuusai:shapeless_2.12")),
        Some("2.3.2".to_owned())
    );
    assert_eq!(
        version_of(&res_excl, &mod_("org.scala-lang:scala-library")),
        Some("2.12.6".to_owned())
    );
}

#[tokio::test]
async fn warn_rules_collect_warnings_without_failing() {
    let params_always = ResolutionParams::new().add_rule(
        Rule::AlwaysFail(AlwaysFail::default()),
        RuleResolution::Warn,
    );
    let (res_always, warnings_always) = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params_always.clone())
        .run()
        .await
        .unwrap()
        .into_parts();
    assert_resolution_clean(&res_always, &params_always);
    assert_eq!(
        warnings_always,
        vec![UnsatisfiedRule::AlwaysFail {
            rule: AlwaysFail::default(),
        }]
    );

    let res_ok = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .with_resolution_params(params_always)
        .run()
        .await;
    assert!(res_ok.is_ok());

    let mut exclude = BTreeSet::new();
    exclude.insert(ModuleMatcher::new("org.scala-lang", "*"));
    let strict_warn = Strict::new([ModuleMatcher::all()].into_iter().collect(), exclude);
    let params_strict =
        ResolutionParams::new().add_rule(Rule::Strict(strict_warn), RuleResolution::Warn);
    let (res_strict, warnings_strict) = base_resolve()
        .add_dependencies([
            dep_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M4"),
            dep_("com.chuusai:shapeless_2.12:2.3.3"),
        ])
        .with_resolution_params(params_strict.clone())
        .run()
        .await
        .unwrap()
        .into_parts();
    assert_resolution_clean(&res_strict, &params_strict);
    assert_eq!(warnings_strict.len(), 1);
    assert!(matches!(
        &warnings_strict[0],
        UnsatisfiedRule::EvictedDependencies { evicted, .. } if !evicted.is_empty()
    ));
}
