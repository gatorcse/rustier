use rustier_versions::{Version, VersionConstraint, VersionInterval, VersionParse};

#[test]
fn invalid_basic() {
    assert!(VersionInterval::zero().is_valid());

    assert!(!VersionInterval::new(None, None, true, true).is_valid());
    assert!(!VersionInterval::new(None, None, false, true).is_valid());
    assert!(!VersionInterval::new(None, None, true, false).is_valid());
}

#[test]
fn invalid_half_bounded() {
    assert!(!VersionInterval::new(Some(Version::new("1.2")), None, true, true).is_valid());
    assert!(!VersionInterval::new(Some(Version::new("1.2")), None, false, true).is_valid());
    assert!(!VersionInterval::new(None, Some(Version::new("1.2")), true, true).is_valid());
    assert!(!VersionInterval::new(None, Some(Version::new("1.2")), true, false).is_valid());
}

#[test]
fn invalid_order() {
    let v2 = Version::new("2");
    let v1 = Version::new("1");
    assert!(!VersionInterval::new(Some(v2.clone()), Some(v1.clone()), true, true).is_valid());
    assert!(!VersionInterval::new(Some(v2.clone()), Some(v1.clone()), false, true).is_valid());
    assert!(!VersionInterval::new(Some(v2.clone()), Some(v1.clone()), true, false).is_valid());
    assert!(!VersionInterval::new(Some(v2), Some(v1), false, false).is_valid());
}

#[test]
fn invalid_bound() {
    let v2 = Version::new("2");
    assert!(!VersionInterval::new(Some(v2.clone()), Some(v2.clone()), false, true).is_valid());
    assert!(!VersionInterval::new(Some(v2.clone()), Some(v2.clone()), true, false).is_valid());
    assert!(!VersionInterval::new(Some(v2.clone()), Some(v2.clone()), false, false).is_valid());
    assert!(VersionInterval::new(Some(v2.clone()), Some(v2), true, true).is_valid());
}

#[test]
fn merge_basic() {
    assert_eq!(
        VersionInterval::zero().merge(&VersionInterval::zero()),
        Some(VersionInterval::zero())
    );

    let itv1 = VersionInterval::new(
        Some(Version::new("1")),
        Some(Version::new("2")),
        false,
        true,
    );
    assert_eq!(itv1.merge(&VersionInterval::zero()), Some(itv1.clone()));
    assert_eq!(VersionInterval::zero().merge(&itv1), Some(itv1));
}

#[test]
fn merge_disjoint_and_frontiers() {
    let itv1 = VersionInterval::new(
        Some(Version::new("1")),
        Some(Version::new("2")),
        true,
        false,
    );
    let itv2 = VersionInterval::new(
        Some(Version::new("3")),
        Some(Version::new("5")),
        false,
        true,
    );
    assert_eq!(itv1.merge(&itv2), None);
    assert_eq!(itv2.merge(&itv1), None);

    // open-close
    let a = VersionInterval::new(
        Some(Version::new("1")),
        Some(Version::new("2")),
        true,
        false,
    );
    let b = VersionInterval::new(Some(Version::new("2")), Some(Version::new("4")), true, true);
    assert_eq!(a.merge(&b), None);
    assert_eq!(b.merge(&a), None);

    // close-open
    let a = VersionInterval::new(Some(Version::new("1")), Some(Version::new("2")), true, true);
    let b = VersionInterval::new(
        Some(Version::new("2")),
        Some(Version::new("4")),
        false,
        true,
    );
    assert_eq!(a.merge(&b), None);
    assert_eq!(b.merge(&a), None);

    // open-open
    let a = VersionInterval::new(
        Some(Version::new("1")),
        Some(Version::new("2")),
        true,
        false,
    );
    let b = VersionInterval::new(
        Some(Version::new("2")),
        Some(Version::new("4")),
        false,
        true,
    );
    assert_eq!(a.merge(&b), None);
    assert_eq!(b.merge(&a), None);

    // close-close
    let a = VersionInterval::new(Some(Version::new("1")), Some(Version::new("2")), true, true);
    let b = VersionInterval::new(Some(Version::new("2")), Some(Version::new("4")), true, true);
    let expected =
        VersionInterval::new(Some(Version::new("2")), Some(Version::new("2")), true, true);
    assert_eq!(a.merge(&b), Some(expected.clone()));
    assert_eq!(b.merge(&a), Some(expected));

    // overlapping bool matrix
    for l1 in [true, false] {
        for l2 in [true, false] {
            for r1 in [true, false] {
                for r2 in [true, false] {
                    let itv1 = VersionInterval::new(
                        Some(Version::new("1")),
                        Some(Version::new("3")),
                        l1,
                        r1,
                    );
                    let itv2 = VersionInterval::new(
                        Some(Version::new("2")),
                        Some(Version::new("4")),
                        l2,
                        r2,
                    );
                    let expected = VersionInterval::new(
                        Some(Version::new("2")),
                        Some(Version::new("3")),
                        l2,
                        r1,
                    );
                    assert_eq!(itv1.merge(&itv2), Some(expected.clone()));
                    assert_eq!(itv2.merge(&itv1), Some(expected));
                }
            }
        }
    }
}

