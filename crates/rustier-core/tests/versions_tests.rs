use rustier_core::Versions;
use rustier_versions::{Latest, Version, VersionParse};

#[test]
fn latest_stable_ignores_alpha() {
    let v = Versions {
        latest: Version::new("1.1-a1"),
        release: Version::new("1.1-alpha1"),
        available: vec![
            Version::new("1.1-alpha1"),
            Version::new("1.0.2"),
            Version::new("1.0.1"),
            Version::new("1.0.0"),
        ],
        last_updated: None,
    };
    let candidates = v.candidates(Latest::Stable);
    assert_eq!(
        candidates,
        vec![
            Version::new("1.0.2"),
            Version::new("1.0.1"),
            Version::new("1.0.0"),
        ]
    );
}

#[test]
fn latest_stable_ignores_milestones() {
    let v = Versions {
        latest: Version::new("1.1-M1"),
        release: Version::new("1.1-M1"),
        available: vec![
            Version::new("1.1-M1"),
            Version::new("1.0.2"),
            Version::new("1.0.1"),
            Version::new("1.0.0"),
        ],
        last_updated: None,
    };
    let candidates = v.candidates(Latest::Stable);
    assert_eq!(
        candidates,
        vec![
            Version::new("1.0.2"),
            Version::new("1.0.1"),
            Version::new("1.0.0"),
        ]
    );
}

#[test]
fn release_integration_and_interval() {
    let v = Versions {
        latest: Version::new("2.0.0-SNAPSHOT"),
        release: Version::new("1.5.0"),
        available: vec![
            Version::new("1.0.0"),
            Version::new("1.5.0"),
            Version::new("2.0.0-SNAPSHOT"),
        ],
        last_updated: None,
    };
    assert_eq!(v.latest_for(Latest::Release), Some(Version::new("1.5.0")));
    assert_eq!(
        v.latest_for(Latest::Integration),
        Some(Version::new("2.0.0-SNAPSHOT"))
    );
    let itv = VersionParse::version_interval("[1.0,2.0)").unwrap();
    assert_eq!(v.in_interval(&itv), Some(Version::new("1.5.0")));
}
