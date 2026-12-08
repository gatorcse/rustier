use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use rustier_versions::{BigUint, Item, Version};

fn compare(first: &str, second: &str) -> Ordering {
    Version::new(first).compare_semantic(&Version::new(second))
}

fn compare_total(first: &str, second: &str) -> Ordering {
    Version::new(first).cmp(&Version::new(second))
}

fn assert_increasing(versions: &[&str]) {
    for pair in versions.windows(2) {
        assert_eq!(
            compare(pair[0], pair[1]),
            Ordering::Less,
            "expected {:?} < {:?} semantically",
            pair[0],
            pair[1]
        );
    }
}

fn assert_increasing_total(versions: &[&str]) {
    for pair in versions.windows(2) {
        assert_eq!(
            compare_total(pair[0], pair[1]),
            Ordering::Less,
            "expected {:?} < {:?} in total order",
            pair[0],
            pair[1]
        );
    }
}

fn hash_of(v: &Version) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[test]
fn stack_overflow() {
    let s = ".".repeat(100_000);
    let v = Version::new(s);
    assert!(v.is_empty());
}

#[test]
fn empty() {
    let v0 = Version::new("0");
    let v = Version::new("");
    assert!(v0.is_empty());
    assert!(v.is_empty());
}

#[test]
fn max() {
    let v21 = Version::new("2.1");
    let v22 = Version::new("2.2");
    let v23 = Version::new("2.3");
    let v24 = Version::new("2.4");
    let v241 = Version::new("2.4.1");

    let list = [v21, v22, v23, v24, v241.clone()];
    let max = list.into_iter().max().unwrap();
    assert_eq!(max, v241);
}

#[test]
fn build_metadata() {
    assert_eq!(compare("1.2", "1.2+foo"), Ordering::Equal);
    assert_eq!(compare("2.0", "2.0+20130313144700"), Ordering::Equal);
    assert_eq!(compare("2.0+20130313144700", "2.0.2"), Ordering::Less);

    // Semver § 10: two versions that differ only in the build metadata have the same precedence
    assert_eq!(compare("1.2+bar", "1.2+foo"), Ordering::Equal);
    assert_eq!(compare("1.2+bar.1", "1.2+bar.2"), Ordering::Equal);
}

#[test]
fn build_metadata_total() {
    assert_eq!(compare_total("1.2", "1.2+foo"), Ordering::Less);
    assert_eq!(compare_total("2.0", "2.0+20130313144700"), Ordering::Less);
    assert_eq!(compare_total("2.0+20130313144700", "2.0.2"), Ordering::Less);

    assert_eq!(compare_total("1.2+bar", "1.2+foo"), Ordering::Less);
    assert_eq!(compare_total("1.2+bar.1", "1.2+bar.2"), Ordering::Less);

    // scalajs-scalalib is published as <scalaVersion>+<scalaJsVersion>
    assert_eq!(
        compare_total("2.13.16+1.18.2", "2.13.16+1.19.0"),
        Ordering::Less
    );
}

#[test]
fn build_metadata_should_not_parse() {
    assert_eq!(
        Version::new("1.2+bar.2").items(),
        &[
            Item::Number(1),
            Item::Number(2),
            Item::build_metadata("bar.2")
        ]
    );
    assert_eq!(
        Version::new("1.2+bar-2").items(),
        &[
            Item::Number(1),
            Item::Number(2),
            Item::build_metadata("bar-2")
        ]
    );
    assert_eq!(
        Version::new("1.2+bar+foo").items(),
        &[
            Item::Number(1),
            Item::Number(2),
            Item::build_metadata("bar+foo")
        ]
    );
}

#[test]
fn empty_version() {
    assert_eq!(compare("0", ""), Ordering::Equal);
}

#[test]
fn numeric_ordering() {
    assert_eq!(compare("2", "10"), Ordering::Less);
    assert_eq!(compare("1.2", "1.10"), Ordering::Less);
    assert_eq!(compare("1.0.2", "1.0.10"), Ordering::Less);
    assert_eq!(compare("1.0.0.2", "1.0.0.10"), Ordering::Less);
    assert_eq!(
        compare("1.0.20101206.111434.1", "1.0.20101206.111435.1"),
        Ordering::Less
    );
    assert_eq!(
        compare("1.0.20101206.111434.2", "1.0.20101206.111434.10"),
        Ordering::Less
    );
}

#[test]
fn delimiters() {
    assert_eq!(compare("1.0", "1-0"), Ordering::Equal);
    assert_eq!(compare("1.0", "1_0"), Ordering::Equal);
    assert_eq!(compare("1.a", "1a"), Ordering::Equal);
}

