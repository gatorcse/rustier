use std::cmp::Ordering;

use rustier_versions::{
    ConstraintReconciliation, Version, VersionCompatibility, VersionConstraint, VersionInterval,
    VersionParse,
};

#[test]
fn parse_constraints() {
    assert_eq!(
        VersionParse::version_constraint(""),
        VersionConstraint::empty()
    );
    assert_eq!(
        VersionParse::version_constraint("1.2"),
        VersionConstraint::from_preferred("1.2", Version::new("1.2"))
    );
    assert_eq!(
        VersionParse::version_constraint("(,1.2]"),
        VersionConstraint::from_interval(
            "(,1.2]",
            VersionInterval::new(None, Some(Version::new("1.2")), false, true)
        )
    );
    assert_eq!(
        VersionParse::version_constraint("1.2.3-+"),
        VersionConstraint::from_interval(
            "1.2.3-+",
            VersionInterval::new(
                Some(Version::new("1.2.3")),
                Some(Version::new("1.2.3-max")),
                true,
                true
            )
        )
    );
    assert_eq!(
        VersionParse::version_constraint("1.2.3-rc-+"),
        VersionConstraint::from_interval(
            "1.2.3-rc-+",
            VersionInterval::new(
                Some(Version::new("1.2.3-rc")),
                Some(Version::new("1.2.3-rc-max")),
                true,
                true
            )
        )
    );
    assert_eq!(
        VersionParse::version_constraint("1.0.+"),
        VersionConstraint::from_interval(
            "1.0.+",
            VersionInterval::new(
                Some(Version::new("1.0")),
                Some(Version::new("1.0.max")),
                true,
                true
            )
        )
    );
}

#[test]
fn empty_constraint() {
    let c0 = VersionConstraint::new("");
    assert_eq!(c0, VersionConstraint::empty());
    assert!(c0.preferred().is_none());
    assert!(!c0.interval().contains(&Version::new("0")));
    assert!(!c0.interval().contains(&Version::new("1")));
}

#[test]
fn interval_checks() {
    let v103 = Version::new("1.0.3");
    let v107 = Version::new("1.0.7");
    let v112 = Version::new("1.1.2");
    let c0 = VersionInterval::new(
        Some(Version::new("1.0")),
        Some(Version::new("1.0.max")),
        true,
        true,
    );
    assert!(c0.contains(&v103));
    assert!(c0.contains(&v107));
    assert!(!c0.contains(&v112));

    let v = Version::new("1.2.3-rc");
    let c0 = VersionInterval::new(
        Some(v.clone()),
        Some(Version::new("1.2.3-rc-max")),
        true,
        true,
    );
    assert!(c0.contains(&v));
    assert!(c0.contains(&Version::new("1.2.3-rc-500")));
    assert!(!c0.contains(&Version::new("1.2.3-final")));
}

#[test]
fn repr() {
    assert_eq!(VersionConstraint::empty().generate_string(), "");
    assert_eq!(
        VersionConstraint::from_preferred("2.1", Version::new("2.1")).generate_string(),
        "2.1"
    );
    assert_eq!(
        VersionConstraint::from_interval(
            "(,2.1]",
            VersionInterval::new(None, Some(Version::new("2.1")), false, true)
        )
        .generate_string(),
        "(,2.1]"
    );
}

