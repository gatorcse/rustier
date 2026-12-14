mod common;

use common::{MockCache, dep_};
use rustier::{
    AlwaysFail, Error, Fetch, Rule, RuleResolution, UnsatisfiedRule, Versions, repositories,
};

#[tokio::test]
async fn fetch_keeps_the_graph_and_rule_warnings() {
    let fetch = Fetch::with_cache(MockCache::new())
        .with_repositories([repositories::central()])
        .add_dependency(dep_("com.chuusai:shapeless_2.12:2.3.2"));
    let rule = AlwaysFail::new(false);
    let warned = fetch
        .clone()
        .map_resolution_params(|p| p.add_rule(Rule::AlwaysFail(rule), RuleResolution::Warn));
    let fetched = warned.run().await.unwrap();
    assert_eq!(fetched.warnings(), &[UnsatisfiedRule::AlwaysFail { rule }]);
    let resolved = warned.resolve_builder().run().await.unwrap();
    assert_eq!(fetched.warnings(), resolved.warnings());
    assert_eq!(fetched.resolution(), resolved.resolution());
    let paths: Vec<_> = fetched.file_paths().map(|path| path.to_owned()).collect();
    assert!(!paths.is_empty());
    assert_eq!(fetched.into_files(), paths);
    assert!(fetch.run().await.unwrap().warnings().is_empty());
    let failed =
        fetch.map_resolution_params(|p| p.add_rule(Rule::AlwaysFail(rule), RuleResolution::Fail));
    assert!(
        matches!(failed.run().await, Err(Error::Resolution(error)) if matches!(*error, rustier::ResolutionError::UnsatisfiableRule(_)))
    );
}

#[tokio::test]
async fn versions_validates_input_before_starting_lookups() {
    let versions = Versions::with_cache(MockCache::new()).no_repositories();
    assert!(matches!(versions.run().await, Err(Error::MissingModule)));
    let empty = versions
        .with_module("demo:empty".parse().unwrap())
        .run()
        .await
        .unwrap();
    assert!(empty.results().is_empty());
    assert!(!empty.all_failed());
    assert!(empty.versions().unwrap().available.is_empty());
}
