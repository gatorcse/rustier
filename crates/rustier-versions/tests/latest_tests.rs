use rustier_versions::{Latest, VersionConstraint, VersionParse};

#[test]
fn parse_latest() {
    assert_eq!(
        Latest::parse("latest.integration"),
        Some(Latest::Integration)
    );
    assert_eq!(Latest::parse("latest.release"), Some(Latest::Release));
    assert_eq!(Latest::parse("latest.stable"), Some(Latest::Stable));
    assert_eq!(Latest::parse("1.0.0"), None);
    assert_eq!(Latest::parse("[1.0,2.0)"), None);
    assert_eq!(Latest::parse(""), None);
}

#[test]
fn maven_meta_version() {
    assert_eq!(Latest::maven_meta_version("RELEASE"), Some(Latest::Release));
    assert_eq!(Latest::parse("RELEASE"), Some(Latest::Release));

    assert_eq!(
        Latest::maven_meta_version("LATEST"),
        Some(Latest::Integration)
    );
    assert_eq!(Latest::parse("LATEST"), Some(Latest::Integration));

    assert_eq!(Latest::maven_meta_version("release"), None);
    assert_eq!(Latest::maven_meta_version("latest"), None);
    assert_eq!(Latest::maven_meta_version("Release"), None);

    assert_eq!(Latest::maven_meta_version("1.0.0"), None);
    assert_eq!(Latest::maven_meta_version("latest.release"), None);
}

#[test]
fn as_str() {
    assert_eq!(
        Latest::parse("RELEASE").map(Latest::as_str),
        Some("latest.release")
    );
    assert_eq!(
        Latest::parse("LATEST").map(Latest::as_str),
        Some("latest.integration")
    );
}

#[test]
fn version_constraint() {
    let c0 = VersionParse::version_constraint("RELEASE");
    assert_eq!(
        c0,
        VersionConstraint::from_latest("RELEASE", Latest::Release)
    );
    assert_eq!(c0.latest(), Some(Latest::Release));
    assert!(c0.preferred().is_none());
    assert_eq!(c0.generate_string(), "latest.release");

    let c0 = VersionParse::version_constraint("LATEST");
    assert_eq!(
        c0,
        VersionConstraint::from_latest("LATEST", Latest::Integration)
    );
    assert_eq!(c0.latest(), Some(Latest::Integration));
    assert!(c0.preferred().is_none());
    assert_eq!(c0.generate_string(), "latest.integration");

    let c0 = VersionConstraint::new("RELEASE");
    assert_eq!(c0.latest(), Some(Latest::Release));
    assert_eq!(c0.as_str(), "RELEASE");

    let merged = VersionConstraint::merge(&[
        VersionConstraint::new("RELEASE"),
        VersionConstraint::new("latest.release"),
    ])
    .unwrap();
    assert_eq!(merged.latest(), Some(Latest::Release));
    assert_eq!(merged.as_str(), "latest.release");
}