#[test]
fn merge() {
    let s0 = VersionConstraint::merge(&[
        VersionParse::version_constraint("[1.0,3.2]"),
        VersionParse::version_constraint("[3.0,4.0)"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2]");

    assert!(
        VersionConstraint::merge(&[
            VersionParse::version_constraint("[1.0,2.0)"),
            VersionParse::version_constraint("[3.0,4.0)"),
        ])
        .is_none()
    );

    assert!(
        VersionConstraint::merge(&[
            VersionParse::version_constraint("[1.0,2.0)"),
            VersionParse::version_constraint("[3.0,4.0)"),
            VersionParse::version_constraint("2.8"),
        ])
        .is_none()
    );

    let s0 = VersionConstraint::merge(&[
        VersionParse::version_constraint("[1.0,3.2)"),
        VersionParse::version_constraint("[3.0,4.0)"),
        VersionParse::version_constraint("2.8"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2)");

    let s0 = VersionConstraint::merge(&[
        VersionParse::version_constraint("[1.0,3.2)"),
        VersionParse::version_constraint("[3.0,4.0)"),
        VersionParse::version_constraint("3.0"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2)&3.0");

    let s0 = VersionConstraint::merge(&[
        VersionParse::version_constraint("[1.0,3.2)"),
        VersionParse::version_constraint("[3.0,4.0)"),
        VersionParse::version_constraint("3.1"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2)&3.1");

    assert!(
        VersionConstraint::merge(&[
            VersionParse::version_constraint("[1.0,3.2)"),
            VersionParse::version_constraint("[3.0,4.0)"),
            VersionParse::version_constraint("3.2"),
        ])
        .is_none()
    );

    assert!(
        VersionConstraint::merge(&[
            VersionParse::version_constraint("[1.0,3.2)"),
            VersionParse::version_constraint("[3.0,4.0)"),
            VersionParse::version_constraint("4.0"),
        ])
        .is_none()
    );

    // emptyVersionLowerBound
    let with_empty = VersionConstraint::from_parts(
        VersionInterval::new(
            Some(Version::new("")),
            Some(Version::new("1.0")),
            false,
            true,
        ),
        None,
        None,
    );
    let with_none = VersionConstraint::from_parts(
        VersionInterval::new(None, Some(Version::new("1.0")), false, true),
        None,
        None,
    );
    let expected = VersionInterval::new(None, Some(Version::new("1.0")), false, true);
    assert_eq!(
        VersionConstraint::merge(&[with_empty.clone(), with_none.clone()])
            .map(|c| c.interval().clone()),
        Some(expected.clone())
    );
    assert_eq!(
        VersionConstraint::merge(&[with_none, with_empty]).map(|c| c.interval().clone()),
        Some(expected)
    );

    // sameStringDifferentInterval
    let below = Version::new("alpha");
    assert_eq!(below.compare_semantic(&Version::zero()), Ordering::Less);
    let bounded = VersionConstraint::eager(
        "(alpha,)",
        VersionInterval::new(Some(below.clone()), Some(Version::zero()), false, false),
        None,
        None,
    );
    let unbounded = VersionConstraint::from_parts(
        VersionInterval::new(Some(below.clone()), None, false, false),
        None,
        None,
    );
    assert_eq!(bounded, unbounded);
    let expected = VersionInterval::new(Some(below), Some(Version::zero()), false, false);
    assert_eq!(
        VersionConstraint::merge(&[bounded.clone(), unbounded.clone()])
            .map(|c| c.interval().clone()),
        Some(expected.clone())
    );
    assert_eq!(
        VersionConstraint::merge(&[unbounded, bounded]).map(|c| c.interval().clone()),
        Some(expected)
    );
}

#[test]
fn from_parts() {
    let c0 = VersionConstraint::from_parts(
        VersionInterval::new(
            Some(Version::new("")),
            Some(Version::new("1.0")),
            true,
            true,
        ),
        None,
        None,
    );
    let c1 = VersionConstraint::from_parts(
        VersionInterval::new(None, Some(Version::new("1.0")), false, true),
        None,
        None,
    );
    assert_eq!(c0.as_str(), "(,1.0]");
    assert_eq!(c0, c1);
    assert_eq!(c0.interval(), c1.interval());
    assert_eq!(
        c0.interval(),
        VersionParse::version_constraint(c0.as_str()).interval()
    );

    let c0 = VersionConstraint::from_parts(
        VersionInterval::new(
            Some(Version::new("")),
            Some(Version::new("2.0")),
            false,
            false,
        ),
        Some(Version::new("1.0")),
        None,
    );
    assert_eq!(c0.as_str(), "(,2.0)&1.0");
    assert_eq!(
        *c0.interval(),
        VersionInterval::new(None, Some(Version::new("2.0")), false, false)
    );

    let c0 = VersionConstraint::from_parts(
        VersionInterval::new(Some(Version::new("")), Some(Version::new("")), false, false),
        None,
        None,
    );
    assert_eq!(c0, VersionConstraint::empty());
    assert_eq!(*c0.interval(), VersionInterval::empty());

    let c0 = VersionConstraint::from_parts(VersionInterval::empty(), None, None);
    assert_eq!(c0, VersionConstraint::empty());
    assert_eq!(*c0.interval(), VersionInterval::empty());
}

#[test]
fn relaxed_merge() {
    let s0 = VersionConstraint::relaxed_merge(&[
        VersionParse::version_constraint("[1.0,2.0)"),
        VersionParse::version_constraint("[3.0,4.0)"),
    ])
    .generate_string();
    assert_eq!(s0, "[3.0,4.0)");

    let s0 = VersionConstraint::relaxed_merge(&[
        VersionParse::version_constraint("[1.0,2.0)"),
        VersionParse::version_constraint("[3.0,4.0)"),
        VersionParse::version_constraint("2.8"),
    ])
    .generate_string();
    assert_eq!(s0, "[3.0,4.0)");
}

#[test]
fn constraint_reconciliation() {
    let disjoint = [
        VersionParse::version_constraint("[1.0,2.0)"),
        VersionParse::version_constraint("[3.0,4.0)"),
    ];
    assert_eq!(ConstraintReconciliation::Default.reconcile(&disjoint), None);
    assert_eq!(ConstraintReconciliation::Strict.reconcile(&disjoint), None);
    assert_eq!(ConstraintReconciliation::SemVer.reconcile(&disjoint), None);
    assert_eq!(
        ConstraintReconciliation::Relaxed
            .reconcile(&disjoint)
            .unwrap()
            .generate_string(),
        "[3.0,4.0)"
    );

    assert_eq!(
        ConstraintReconciliation::from_compatibility(VersionCompatibility::Always),
        ConstraintReconciliation::Relaxed
    );
    assert_eq!(
        ConstraintReconciliation::from_compatibility(VersionCompatibility::EarlySemVer),
        ConstraintReconciliation::Default
    );
    assert_eq!(
        ConstraintReconciliation::parse("default"),
        Some(ConstraintReconciliation::Default)
    );
    assert_eq!(
        ConstraintReconciliation::parse("relaxed"),
        Some(ConstraintReconciliation::Relaxed)
    );
    assert_eq!(
        ConstraintReconciliation::parse("strict"),
        Some(ConstraintReconciliation::Strict)
    );
    assert_eq!(
        ConstraintReconciliation::parse("semver"),
        Some(ConstraintReconciliation::SemVer)
    );
    assert_eq!(ConstraintReconciliation::parse("unknown"), None);
}