#[test]
fn leading_zeros_are_semantically_irrelevant() {
    assert_eq!(compare("1", "01"), Ordering::Equal);
    assert_eq!(compare("1.2", "1.002"), Ordering::Equal);
    assert_eq!(compare("1.2.3", "1.2.0003"), Ordering::Equal);
    assert_eq!(compare("1.2.3.4", "1.2.3.00004"), Ordering::Equal);
}

#[test]
fn trailing_zeros_are_semantically_irrelevant() {
    assert_eq!(compare("1", "1.0.0.0.0.0.0.0.0.0.0.0.0.0"), Ordering::Equal);
    assert_eq!(compare("1", "1-0-0-0-0-0-0-0-0-0-0-0-0-0"), Ordering::Equal);
    assert_eq!(compare("1", "1.0-0.0-0.0-0.0-0.0-0.0-0.0"), Ordering::Equal);
    assert_eq!(compare("1", "1.0000000000000"), Ordering::Equal);
    assert_eq!(compare("1.0", "1.0.0"), Ordering::Equal);
}

#[test]
fn trailing_zeros_before_qualifier_are_semantically_irrelevant() {
    assert_eq!(compare("1.0-ga", "1.0.0-ga"), Ordering::Equal);
    assert_eq!(compare("1.0.ga", "1.0.0.ga"), Ordering::Equal);
    assert_eq!(compare("1.0ga", "1.0.0ga"), Ordering::Equal);

    assert_eq!(compare("1.0-alpha", "1.0.0-alpha"), Ordering::Equal);
    assert_eq!(compare("1.0.alpha", "1.0.0.alpha"), Ordering::Equal);
    assert_eq!(compare("1.0alpha", "1.0.0alpha"), Ordering::Equal);
    assert_eq!(
        compare("1.0-alpha-snapshot", "1.0.0-alpha-snapshot"),
        Ordering::Equal
    );
    assert_eq!(
        compare("1.0.alpha.snapshot", "1.0.0.alpha.snapshot"),
        Ordering::Equal
    );

    assert_eq!(compare("1.x.0-alpha", "1.x.0.0-alpha"), Ordering::Equal);
    assert_eq!(compare("1.x.0.alpha", "1.x.0.0.alpha"), Ordering::Equal);
    assert_eq!(
        compare("1.x.0-alpha-snapshot", "1.x.0.0-alpha-snapshot"),
        Ordering::Equal
    );
    assert_eq!(
        compare("1.x.0.alpha.snapshot", "1.x.0.0.alpha.snapshot"),
        Ordering::Equal
    );

    assert_eq!(compare("1.1.0.0-alpha-1", "1.1.0-beta"), Ordering::Less);
    assert_eq!(compare("1.1.0.0-alpha.1", "1.1.0-beta"), Ordering::Less);
    assert_eq!(compare("1.3.0.Beta1", "1.3.0.Final"), Ordering::Less);

    assert_eq!(compare("4.1.0-173", "4.1.1-178"), Ordering::Less);
}

#[test]
fn trailing_delimiters_are_semantically_irrelevant() {
    assert_eq!(compare("1", "1............."), Ordering::Equal);
    assert_eq!(compare("1", "1-------------"), Ordering::Equal);
    assert_eq!(compare("1.0", "1............."), Ordering::Equal);
    assert_eq!(compare("1.0", "1-------------"), Ordering::Equal);
}

#[test]
fn initial_delimiters() {
    assert_eq!(compare("0.1", ".1"), Ordering::Equal);
    assert_eq!(compare("0.0.1", "..1"), Ordering::Equal);
    assert_eq!(compare("0.1", "-1"), Ordering::Equal);
    assert_eq!(compare("0.0.1", "--1"), Ordering::Equal);
}

#[test]
fn consecutive_delimiters() {
    assert_eq!(compare("1.0.1", "1..1"), Ordering::Equal);
    assert_eq!(compare("1.0.0.1", "1...1"), Ordering::Equal);
    assert_eq!(compare("1.0.1", "1--1"), Ordering::Equal);
    assert_eq!(compare("1.0.0.1", "1---1"), Ordering::Equal);
}

#[test]
fn unlimited_number_of_version_components() {
    assert_eq!(
        compare(
            "1.0.1.2.3.4.5.6.7.8.9.0.1.2.10",
            "1.0.1.2.3.4.5.6.7.8.9.0.1.2.3"
        ),
        Ordering::Greater
    );
}

#[test]
fn unlimited_number_of_digits_in_numeric_component() {
    assert_eq!(
        compare(
            "1.1234567890123456789012345678901",
            "1.123456789012345678901234567891"
        ),
        Ordering::Greater
    );
}

