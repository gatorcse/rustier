use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use rustier::{
    Artifacts, Classifier, Fetch, FileCache, MainArtifacts, MavenRepository, Repository, Type,
};
use url::Url;

#[tokio::test]
async fn classifier_selection_filters_existing_maven_publications_by_type() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let module = repo.join("demo/root/1");
    fs::create_dir_all(&module).unwrap();
    fs::write(
        module.join("root-1.pom"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>\
         <artifactId>root</artifactId><version>1</version></project>",
    )
    .unwrap();
    for suffix in ["", "-tests", "-linux", "-sources", "-javadoc"] {
        fs::write(module.join(format!("root-1{suffix}.jar")), b"jar").unwrap();
    }

    let cache = FileCache::with_location(tmp.path().join("cache")).with_checksums([]);
    let url = Url::from_directory_path(repo).unwrap();
    let fetch = Fetch::with_cache(cache.clone())
        .with_repositories([Arc::new(MavenRepository::new(url.as_str())) as Arc<dyn Repository>])
        .add_dependency("demo:root:1".parse().unwrap());
    let base = fetch.clone().run().await.unwrap();
    let paths = |names: &[&str]| {
        names
            .iter()
            .map(|name| module.join(name))
            .collect::<Vec<PathBuf>>()
    };
    assert_eq!(
        base.file_paths().collect::<Vec<_>>(),
        paths(&["root-1.jar"])
    );
    let artifacts =
        Artifacts::with_cache(cache).with_resolution(base.into_parts().0.into_resolution());

    for (classifier, ty, filename) in [
        (Classifier::tests(), Type::test_jar(), "root-1-tests.jar"),
        (Classifier::new("linux"), Type::jar(), "root-1-linux.jar"),
    ] {
        let selected = fetch.clone().add_classifier(classifier.clone());
        assert!(selected.run().await.unwrap().into_files().is_empty());
        // Including main artifacts also restores the default jar and test-jar types.
        assert_eq!(
            selected
                .clone()
                .with_main_artifacts(MainArtifacts::Include)
                .run()
                .await
                .unwrap()
                .into_files(),
            paths(&["root-1.jar", filename])
        );
        assert_eq!(
            selected
                .clone()
                .add_artifact_type(ty.clone())
                .run()
                .await
                .unwrap()
                .into_files(),
            paths(&[filename])
        );
        assert_eq!(
            selected
                .all_artifact_types()
                .run()
                .await
                .unwrap()
                .into_files(),
            paths(&[filename])
        );

        let selected = artifacts.clone().add_classifier(classifier);
        assert!(selected.run().await.unwrap().into_files().is_empty());
        assert_eq!(
            selected
                .clone()
                .add_artifact_type(ty)
                .run()
                .await
                .unwrap()
                .into_files(),
            paths(&[filename])
        );
        assert_eq!(
            selected
                .with_main_artifacts(MainArtifacts::Include)
                .all_artifact_types()
                .run()
                .await
                .unwrap()
                .into_files(),
            paths(&["root-1.jar", filename])
        );
    }

    for (classifier, filename) in [
        (Classifier::sources(), "root-1-sources.jar"),
        (Classifier::javadoc(), "root-1-javadoc.jar"),
    ] {
        let selected = fetch.clone().add_classifier(classifier);
        assert_eq!(
            selected.run().await.unwrap().into_files(),
            paths(&[filename])
        );
        let with_main = selected.with_main_artifacts(MainArtifacts::Include);
        assert_eq!(
            with_main.run().await.unwrap().into_files(),
            paths(&["root-1.jar", filename])
        );
        // An explicit type list replaces the whole inferred set.
        assert_eq!(
            with_main
                .add_artifact_type(Type::jar())
                .run()
                .await
                .unwrap()
                .into_files(),
            paths(&["root-1.jar"])
        );
    }
}
