use rustier_core::maven::{is_snapshot, maven_versioning, parse_snapshot_versioning};
use rustier_core::{Classifier, Extension};
use rustier_versions::Version;

#[test]
fn snapshot_versioning_issue_3416() {
    let test_metadata = r#"<metadata modelVersion="">
    <groupId>com.example</groupId>
    <artifactId>artifact</artifactId>
    <version>2.5.x-SNAPSHOT</version>
    <versioning>
        <snapshot>
            <timestamp>20250522.153927</timestamp>
            <buildNumber>2</buildNumber>
        </snapshot>
        <lastUpdated>20250521153923</lastUpdated>
        <snapshotVersions>
            <snapshotVersion>
                <extension>jar</extension>
                <value>2.5.x-20250521.153917-1</value>
                <updated>20250521153920</updated>
            </snapshotVersion>
            <snapshotVersion>
                <extension>jar.sha1</extension>
                <value>2.5.x-20250521.153917-1</value>
                <updated>20250521153921</updated>
            </snapshotVersion>
            <snapshotVersion>
                <extension>jar.md5</extension>
                <value>2.5.x-20250521.153917-1</value>
                <updated>20250521153923</updated>
            </snapshotVersion>
            <snapshotVersion>
                <extension>jar</extension>
                <value>2.5.x-20250522.153927-2</value>
                <updated>20250522153924</updated>
            </snapshotVersion>
            <snapshotVersion>
                <extension>jar.sha1</extension>
                <value>2.5.x-20250522.153927-2</value>
                <updated>20250522153926</updated>
            </snapshotVersion>
            <snapshotVersion>
                <extension>jar.md5</extension>
                <value>2.5.x-20250522.153927-2</value>
                <updated>20250522153927</updated>
            </snapshotVersion>
        </snapshotVersions>
    </versioning>
</metadata>"#;

    let sv = parse_snapshot_versioning(test_metadata).expect("valid snapshot metadata");
    let ver = maven_versioning(&sv, &Classifier::empty(), &Extension::jar());
    assert_eq!(ver, Some(Version::new("2.5.x-20250522.153927-2")));
}

#[test]
fn is_snapshot_handles_non_ascii_versions_without_panicking() {
    assert!(!is_snapshot(&Version::new("éééééééé-1")));
    assert!(!is_snapshot(&Version::new("日本語バージョン-1")));
    assert!(is_snapshot(&Version::new("é-20200102.030405-1")));
}
