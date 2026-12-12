use rustier_versions::{
    ConstraintReconciliation, Latest, Version, VersionCompatibility, VersionConstraint,
    VersionInterval,
};

#[test]
fn constraint_and_reconciliation_traits() {
    use std::borrow::Borrow;

    let c: VersionConstraint = "[1.0,2.0)".parse().unwrap();
    assert_eq!(<VersionConstraint as AsRef<str>>::as_ref(&c), "[1.0,2.0)");
    assert_eq!(<VersionConstraint as Borrow<str>>::borrow(&c), "[1.0,2.0)");
    assert_eq!(VersionConstraint::default(), VersionConstraint::empty());

    assert_eq!(
        ConstraintReconciliation::default(),
        ConstraintReconciliation::Default
    );
    assert_eq!(
        "relaxed".parse::<ConstraintReconciliation>(),
        Ok(ConstraintReconciliation::Relaxed)
    );
    assert_eq!(ConstraintReconciliation::Relaxed.to_string(), "relaxed");
    assert!("unknown".parse::<ConstraintReconciliation>().is_err());
}

#[test]
fn parse_constraints() {
    assert_eq!(VersionConstraint::parse(""), VersionConstraint::empty());
    let c_pref = VersionConstraint::parse("1.2");
    assert_eq!(c_pref, VersionConstraint::from_version(Version::new("1.2")));
    assert_eq!(c_pref.preferred(), Some(&Version::new("1.2")));

    let c_upper = VersionConstraint::parse("(,1.2]");
    assert_eq!(
        c_upper,
        VersionConstraint::from_parts(
            VersionInterval::new(None, Some(Version::new("1.2")), false, true),
            None,
            None,
        )
    );

    let c_sub = VersionConstraint::parse("1.2.3-+");
    assert_eq!(c_sub.as_str(), "1.2.3-+");
    assert_eq!(
        c_sub.interval(),
        &VersionInterval::new(
            Some(Version::new("1.2.3")),
            Some(Version::new("1.2.3-max")),
            true,
            true,
        )
    );

    let c_sub_rc = VersionConstraint::parse("1.2.3-rc-+");
    assert_eq!(c_sub_rc.as_str(), "1.2.3-rc-+");
    assert_eq!(
        c_sub_rc.interval(),
        &VersionInterval::new(
            Some(Version::new("1.2.3-rc")),
            Some(Version::new("1.2.3-rc-max")),
            true,
            true,
        )
    );

    let c_sub_dot = VersionConstraint::parse("1.0.+");
    assert_eq!(c_sub_dot.as_str(), "1.0.+");
    assert_eq!(
        c_sub_dot.interval(),
        &VersionInterval::new(
            Some(Version::new("1.0")),
            Some(Version::new("1.0.max")),
            true,
            true,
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
        VersionConstraint::from_version(Version::new("2.1")).generate_string(),
        "2.1"
    );
    assert_eq!(
        VersionConstraint::from_parts(
            VersionInterval::new(None, Some(Version::new("2.1")), false, true),
            None,
            None,
        )
        .generate_string(),
        "(,2.1]"
    );
}

#[test]
fn with_latest_updates_string_and_equality() {
    let base = VersionConstraint::from_version(Version::new("1.2"));
    let updated = base.with_latest(Some(Latest::Integration));
    assert_ne!(updated, base);
    assert_eq!(updated.as_str(), "1.2;latest.integration");
    assert_eq!(updated.latest(), Some(Latest::Integration));
    assert_eq!(updated.with_latest(None), base);
}

#[test]
fn merge() {
    let s0 = VersionConstraint::merge(&[
        VersionConstraint::parse("[1.0,3.2]"),
        VersionConstraint::parse("[3.0,4.0)"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2]");

    assert!(
        VersionConstraint::merge(&[
            VersionConstraint::parse("[1.0,2.0)"),
            VersionConstraint::parse("[3.0,4.0)"),
        ])
        .is_none()
    );

    assert!(
        VersionConstraint::merge(&[
            VersionConstraint::parse("[1.0,2.0)"),
            VersionConstraint::parse("[3.0,4.0)"),
            VersionConstraint::parse("2.8"),
        ])
        .is_none()
    );

    let s0 = VersionConstraint::merge(&[
        VersionConstraint::parse("[1.0,3.2)"),
        VersionConstraint::parse("[3.0,4.0)"),
        VersionConstraint::parse("2.8"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2)");

    let s0 = VersionConstraint::merge(&[
        VersionConstraint::parse("[1.0,3.2)"),
        VersionConstraint::parse("[3.0,4.0)"),
        VersionConstraint::parse("3.0"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2)&3.0");

    let s0 = VersionConstraint::merge(&[
        VersionConstraint::parse("[1.0,3.2)"),
        VersionConstraint::parse("[3.0,4.0)"),
        VersionConstraint::parse("3.1"),
    ])
    .unwrap()
    .generate_string();
    assert_eq!(s0, "[3.0,3.2)&3.1");

    assert!(
        VersionConstraint::merge(&[
            VersionConstraint::parse("[1.0,3.2)"),
            VersionConstraint::parse("[3.0,4.0)"),
            VersionConstraint::parse("3.2"),
        ])
        .is_none()
    );

    assert!(
        VersionConstraint::merge(&[
            VersionConstraint::parse("[1.0,3.2)"),
            VersionConstraint::parse("[3.0,4.0)"),
            VersionConstraint::parse("4.0"),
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
        VersionConstraint::parse(c0.as_str()).interval()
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
        VersionConstraint::parse("[1.0,2.0)"),
        VersionConstraint::parse("[3.0,4.0)"),
    ])
    .generate_string();
    assert_eq!(s0, "[3.0,4.0)");

    let s0 = VersionConstraint::relaxed_merge(&[
        VersionConstraint::parse("[1.0,2.0)"),
        VersionConstraint::parse("[3.0,4.0)"),
        VersionConstraint::parse("2.8"),
    ])
    .generate_string();
    assert_eq!(s0, "[3.0,4.0)");
}

#[test]
fn constraint_reconciliation() {
    let disjoint = [
        VersionConstraint::parse("[1.0,2.0)"),
        VersionConstraint::parse("[3.0,4.0)"),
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