#[test]
fn transition_from_digit_to_letter_and_vice_versa() {
    assert_eq!(compare("1alpha10", "1.alpha.10"), Ordering::Equal);
    assert_eq!(compare("1alpha10", "1-alpha-10"), Ordering::Equal);

    assert_eq!(compare("1.alpha10", "1.alpha2"), Ordering::Greater);
    assert_eq!(compare("10alpha", "1alpha"), Ordering::Greater);
}

#[test]
fn well_known_qualifier_ordering() {
    assert_eq!(compare("1-dev1", "1-alpha1"), Ordering::Less);
    assert_eq!(compare("1-alpha1", "1-a1"), Ordering::Equal);
    assert_eq!(compare("1-alpha", "1-beta"), Ordering::Less);
    assert_eq!(compare("1-beta1", "1-b1"), Ordering::Equal);
    assert_eq!(compare("1-beta", "1-pre"), Ordering::Less);
    assert_eq!(compare("1-pre", "1-milestone"), Ordering::Less);
    assert_eq!(compare("1-milestone1", "1-m1"), Ordering::Equal);
    assert_eq!(compare("1-milestone", "1-rc"), Ordering::Less);
    assert_eq!(compare("1-rc", "1-cr"), Ordering::Equal);
    assert_eq!(compare("1-rc", "1-snapshot"), Ordering::Less);
    assert_eq!(compare("1-snapshot", "1"), Ordering::Less);

    assert_eq!(compare_total("1", "1-ga"), Ordering::Less);
    assert_eq!(compare_total("1", "1.ga.0.ga"), Ordering::Less);
    assert_eq!(compare_total("1.0", "1-ga"), Ordering::Less);
    assert_eq!(compare_total("1", "1-ga.ga"), Ordering::Less);
    assert_eq!(compare_total("1", "1-ga-ga"), Ordering::Less);
    assert_eq!(compare_total("A", "A.ga.ga"), Ordering::Less);
    assert_eq!(compare_total("A", "A-ga-ga"), Ordering::Less);
    assert_eq!(compare_total("1-ga", "1-final"), Ordering::Less);
    assert_eq!(compare_total("1", "1-final"), Ordering::Less);
    assert_eq!(compare("1", "1-ga"), Ordering::Equal);
    assert_eq!(compare("1", "1-ga-ga"), Ordering::Equal);
    assert_eq!(compare("1-ga", "1-final"), Ordering::Equal);

    assert_eq!(compare("1-final", "1-sp"), Ordering::Less);
    assert_eq!(compare("1", "1-sp"), Ordering::Less);

    assert_eq!(
        compare("2.12.4-bin-typelevel-4", "2.12.4"),
        Ordering::Greater
    );

    assert_eq!(compare("A.rc.1", "A.ga.1"), Ordering::Less);
    assert_eq!(compare("A.sp.1", "A.ga.1"), Ordering::Greater);
    assert_eq!(compare("A.rc.x", "A.ga.x"), Ordering::Less);
    assert_eq!(compare("A.sp.x", "A.ga.x"), Ordering::Greater);
}

