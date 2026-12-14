mod common;

use std::sync::Arc;

use common::{MockCache, dep_};
use rustier::{
    Colors, Conflict, Module, ResolutionError, Resolve, TreeOptions, print, repositories,
};

#[tokio::test]
async fn root_conflict_exact_tree_rendering() {
    let render_mv: rustier::RenderModuleVersionFn = Arc::new(|mod0: &Module, ver: &str| {
        let replace = mod0.organization.as_str() == "com.softwaremill.sttp.shared"
            && mod0.name.as_str() == "ws_2.13"
            && ver == "1.3.10";
        if replace {
            "WS".to_owned()
        } else {
            format!("{}:{ver}", mod0.repr())
        }
    });

    let err = Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn rustier::Repository>])
        .add_dependencies([
            dep_("com.softwaremill.sttp.client3:core_2.13:3.8.3"),
            dep_("org.scala-lang:scala-library:[2.13.8]"),
        ])
        .map_resolution_params(|p| p.with_shared_render_module_version(Arc::clone(&render_mv)))
        .run()
        .await
        .expect_err("expected resolution to fail with a conflict");

    let resolution = match &err {
        ResolutionError::ConflictingDependencies { resolution, .. } => resolution,
        other => panic!("unexpected error variant: {other:?}"),
    };

    let expected_tree = "\
Conflicting dependencies:
org.scala-lang:scala-library:2.13.8 or 2.13.9 or 2.13.10 or [2.13.8] wanted by

  org.scala-lang:scala-library:[2.13.8] wants [2.13.8]

  com.softwaremill.sttp.client3:core_2.13:3.8.3 wants 2.13.10
  └─ com.softwaremill.sttp.client3:core_2.13:3.8.3

  com.softwaremill.sttp.model:core_2.13:1.5.2 wants 2.13.8
  ├─ com.softwaremill.sttp.client3:core_2.13:3.8.3
  │  └─ com.softwaremill.sttp.client3:core_2.13:3.8.3
  └─ WS
     └─ com.softwaremill.sttp.client3:core_2.13:3.8.3
        └─ com.softwaremill.sttp.client3:core_2.13:3.8.3

  com.softwaremill.sttp.shared:core_2.13:1.3.10 wants 2.13.9
  ├─ com.softwaremill.sttp.client3:core_2.13:3.8.3
  │  └─ com.softwaremill.sttp.client3:core_2.13:3.8.3
  └─ WS
     └─ com.softwaremill.sttp.client3:core_2.13:3.8.3
        └─ com.softwaremill.sttp.client3:core_2.13:3.8.3

  WS wants 2.13.9
  └─ com.softwaremill.sttp.client3:core_2.13:3.8.3
     └─ com.softwaremill.sttp.client3:core_2.13:3.8.3

";

    let tree = print::conflicting_dependencies_error_message(
        resolution,
        Some(&render_mv),
        &Colors::get(false),
    );
    assert_eq!(tree, expected_tree);
}

#[tokio::test]
async fn forward_reverse_and_deduplicated_trees() {
    let res = Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn rustier::Repository>])
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run()
        .await
        .unwrap()
        .into_resolution();

    let forward = print::dependency_tree(
        &res,
        &TreeOptions {
            colors: false,
            ..TreeOptions::default()
        },
    );
    assert!(forward.contains("io.get-coursier:coursier-cli_2.12:1.1.0-M8"));
    assert!(forward.contains("├─ ") || forward.contains("└─ "));

    let reverse = print::dependency_tree(
        &res,
        &TreeOptions {
            reverse: true,
            colors: false,
            ..TreeOptions::default()
        },
    );
    let reverse_dedup = print::dependency_tree(
        &res,
        &TreeOptions {
            reverse: true,
            reverse_deduplicate_nodes: true,
            colors: false,
            ..TreeOptions::default()
        },
    );
    assert!(reverse.contains("org.scala-lang:scala-library:"));
    assert!(reverse_dedup.contains("(*)"));
    assert!(reverse_dedup.len() < reverse.len());
}

#[tokio::test]
async fn print_conflicts_and_unknown_configs() {
    let res = Resolve::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn rustier::Repository>])
        .add_dependencies([dep_("io.get-coursier:coursier-cli_2.12:1.1.0-M8")])
        .run()
        .await
        .unwrap()
        .into_resolution();

    let conflicts = Conflict::find(&res, false, false);
    assert!(!conflicts.is_empty());
    let formatted = print::conflicts(&conflicts);
    assert!(!formatted.is_empty());

    let deps: Vec<_> = res.ordered_dependencies(true);
    let projects: std::collections::HashMap<_, _> = res
        .project_cache()
        .iter()
        .map(|(k, (_, p))| (k.clone(), p.clone()))
        .collect();
    let list_text = print::dependencies_unknown_configs(&deps, &projects, false, true, true);
    assert!(list_text.contains("io.get-coursier:coursier-cli_2.12:1.1.0-M8"));
}
