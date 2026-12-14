//! Compile as an external consumer. Keep the callback and result types explicit.
use std::sync::Arc;

use rustier::core::{ExclusionData, FetchResult as MetadataBatch, PartitionedExclusions};
use rustier::{
    ArtifactRecord, ArtifactsResult, BatchFetcher, ExtraArtifact, ExtraArtifactsFn, FetchResult,
    FileOutcome, PublicationInfo, RenderModuleVersionFn, RequestId, ResolveResult, Resolver,
    SelectedPublication, TransformArtifactsFn, Tree, TreeChildrenFn, TreeOptions, VersionLookup,
    VersionsResult,
};

#[test]
fn callers_can_store_tree_callbacks_and_name_partitioned_exclusions() {
    let children: TreeChildrenFn<'_, u8> =
        Box::new(|&node| if node == 0 { vec![1] } else { vec![] });
    assert_eq!(Tree::new(vec![0], children).children_of(&0), [1]);

    let label: RenderModuleVersionFn = Arc::new(|m, v| format!("{}@{v}", m.name));
    let options = TreeOptions {
        render_module_version: Some(label),
        ..TreeOptions::default()
    };
    let module = "demo:lib".parse().unwrap();
    assert_eq!(
        options.render_module_version.unwrap()(&module, "1"),
        "lib@1"
    );

    let partition: PartitionedExclusions = ExclusionData::ExcludeAll.partitioned();
    assert!(partition.0);
}

#[tokio::test]
async fn stored_callbacks_and_named_results_work_through_the_facade()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let repo = tmp.path().join("repo");
    let module = repo.join("demo/lib/1");
    std::fs::create_dir_all(&module)?;
    std::fs::write(
        module.join("lib-1.pom"),
        "<project><groupId>demo</groupId><artifactId>lib</artifactId><version>1</version></project>",
    )?;
    let jar = module.join("lib-1.jar");
    std::fs::write(&jar, b"jar")?;
    let url = url::Url::from_directory_path(repo).unwrap();
    let resolver =
        Resolver::with_cache(rustier::FileCache::with_location(tmp.path().join("cache")))
            .with_repositories([rustier::MavenRepository::new(url.as_str())]);
    let transform: TransformArtifactsFn = Arc::new(|items: Vec<SelectedPublication>| {
        assert_eq!(items.len(), 1);
        items
    });
    let extras: ExtraArtifactsFn = Arc::new(|items| {
        let selected = &items[0];
        let same_file: ExtraArtifact = selected.extra(selected.artifact.clone());
        vec![same_file]
    });
    let result: FetchResult = resolver
        .fetch(["demo:lib:1".parse()?])
        .map_resolve(|r| {
            r.with_transform_fetcher(|fetch: BatchFetcher| {
                Arc::new(move |requests| {
                    let pending = fetch(requests);
                    Box::pin(async move {
                        let batch: MetadataBatch = pending.await;
                        assert!(!batch.is_empty());
                        batch
                    })
                })
            })
        })
        .with_transform_artifacts(vec![transform])
        .with_extra_artifacts(vec![extras])
        .run()
        .await?;
    let (resolved, files): (ResolveResult, ArtifactsResult) = result.into_parts();
    assert!(resolved.warnings().is_empty());
    let records: &[ArtifactRecord] = files.records();
    assert_eq!(records.len(), 2);
    let parent: RequestId = records[1].parent.unwrap();
    let main = files.record(parent).unwrap();
    let info: &PublicationInfo = main.selection.as_ref().unwrap();
    assert_eq!(info.version.as_str(), "1");
    assert!(matches!(&main.outcome, FileOutcome::Found(path) if path == &jar));
    assert_eq!(files.into_files(), [jar]);
    // Preserve each source's identity and typed cause alongside a usable merged listing.
    let broken = tmp.path().join("broken");
    std::fs::create_dir_all(broken.join("demo/lib"))?;
    std::fs::write(broken.join("demo/lib/maven-metadata.xml"), "<wrong-root/>")?;
    std::fs::write(
        module.parent().unwrap().join("maven-metadata.xml"),
        "<metadata><groupId>demo</groupId><artifactId>lib</artifactId><versioning><versions><version>1</version></versions></versioning></metadata>",
    )?;
    let bad_url = url::Url::from_directory_path(broken).unwrap();
    let query: VersionsResult = resolver
        .add_repository(rustier::MavenRepository::new(bad_url.as_str()))
        .versions("demo:lib".parse()?)
        .run()
        .await?;
    let lookups: &[VersionLookup] = query.results();
    assert_eq!(lookups.len(), 2);
    assert_ne!(lookups[0].source.id, lookups[1].source.id);
    assert!(matches!(
        lookups[1].result,
        Err(rustier::RepositoryError::Parse { .. })
    ));
    assert_eq!(
        query.versions().unwrap().available,
        [rustier::Version::new("1")]
    );
    Ok(())
}