#[test]
fn contains() {
    let v21 = Version::new("2.1");
    let v22 = Version::new("2.2");
    let v23 = Version::new("2.3");
    let v24 = Version::new("2.4");
    let v25 = Version::new("2.5");
    let v26 = Version::new("2.6");
    let v27 = Version::new("2.7");
    let v28 = Version::new("2.8");

    let itv = VersionParse::version_interval("[2.2,)").unwrap();
    assert!(!itv.contains(&v21));
    assert!(itv.contains(&v22));
    assert!(itv.contains(&v23));
    assert!(itv.contains(&v24));

    let itv = VersionParse::version_interval("(2.2,)").unwrap();
    assert!(!itv.contains(&v21));
    assert!(!itv.contains(&v22));
    assert!(itv.contains(&v23));
    assert!(itv.contains(&v24));

    let itv = VersionParse::version_interval("[2.2,2.8]").unwrap();
    assert!(!itv.contains(&v21));
    assert!(itv.contains(&v22));
    assert!(itv.contains(&v23));
    assert!(itv.contains(&v24));
    assert!(itv.contains(&v25));
    assert!(itv.contains(&v26));
    assert!(itv.contains(&v27));
    assert!(itv.contains(&v28));
}

#[test]
fn parse_malformed_and_basic() {
    assert_eq!(VersionParse::version_interval("(1.1)"), None);
    assert_eq!(VersionParse::version_interval("()"), None);
    assert_eq!(VersionParse::version_interval("[1.1,1.3"), None);
    assert_eq!(VersionParse::version_interval("1.1,1.3)"), None);

    assert_eq!(
        VersionParse::version_interval("[1.1,1.3]"),
        Some(VersionInterval::new(
            Some(Version::new("1.1")),
            Some(Version::new("1.3")),
            true,
            true
        ))
    );
    assert_eq!(
        VersionParse::version_interval("(1.1,1.3]"),
        Some(VersionInterval::new(
            Some(Version::new("1.1")),
            Some(Version::new("1.3")),
            false,
            true
        ))
    );
    assert_eq!(
        VersionParse::version_interval("[1.1,1.3)"),
        Some(VersionInterval::new(
            Some(Version::new("1.1")),
            Some(Version::new("1.3")),
            true,
            false
        ))
    );
    assert_eq!(
        VersionParse::version_interval("(1.1,1.3)"),
        Some(VersionInterval::new(
            Some(Version::new("1.1")),
            Some(Version::new("1.3")),
            false,
            false
        ))
    );
    assert_eq!(
        VersionParse::version_interval("(1.11.0, 1.12.0]"),
        Some(VersionInterval::new(
            Some(Version::new("1.11.0")),
            Some(Version::new("1.12.0")),
            false,
            true
        ))
    );
}

#[test]
fn parse_empty_bounds() {
    // leftEmptyVersions
    let itv1 = VersionParse::version_interval("[,1.3]").unwrap();
    assert_eq!(
        itv1,
        VersionInterval::new(None, Some(Version::new("1.3")), true, true)
    );
    assert!(!itv1.is_valid());

    let itv2 = VersionParse::version_interval("(,1.3]").unwrap();
    assert_eq!(
        itv2,
        VersionInterval::new(None, Some(Version::new("1.3")), false, true)
    );
    assert!(itv2.is_valid());

    let itv3 = VersionParse::version_interval("[,1.3)").unwrap();
    assert_eq!(
        itv3,
        VersionInterval::new(None, Some(Version::new("1.3")), true, false)
    );
    assert!(!itv3.is_valid());

    let itv4 = VersionParse::version_interval("(,1.3)").unwrap();
    assert_eq!(
        itv4,
        VersionInterval::new(None, Some(Version::new("1.3")), false, false)
    );
    assert!(itv4.is_valid());

    // rightEmptyVersions
    let itv1 = VersionParse::version_interval("[1.3,]").unwrap();
    assert_eq!(
        itv1,
        VersionInterval::new(Some(Version::new("1.3")), None, true, true)
    );
    assert!(!itv1.is_valid());

    let itv2 = VersionParse::version_interval("(1.3,]").unwrap();
    assert_eq!(
        itv2,
        VersionInterval::new(Some(Version::new("1.3")), None, false, true)
    );
    assert!(!itv2.is_valid());

    let itv3 = VersionParse::version_interval("[1.3,)").unwrap();
    assert_eq!(
        itv3,
        VersionInterval::new(Some(Version::new("1.3")), None, true, false)
    );
    assert!(itv3.is_valid());

    let itv4 = VersionParse::version_interval("(1.3,)").unwrap();
    assert_eq!(
        itv4,
        VersionInterval::new(Some(Version::new("1.3")), None, false, false)
    );
    assert!(itv4.is_valid());

    // bothEmptyVersions
    let itv1 = VersionParse::version_interval("[,]").unwrap();
    assert_eq!(itv1, VersionInterval::new(None, None, true, true));
    assert!(!itv1.is_valid());

    let itv2 = VersionParse::version_interval("(,]").unwrap();
    assert_eq!(itv2, VersionInterval::new(None, None, false, true));
    assert!(!itv2.is_valid());

    let itv3 = VersionParse::version_interval("[,)").unwrap();
    assert_eq!(itv3, VersionInterval::new(None, None, true, false));
    assert!(!itv3.is_valid());
}