#[test]
fn well_known_qualifier_versus_unknown_qualifier_ordering() {
    assert_eq!(compare("1-milestone", "1-rc"), Ordering::Less);
    assert_eq!(compare("1-milestone", "1-beta"), Ordering::Greater);
    assert_eq!(compare("1-M1", "1-rc1"), Ordering::Less);

    assert_eq!(compare("1-abc", "1-alpha"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1-beta"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1-milestone"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1-pre"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1-rc"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1-snapshot"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1"), Ordering::Greater);
    assert_eq!(compare("1-abc", "1-sp"), Ordering::Greater);

    assert_eq!(compare("1.0m", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0-m", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0.m", "1.0"), Ordering::Greater);

    assert_eq!(compare("1.0m1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0-m1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0.m1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0m.1", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0m-1", "1.0"), Ordering::Greater);

    assert_eq!(compare("1.0.1-MF", "1.0.0"), Ordering::Greater);
    assert_eq!(compare("1.0.1-MF", "1.0.1"), Ordering::Greater);
    assert_eq!(compare("1.0.1-MF", "1.0.2"), Ordering::Less);
    assert_eq!(compare("1.0.1-X20", "1.0.0"), Ordering::Greater);
    assert_eq!(compare("1.0.1-X20", "1.0.1"), Ordering::Greater);
    assert_eq!(compare("1.0.1-X20", "1.0.2"), Ordering::Less);
    assert_eq!(compare("1.0.1-SNAP12", "1.0.0"), Ordering::Greater);
    assert_eq!(compare("1.0.1-SNAP12", "1.0.1"), Ordering::Greater);
    assert_eq!(compare("1.0.1-SNAP12", "1.0.2"), Ordering::Less);
}

#[test]
fn single_char_qualifiers_only_recognized_if_followed_by_number() {
    assert_eq!(compare("1.0a", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0-a", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0.a", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0b", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0-b", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0.b", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0m", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0-m", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0.m", "1.0"), Ordering::Greater);

    assert_eq!(compare("1.0a1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0-a1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0.a1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0b1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0-b1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0.b1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0m1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0-m1", "1.0"), Ordering::Less);
    assert_eq!(compare("1.0.m1", "1.0"), Ordering::Less);

    assert_eq!(compare("1.0a.1", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0a-1", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0b.1", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0b-1", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0m.1", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.0m-1", "1.0"), Ordering::Greater);
}

#[test]
fn unknown_qualifier_ordering() {
    assert_eq!(compare("1-abc", "1-abcd"), Ordering::Less);
    assert_eq!(compare("1-abc", "1-bcd"), Ordering::Less);
    assert_eq!(compare("1-abc", "1-aac"), Ordering::Greater);
}

#[test]
fn case_insensitive_ordering_of_qualifiers() {
    assert_eq!(compare("1.alpha", "1.ALPHA"), Ordering::Equal);
    assert_eq!(compare("1.alpha", "1.Alpha"), Ordering::Equal);

    assert_eq!(compare("1.beta", "1.BETA"), Ordering::Equal);
    assert_eq!(compare("1.beta", "1.Beta"), Ordering::Equal);

    assert_eq!(compare("1.milestone", "1.MILESTONE"), Ordering::Equal);
    assert_eq!(compare("1.milestone", "1.Milestone"), Ordering::Equal);

    assert_eq!(compare("1.rc", "1.RC"), Ordering::Equal);
    assert_eq!(compare("1.rc", "1.Rc"), Ordering::Equal);
    assert_eq!(compare("1.cr", "1.CR"), Ordering::Equal);
    assert_eq!(compare("1.cr", "1.Cr"), Ordering::Equal);

    assert_eq!(compare("1.snapshot", "1.SNAPSHOT"), Ordering::Equal);
    assert_eq!(compare("1.snapshot", "1.Snapshot"), Ordering::Equal);

    assert_eq!(compare("1.ga", "1.GA"), Ordering::Equal);
    assert_eq!(compare("1.ga", "1.Ga"), Ordering::Equal);
    assert_eq!(compare("1.final", "1.FINAL"), Ordering::Equal);
    assert_eq!(compare("1.final", "1.Final"), Ordering::Equal);

    assert_eq!(compare("1.sp", "1.SP"), Ordering::Equal);
    assert_eq!(compare("1.sp", "1.Sp"), Ordering::Equal);

    assert_eq!(compare("1.unknown", "1.UNKNOWN"), Ordering::Equal);
    assert_eq!(compare("1.unknown", "1.Unknown"), Ordering::Equal);
}

#[test]
fn qualifier_versus_number_ordering() {
    assert_eq!(compare("1-ga", "1-1"), Ordering::Less);
    assert_eq!(compare("1.ga", "1.1"), Ordering::Less);
    assert_eq!(compare_total("1-ga", "1.0"), Ordering::Greater);
    assert_eq!(compare_total("1.ga", "1.0"), Ordering::Greater);
    assert_eq!(compare("1-ga", "1.0"), Ordering::Equal);

    assert_eq!(compare("1-ga-1", "1-0-1"), Ordering::Less);
    assert_eq!(compare("1.ga.1", "1.0.1"), Ordering::Less);

    assert_eq!(compare("1.sp", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.sp", "1.1"), Ordering::Less);

    assert_eq!(compare("1-abc", "1-1"), Ordering::Less);
    assert_eq!(compare("1.abc", "1.1"), Ordering::Less);

    assert_eq!(compare("1-xyz", "1-1"), Ordering::Less);
    assert_eq!(compare("1.xyz", "1.1"), Ordering::Less);
}

#[test]
fn release_qualifiers_mid_version() {
    assert_eq!(compare("1.rc.0.ga", "1.rc"), Ordering::Equal);
    assert_eq!(compare("1.rc.ga1", "1.rc.0.ga"), Ordering::Greater);
    assert_eq!(compare("1.rc.ga1", "1.rc"), Ordering::Greater);
    assert_eq!(compare("1.rc.ga1", "1.rc.0.1"), Ordering::Equal);
    assert_eq!(compare("1-a.0", "1a"), Ordering::Equal);
    assert_eq!(compare("1a", "1a-ga0"), Ordering::Equal);
    assert_eq!(compare("1-a.0", "1a-ga0"), Ordering::Equal);
    assert_eq!(compare("1.rc-0", "1.0rc"), Ordering::Equal);
    assert_eq!(compare("1.0rc", "1.rc.final"), Ordering::Equal);
    assert_eq!(compare("1.rc-0", "1.rc.final"), Ordering::Equal);
    assert_eq!(compare("1.final.", "1-0"), Ordering::Equal);
    assert_eq!(compare("1-0", "1final.final"), Ordering::Equal);
    assert_eq!(compare("1.final.", "1final.final"), Ordering::Equal);
    assert_eq!(compare("1final.final", "1-.final.0"), Ordering::Equal);
    assert_eq!(compare("1-rc-ga-1", "1-rc-0-1"), Ordering::Equal);
    assert_eq!(compare("1-rc-ga-1", "1-rc-1"), Ordering::Less);
    assert_eq!(compare("1ga2-0", "1.final.1"), Ordering::Greater);
    assert_eq!(compare("1-ga-pre", "1-0-pre"), Ordering::Greater);
    assert_eq!(compare("1-ga-pre", "1"), Ordering::Less);
}

#[test]
fn compare_refines_compare_semantic() {
    fn sign(o: Ordering) -> i32 {
        match o {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }
    fn check(first: &str, second: &str) {
        let semantic = sign(compare(first, second));
        assert!(sign(compare_total(first, second)) * semantic >= 0);
        assert!(sign(compare_total(second, first)) * semantic <= 0);
        assert_ne!(compare_total(first, second), Ordering::Equal);
    }

    check("1-ga-pre", "1");
    check("1final.final", "1-.final.0");
    check("1ga2-0", "1.final.1");
    check("1-ga-1", "1-0-1");
    check("1.ga.1", "1.0.1");

    assert_eq!(compare_total("1-ga-pre", "1"), Ordering::Less);
    assert_eq!(compare_total("1ga2-0", "1.final.1"), Ordering::Greater);
    assert_eq!(compare_total("1-ga-1", "1-0-1"), Ordering::Less);
}

#[test]
fn minimum_segment() {
    assert_eq!(compare("1.min", "1.0-alpha-1"), Ordering::Less);
    assert_eq!(compare("1.min", "1.0-SNAPSHOT"), Ordering::Less);
    assert_eq!(compare("1.min", "1.0"), Ordering::Less);
    assert_eq!(compare("1.min", "1.9999999999"), Ordering::Less);

    assert_eq!(compare("1.min", "1.MIN"), Ordering::Equal);

    assert_eq!(compare("1.min", "0.99999"), Ordering::Greater);
    assert_eq!(compare("1.min", "0.max"), Ordering::Greater);
}

#[test]
fn maximum_segment() {
    assert_eq!(compare("1.max", "1.0-alpha-1"), Ordering::Greater);
    assert_eq!(compare("1.max", "1.0-SNAPSHOT"), Ordering::Greater);
    assert_eq!(compare("1.max", "1.0"), Ordering::Greater);
    assert_eq!(compare("1.max", "1.9999999999"), Ordering::Greater);

    assert_eq!(compare("1.*", "1.9999999999"), Ordering::Greater);
    assert_eq!(compare("1.+", "1.9999999999"), Ordering::Greater);
    assert_eq!(compare("1.x", "1.9999999999"), Ordering::Greater);

    assert_eq!(compare("1.max", "1.MAX"), Ordering::Equal);

    assert_eq!(compare("1.max", "2.0-alpha-1"), Ordering::Less);
    assert_eq!(compare("1.max", "2.min"), Ordering::Less);
}

#[test]
fn version_evolution() {
    assert_increasing(&[
        "0.9.9-SNAPSHOT",
        "0.9.9",
        "0.9.10-SNAPSHOT",
        "0.9.10",
        "1.0-alpha-2-SNAPSHOT",
        "1.0-alpha-2",
        "1.0-alpha-10-SNAPSHOT",
        "1.0-alpha-10",
        "1.0-beta-1-SNAPSHOT",
        "1.0-beta-1",
        "1.0-rc-1-SNAPSHOT",
        "1.0-rc-1",
        "1.0-SNAPSHOT",
        "1.0",
        "1.0-sp-1-SNAPSHOT",
        "1.0-sp-1",
    ]);
    assert_eq!(
        compare("1.0-sp-1", "1.0.1-alpha-1-SNAPSHOT"),
        Ordering::Less
    );
    assert_increasing(&[
        "1.0.1-alpha-1-SNAPSHOT",
        "1.0.1-alpha-1",
        "1.0.1-beta-1-SNAPSHOT",
        "1.0.1-beta-1",
        "1.0.1-rc-1-SNAPSHOT",
        "1.0.1-rc-1",
        "1.0.1-SNAPSHOT",
        "1.0.1",
        "1.1-SNAPSHOT",
        "1.1",
    ]);

    assert_increasing(&["1.0-alpha", "1.0", "1.0-1"]);
    assert_increasing(&["1.0.alpha", "1.0", "1.0-1"]);
    assert_increasing(&["1.0-alpha", "1.0", "1.0.1"]);
    assert_increasing(&["1.0.alpha", "1.0", "1.0.1"]);

    assert_increasing(&[
        "1.0-alpha1",
        "1.0-M1",
        "1.0-RC1",
        "1.0",
        "1.0-MF",
        "1.0-X1",
        "2.0",
        "2.0.2",
    ]);
    assert_increasing(&[
        "1.0.0-alpha3",
        "1.0.0-beta3",
        "1.0.0-pre3",
        "1.0.0-M3",
        "1.0.0-RC3",
        "1.0.0",
    ]);
    assert_increasing(&["1.0.0-pre1", "1.0.0-pre2", "1.0.0-PRE10", "1.0.0"]);
    assert_increasing(&["1.0.0.pre3", "1.0.0"]);
    assert_increasing(&["1.0-RC1", "1.0", "1.0a", "1.0-MF", "1.0-X1", "2.0", "2.0.2"]);
}

#[test]
fn special_start_char() {
    let v = Version::new("[1.2.0]");
    assert_eq!(
        v.items(),
        &[
            Item::tag("["),
            Item::Number(1),
            Item::Number(2),
            Item::Number(0),
            Item::tag("]")
        ]
    );
}

#[test]
fn x_handling() {
    let v = Version::new("1.x.0-alpha");
    assert_eq!(
        v.items(),
        &[
            Item::Number(1),
            Item::Max,
            Item::Number(0),
            Item::tag("alpha")
        ]
    );
}

#[test]
fn total_order() {
    let equivalent: Vec<&[&str]> = vec![
        &[
            "1",
            "1.0",
            "1.0.0",
            "1.0.0.0",
            "1.0000000000000",
            "01",
            "1-",
        ],
        &["1.2", "1.2+foo", "1.2+bar", "1.02"],
        &[
            "1.0-alpha",
            "1.0.0-alpha",
            "1.0alpha",
            "1.0.ALPHA",
            "1.0_alpha",
        ],
        &["1.0-rc", "1.0-cr", "1.0.0-rc", "1.0rc", "1.0.RC"],
        &["1.0-m1", "1.0-milestone-1", "1.0m1", "1.0.0-milestone-1"],
        &[
            "1.1.0",
            "1.1",
            "1.1.0.Final",
            "1.1.0.GA",
            "1.1.0-final",
            "1.1.0-ga",
        ],
    ];

    // consistentWithEquals + antisymmetric
    for group in &equivalent {
        for &first in *group {
            for &second in *group {
                let a = Version::new(first);
                let b = Version::new(second);
                assert_eq!(a.cmp(&b) == Ordering::Equal, a == b);
                assert_eq!(a.compare_semantic(&b), Ordering::Equal);
                assert_eq!(a.cmp(&b), b.cmp(&a).reverse());
            }
        }
    }

    // sortedAndHashedAgree
    for group in &equivalent {
        let versions: Vec<Version> = group.iter().map(|&s| Version::new(s)).collect();
        let hashed: HashSet<Version> = versions.iter().cloned().collect();
        let sorted: BTreeSet<Version> = versions.iter().cloned().collect();
        let distinct: HashSet<&str> = group.iter().copied().collect();
        assert_eq!(hashed.len(), distinct.len());
        assert_eq!(sorted.len(), hashed.len());
        for v in &sorted {
            assert!(hashed.contains(v));
        }
    }

    // hashCodeConsistent
    for group in &equivalent {
        for &first in *group {
            for &second in *group {
                let a = Version::new(first);
                let b = Version::new(second);
                if a == b {
                    assert_eq!(hash_of(&a), hash_of(&b));
                }
            }
        }
    }

    // pvp
    assert_eq!(compare_total("1.0.0", "1.0.0.0"), Ordering::Less);
    assert_eq!(compare_total("1", "1.0"), Ordering::Less);
    assert_eq!(compare_total("2.0.1", "1.3.2"), Ordering::Greater);

    // releaseQualifiers
    assert_eq!(compare("1.1.0", "1.1.0.Final"), Ordering::Equal);
    assert_eq!(compare("1.1.0", "1.1.0.GA"), Ordering::Equal);
    assert_eq!(compare("1.1.0.GA", "1.1.0.Final"), Ordering::Equal);
    assert_eq!(compare("4.1.100.Final", "4.1.100"), Ordering::Equal);

    assert_eq!(compare_total("1.1.0", "1.1.0.GA"), Ordering::Less);
    assert_eq!(compare_total("1.1.0.GA", "1.1.0.Final"), Ordering::Less);
    assert_eq!(compare_total("1.1.0.Final", "1.1.0.sp"), Ordering::Less);

    assert_eq!(compare("1.1.0", "1.1.0.sp"), Ordering::Less);
    assert_eq!(compare("1.1.0-SNAPSHOT", "1.1.0.Final"), Ordering::Less);

    // semanticOrderStillWins
    assert_eq!(compare_total("1.9", "1.10"), Ordering::Less);
    assert_eq!(compare_total("1.0-SNAPSHOT", "1.0"), Ordering::Less);
    assert_eq!(compare_total("1.0.0.0.0.1", "1.0.1"), Ordering::Less);
}

#[test]
fn is_stable() {
    assert!(Version::new("1.2.3").is_stable());
    assert!(Version::new("1.2.3-3").is_stable());
    assert!(!Version::new("1.2.3-SNAPSHOT").is_stable());
    assert!(!Version::new("1.2.3-snapshot").is_stable());
    assert!(!Version::new("1.2.3-Snapshot").is_stable());
    assert!(!Version::new("1.2.3.SNAPSHOT").is_stable());
    assert!(!Version::new("1.2.3-SNAPSHOT+4").is_stable());
    assert!(!Version::new("1.2.3-SNAPSHOT.1").is_stable());
    assert!(!Version::new("1.2.3-g12eafd3").is_stable());
    assert!(!Version::new("1.2.3-M2").is_stable());
    assert!(!Version::new("1.2.3-RC1").is_stable());
    assert!(!Version::new("9.4.25.v20191220").is_stable());

    // release qualifiers, in any case
    assert!(Version::new("3.10.1.Final").is_stable());
    assert!(Version::new("3.10.1.FINAL").is_stable());
    assert!(Version::new("3.10.1-final").is_stable());
    assert!(Version::new("1.2.3.GA").is_stable());
    assert!(Version::new("1.2.3-ga").is_stable());
    assert!(Version::new("1.2.3.SP").is_stable());
    assert!(Version::new("1.2.3.SP1").is_stable());
    assert!(Version::new("1.2.3.sp1").is_stable());
    assert!(Version::new("1.2.3.SP+4").is_stable());
    assert!(Version::new("1.2.3.Final+4").is_stable());
    assert!(Version::new("1.2.3_Final").is_stable());
    assert!(Version::new("1.2.3.GA1").is_stable());

    // release qualifiers along with anything else
    assert!(!Version::new("1.2.3.Final-SNAPSHOT").is_stable());
    assert!(!Version::new("1.2.3.final-snapshot").is_stable());
    assert!(!Version::new("1.2.3.SP1-RC1").is_stable());
    assert!(!Version::new("1.2.3.Final-foo").is_stable());
    assert!(!Version::new("1.2.3.Final.x").is_stable());
    assert!(!Version::new("1.2.3.Final.max").is_stable());
    assert!(!Version::new("1.2.3.GA+a").is_stable());
    assert!(!Version::new("1.2.3.GA-!").is_stable());
    assert!(!Version::new("1.2.3.GA\u{00e9}").is_stable());
    assert!(!Version::new("1.2.3.F\u{0130}NAL").is_stable());

    // pre-release qualifiers and their abbreviations
    assert!(!Version::new("1.2.3-alpha").is_stable());
    assert!(!Version::new("1.2.3a1").is_stable());
    assert!(!Version::new("1.2.3-b2").is_stable());
    assert!(!Version::new("1.2.3-m1").is_stable());
    assert!(!Version::new("1.2.3-CR1").is_stable());
    assert!(!Version::new("1.2.3-dev").is_stable());
    assert!(!Version::new("1.2.3-pre").is_stable());
    assert!(!Version::new("1.2.3.Final-CR1").is_stable());

    // other qualifier spellings are plain literals
    assert!(!Version::new("1.2.3.RELEASE").is_stable());
    assert!(!Version::new("1.2.3.Rel").is_stable());
    assert!(!Version::new("1.2.3.FIN").is_stable());
    assert!(!Version::new("1.2.3.G.A").is_stable());
    assert!(!Version::new("1.2.3.S.P").is_stable());

    // other letters
    assert!(!Version::new("1.2.3.Finale").is_stable());
    assert!(!Version::new("1.2.3.a1").is_stable());
    assert!(!Version::new("1.2.3.max").is_stable());
    assert!(!Version::new("1.2.min").is_stable());
    assert!(!Version::new("1.2.x").is_stable());
    assert!(!Version::new("1.2.3+Final").is_stable());
    assert!(!Version::new("1.2.3+foo").is_stable());
    assert!(!Version::new("1.2.3.\u{00e9}").is_stable());

    // no other letter stands for a release qualifier
    let non_ascii_letters: Vec<char> = (128..0x10000u32)
        .filter_map(char::from_u32)
        .filter(|c| c.is_alphabetic())
        .collect();
    for qualifier in ["Final", "GA", "SP"] {
        let chars: Vec<char> = qualifier.chars().collect();
        for idx in 0..chars.len() {
            for &c in &non_ascii_letters {
                let mut replaced = chars.clone();
                replaced[idx] = c;
                let suffix: String = replaced.into_iter().collect();
                let repr = format!("1.2.3.{suffix}");
                assert!(
                    !Version::new(&repr).is_stable(),
                    "expected {repr:?} not to be stable"
                );
            }
        }
    }

    // no leading number
    assert!(!Version::new("Final").is_stable());
    assert!(!Version::new("final.1").is_stable());
    assert!(!Version::new(".Final").is_stable());
    assert!(!Version::new("-Final").is_stable());

    // segments longer than 5 chars
    assert!(!Version::new("1.2.3Final").is_stable());
    assert!(!Version::new("1.2.3.Final1").is_stable());
    assert!(!Version::new("1.2.3.123456").is_stable());
    assert!(!Version::new("1.2.3_123456").is_stable());
    assert!(!Version::new("1.2.3+123456").is_stable());
    assert!(!Version::new("1.2.3.Final+20200101").is_stable());
    assert!(!Version::new("1.0.0+3-12345678").is_stable());

    // build metadata
    assert!(!Version::new("1.2.3+build").is_stable());
    assert!(!Version::new("1.2.3+build.1").is_stable());
    assert!(!Version::new("1.2.3+4-g12eafd3").is_stable());
    assert!(Version::new("1.2.3+4.5-6").is_stable());

    // all the separators of the tokenizer delimit segments
    assert!(Version::new("1_2_3_4").is_stable());
    assert!(Version::new("1.2.33+4567").is_stable());
    assert!(Version::new("1.2.3_4").is_stable());

    // no letters
    assert!(Version::new("").is_stable());
    assert!(Version::new("1.2.3+4").is_stable());
    assert!(Version::new("1.2.*").is_stable());
    assert!(Version::new("1.2.3-!").is_stable());
}

#[test]
fn ordering_doc_examples() {
    assert_eq!(compare("1.0.1", "1.0-1"), Ordering::Equal);

    assert_eq!(compare("1.0.1", "1.0.1e"), Ordering::Less);
    assert_eq!(compare("1.0.1.0", "1.0.1e"), Ordering::Less);

    assert_eq!(compare("1.0.1e", "1.0.1.2"), Ordering::Less);

    assert_eq!(compare("1.1.0", "1.1"), Ordering::Equal);

    assert_eq!(compare("1.1-alpha", "1.1-rc"), Ordering::Less);
    assert_eq!(compare("1.1-rc", "1.1-final"), Ordering::Less);

    assert_eq!(compare_total("1.1", "1.1-final"), Ordering::Less);
    assert_eq!(compare("1.1", "1.1-final"), Ordering::Equal);

    assert_eq!(compare("1.1", "1.1a"), Ordering::Less);
    assert_eq!(compare("1.1a", "1.1-foo"), Ordering::Less);

    assert_ne!(compare("1.1a", "1.1-alpha"), Ordering::Equal);
    assert_eq!(compare("1.1a1", "1.1-alpha-1"), Ordering::Equal);
    assert_ne!(compare("1.1a-1", "1.1-alpha-1"), Ordering::Equal);

    assert_eq!(compare("1.0-alpha-1", "1-beta"), Ordering::Less);
    assert_eq!(compare("1.0-alpha-1", "1.0-beta"), Ordering::Less);
    assert_eq!(compare("1.0-alpha-1", "1.0.0-beta"), Ordering::Less);
    assert_eq!(compare("1.0.0-alpha-1", "1-beta"), Ordering::Less);
    assert_eq!(compare("1.0.0-alpha-1", "1.0-beta"), Ordering::Less);
    assert_eq!(compare("1.0.0-alpha-1", "1.0.0-beta"), Ordering::Less);
}

#[test]
fn ordering_doc_qualifier_list() {
    assert_increasing_total(&[
        "1-alpha",
        "1-beta",
        "1-milestone",
        "1-rc",
        "1-snapshot",
        "1",
        "1-ga",
        "1-final",
        "1-sp",
        "1-zzz",
        "1-1",
    ]);
    assert_eq!(compare("1-cr", "1-rc"), Ordering::Equal);
    assert_eq!(compare("1-m1", "1-milestone1"), Ordering::Equal);
    assert_eq!(compare("1-dev", "1-alpha"), Ordering::Less);
    assert_eq!(compare("1-beta", "1-pre"), Ordering::Less);
    assert_eq!(compare("1-pre", "1-milestone"), Ordering::Less);
}

#[test]
fn big_uint_sanity() {
    assert_eq!(BigUint::from_digits("000").as_str(), "0");
    assert_eq!(BigUint::from_digits("001").as_str(), "1");
}
