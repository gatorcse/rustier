mod common;

use std::sync::Arc;

use common::{MockCache, assert_resolution_clean, dep_, mod_, version_of};
use rustier::core::{Module, ModuleName, Organization};
use rustier::versions::Latest;
use rustier::{
    Repositories, Repository, ResolutionError, ResolutionParams, Resolve, VersionConstraint,
};

fn base_resolve() -> Resolve<MockCache> {
    Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories(vec![Arc::new(Repositories::central())])
}

#[tokio::test]
async fn resolve_simple_and_blocking() {
    let res = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &ResolutionParams::new());

    let blocking_res = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run_blocking()
        .unwrap();
    assert_eq!(blocking_res.retained_versions(), res.retained_versions());
}

#[tokio::test]
async fn resolve_simple_sttp_with_forced_scala_3() {
    let params = ResolutionParams::new().with_scala_version("3.0.0-RC1");
    let res = base_resolve()
        .add_dependencies([dep_("com.softwaremill.sttp.client3:core_3.0.0-RC1:3.1.7")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("org.scala-lang:scala3-library_3.0.0-RC1")),
        Some("3.0.0-RC1".to_owned())
    );
}

#[tokio::test]
async fn resolve_force_scala_version() {
    let params = ResolutionParams::new().with_scala_version("2.12.7");
    let res = base_resolve()
        .add_dependencies([dep_("sh.almond:scala-kernel_2.12.7:0.2.2")])
        .add_repositories([Arc::new(Repositories::jitpack()) as Arc<dyn Repository>])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("org.scala-lang:scala-library")),
        Some("2.12.7".to_owned())
    );
}

#[tokio::test]
async fn resolve_typelevel_scala() {
    let params = ResolutionParams::new()
        .with_scala_version("2.11.8")
        .with_typelevel(true);
    let res = base_resolve()
        .add_dependencies([dep_("com.lihaoyi:ammonite_2.11.8:1.6.3")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("org.typelevel:scala-library")),
        Some("2.11.8".to_owned())
    );
}

#[tokio::test]
async fn resolve_add_force_version() {
    let params = ResolutionParams::new()
        .with_scala_version("2.12.8")
        .add_force_version([
            (
                mod_("com.lihaoyi:upickle_2.12"),
                VersionConstraint::new("0.7.0"),
            ),
            (
                mod_("io.get-coursier:coursier_2.12"),
                VersionConstraint::new("1.1.0-M6"),
            ),
        ]);
    let res = base_resolve()
        .add_dependencies([dep_("com.lihaoyi:ammonite_2.12.8:1.6.3")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &params);
    assert_eq!(
        version_of(&res, &mod_("com.lihaoyi:upickle_2.12")),
        Some("0.7.0".to_owned())
    );
    assert_eq!(
        version_of(&res, &mod_("io.get-coursier:coursier_2.12")),
        Some("1.1.0-M6".to_owned())
    );
}

#[tokio::test]
async fn resolve_latest_variants_and_interval_errors() {
    let resolve_latest = base_resolve().with_repositories(vec![
        Arc::new(Repositories::sonatype("snapshots")),
        Arc::new(Repositories::central()),
    ]);

    for coord in [
        "com.chuusai:shapeless_2.12:latest.integration",
        "com.chuusai:shapeless_2.12:latest.release",
        "com.chuusai:shapeless_2.12:LATEST",
        "com.chuusai:shapeless_2.12:RELEASE",
    ] {
        let res = resolve_latest
            .clone()
            .add_dependencies([dep_(coord)])
            .run()
            .await
            .unwrap();
        assert_resolution_clean(&res, &ResolutionParams::new());
    }

    let res_latest = resolve_latest
        .clone()
        .add_dependencies([dep_("com.chuusai:shapeless_2.12:LATEST")])
        .run()
        .await
        .unwrap();
    assert_eq!(
        res_latest
            .root_dependencies
            .iter()
            .map(|d| d.version_constraint.latest())
            .collect::<Vec<_>>(),
        vec![Some(Latest::Integration)]
    );

    let res_release = resolve_latest
        .clone()
        .add_dependencies([dep_("com.chuusai:shapeless_2.12:RELEASE")])
        .run()
        .await
        .unwrap();
    assert_eq!(
        res_release
            .root_dependencies
            .iter()
            .map(|d| d.version_constraint.latest())
            .collect::<Vec<_>>(),
        vec![Some(Latest::Release)]
    );

    let res_stable = resolve_latest
        .clone()
        .add_dependencies([dep_("com.lihaoyi:ammonite_2.12.8:latest.stable")])
        .run()
        .await
        .unwrap();
    let amm_ver = version_of(&res_stable, &mod_("com.lihaoyi:ammonite_2.12.8")).unwrap();
    assert_eq!(amm_ver.split('.').count(), 3);
    assert!(!amm_ver.contains('-'));
    assert_resolution_clean(&res_stable, &ResolutionParams::new());

    let res_in = resolve_latest
        .clone()
        .add_dependencies([
            dep_("com.chuusai:shapeless_2.10:latest.release"),
            dep_("com.chuusai:shapeless_2.10:2.3+"),
        ])
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res_in, &ResolutionParams::new());

    let err = resolve_latest
        .add_dependencies([
            dep_("com.chuusai:shapeless_2.10:latest.release"),
            dep_("com.chuusai:shapeless_2.10:[2.3.0,2.3.3)"),
        ])
        .run()
        .await
        .expect_err("expected interval mismatch error");

    match err {
        ResolutionError::CantDownloadModule {
            module,
            per_repository_errors,
            ..
        } => {
            assert_eq!(*module, mod_("com.chuusai:shapeless_2.10"));
            assert!(
                per_repository_errors.iter().any(|line| line.trim()
                    == "No version for latest.release available in [2.3.0,2.3.3)")
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn resolve_exclusions_boms_and_iteration_limit() {
    let params = ResolutionParams::new().add_exclusions([(
        Organization::new("org.scala-lang"),
        ModuleName::new("scala-reflect"),
    )]);
    let res = base_resolve()
        .add_dependencies([dep_("io.argonaut:argonaut_2.12:6.2.2")])
        .with_resolution_params(params.clone())
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res, &params);
    assert!(version_of(&res, &mod_("org.scala-lang:scala-reflect")).is_none());

    let res_bom = base_resolve()
        .add_bom(
            Module::new(
                Organization::new("org.apache.logging.log4j"),
                ModuleName::new("log4j-bom"),
            ),
            VersionConstraint::new("2.23.1"),
        )
        .add_dependencies([dep_("org.apache.logging.log4j:log4j-api")])
        .run()
        .await
        .unwrap();
    assert_resolution_clean(&res_bom, &ResolutionParams::new());
    assert_eq!(
        version_of(&res_bom, &mod_("org.apache.logging.log4j:log4j-api")),
        Some("2.23.1".to_owned())
    );

    let err_iter = base_resolve()
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .map_resolution_params(|p| p.with_max_iterations(1))
        .run()
        .await
        .expect_err("expected max iteration error");
    assert!(matches!(
        err_iter,
        ResolutionError::MaximumIterationReached { .. }
    ));
}