#[test]
fn parse_fixed_and_multi_range() {
    assert_eq!(
        VersionParse::version_interval("[1.2]"),
        Some(VersionInterval::new(
            Some(Version::new("1.2")),
            Some(Version::new("1.2")),
            true,
            true
        ))
    );
    assert_eq!(VersionParse::version_interval("[1.2)"), None);
    assert_eq!(VersionParse::version_interval("(1.2]"), None);
    assert_eq!(VersionParse::version_interval("(1.2)"), None);
    assert_eq!(VersionParse::version_interval("[]"), None);
    assert_eq!(VersionParse::version_interval("[0.0]"), None);

    assert_eq!(
        VersionParse::multi_version_interval("[1.0,2.0)"),
        Some(VersionInterval::new(
            Some(Version::new("1.0")),
            Some(Version::new("2.0")),
            true,
            false
        ))
    );
    assert_eq!(
        VersionParse::multi_version_interval("[1.0,2.0),[3.0,4.0)"),
        Some(VersionInterval::new(
            Some(Version::new("3.0")),
            Some(Version::new("4.0")),
            true,
            false
        ))
    );
    assert_eq!(
        VersionParse::multi_version_interval("[1.0,2.0),[3.0,4.0),[5.0,6.0)"),
        Some(VersionInterval::new(
            Some(Version::new("5.0")),
            Some(Version::new("6.0")),
            true,
            false
        ))
    );
    assert_eq!(
        VersionParse::multi_version_interval("(1.0,2.0),[3.0,4.0),(5.0,6.0)"),
        Some(VersionInterval::new(
            Some(Version::new("5.0")),
            Some(Version::new("6.0")),
            false,
            false
        ))
    );
}

#[test]
fn interval_to_constraint() {
    assert_eq!(
        VersionParse::version_interval("(,)").map(|i| i.constraint()),
        Some(VersionConstraint::empty())
    );
    assert_eq!(
        VersionParse::version_interval("[1.3,)").map(|i| i.constraint()),
        Some(VersionConstraint::from_preferred(
            "1.3",
            VersionParse::version("1.3").unwrap()
        ))
    );
    assert_eq!(
        VersionParse::version_interval("[1.3,2.4)").map(|i| i.constraint()),
        Some(VersionConstraint::from_interval(
            "[1.3,2.4)",
            VersionInterval::new(
                VersionParse::version("1.3"),
                VersionParse::version("2.4"),
                true,
                false
            )
        ))
    );

    let c0 = VersionInterval::new(
        Some(Version::new("")),
        Some(Version::new("1.0")),
        true,
        true,
    )
    .constraint();
    let c1 = VersionInterval::new(None, Some(Version::new("1.0")), false, true).constraint();
    assert_eq!(c0, c1);
    assert_eq!(c0.as_str(), "(,1.0]");
    assert_eq!(
        *c0.interval(),
        VersionInterval::new(None, Some(Version::new("1.0")), false, true)
    );

    assert_eq!(
        VersionInterval::new(Some(Version::new("")), None, true, false).constraint(),
        VersionConstraint::empty()
    );
    assert_eq!(
        VersionInterval::new(Some(Version::new("")), None, false, false).constraint(),
        VersionConstraint::empty()
    );

    let c_empty = VersionInterval::empty().constraint();
    assert_eq!(c_empty.as_str(), "(,)");
    assert_eq!(*c_empty.interval(), VersionInterval::empty());
}
