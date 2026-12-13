use std::cmp::Ordering;

use rustier_versions::{BigUint, Item, Separator, Version};

fn check(str_val: &str, expected: &[Item]) {
    assert_eq!(Version::parse_items(str_val), expected);
    let (first, others) = Version::tokenize(str_val);
    let mut combined = vec![first];
    combined.extend(others.into_iter().map(|(_, item)| item));
    assert_eq!(combined, expected);
}

#[test]
fn trait_impls_version_and_biguint() {
    use std::borrow::Borrow;

    let v: Version = "1.2.3".parse().unwrap();
    let s: &str = v.as_ref();
    let b: &str = v.borrow();
    assert_eq!(s, "1.2.3");
    assert_eq!(b, "1.2.3");
    assert_eq!(Version::default(), Version::zero());
    assert!("bad version".parse::<Version>().is_err());

    let n = BigUint::from(42u32);
    assert_eq!(<BigUint as AsRef<str>>::as_ref(&n), "42");
    assert_eq!(<BigUint as Borrow<str>>::borrow(&n), "42");
}

#[test]
fn separators() {
    assert_eq!(
        Version::tokenize("1.a-2_b"),
        (
            Item::Number(1),
            vec![
                (Separator::Dot, Item::tag("a")),
                (Separator::Hyphen, Item::Number(2)),
                (Separator::Underscore, Item::tag("b")),
            ]
        )
    );
    assert_eq!(
        Version::tokenize("1c2"),
        (
            Item::Number(1),
            vec![
                (Separator::None, Item::tag("c")),
                (Separator::None, Item::Number(2)),
            ]
        )
    );
}

#[test]
fn empty() {
    check("", &[Item::Number(0)]);
    check(".", &[Item::Number(0), Item::Number(0)]);
    check("1.", &[Item::Number(1), Item::Number(0)]);
    check("1-", &[Item::Number(1), Item::Number(0)]);
    check("1..2", &[Item::Number(1), Item::Number(0), Item::Number(2)]);
    check("-1", &[Item::Number(0), Item::Number(1)]);
}

#[test]
fn numbers() {
    check("00", &[Item::Number(0)]);
    check("999999999", &[Item::Number(999_999_999)]);
    check(
        "1000000000",
        &[Item::BigNumber(BigUint::from(1_000_000_000u64))],
    );
    check("0000000001", &[Item::BigNumber(BigUint::from(1u64))]);
    check(
        "2147483648",
        &[Item::BigNumber(BigUint::from(2_147_483_648u64))],
    );
}

#[test]
fn lower_case() {
    check(
        "1.0.FINAL",
        &[Item::Number(1), Item::Number(0), Item::tag("final")],
    );
    check(
        "1-~FoO",
        &[Item::Number(1), Item::tag("~"), Item::tag("foo")],
    );
}

#[test]
fn x() {
    check("1.x", &[Item::Number(1), Item::Max]);
    check("1.X", &[Item::Number(1), Item::Max]);
    check("1-x", &[Item::Number(1), Item::tag("x")]);
    check("1_x", &[Item::Number(1), Item::tag("x")]);
    check("1x", &[Item::Number(1), Item::tag("x")]);
    check("x", &[Item::tag("x")]);
    check("1.xy", &[Item::Number(1), Item::tag("xy")]);
}

#[test]
fn star() {
    check("1.*", &[Item::Number(1), Item::Max]);
    check("1.*.2", &[Item::Number(1), Item::Max, Item::Number(2)]);
    check("1.**", &[Item::Number(1), Item::tag("**")]);
    check("1-*", &[Item::Number(1), Item::tag("*")]);
    check("1*", &[Item::Number(1), Item::tag("*")]);
    check("*", &[Item::tag("*")]);
}

#[test]
fn plus() {
    assert_eq!(
        Version::tokenize("1.+"),
        (
            Item::Number(1),
            vec![
                (Separator::Dot, Item::Max),
                (Separator::Plus, Item::build_metadata("")),
            ]
        )
    );
    check(
        "1.+a",
        &[Item::Number(1), Item::Max, Item::build_metadata("a")],
    );
    check(
        "1-+a",
        &[Item::Number(1), Item::Number(0), Item::build_metadata("a")],
    );
    check(
        "1_+a",
        &[Item::Number(1), Item::Number(0), Item::build_metadata("a")],
    );
    check("+a", &[Item::Number(0), Item::build_metadata("a")]);
}

#[test]
fn min_max() {
    check("1.min", &[Item::Number(1), Item::Min]);
    check("1-MAX", &[Item::Number(1), Item::Max]);
    check("max1", &[Item::Max, Item::Number(1)]);
}

#[test]
fn abbreviations() {
    check(
        "1.1a1",
        &[
            Item::Number(1),
            Item::Number(1),
            Item::tag("alpha"),
            Item::Number(1),
        ],
    );
    check(
        "1.1B1",
        &[
            Item::Number(1),
            Item::Number(1),
            Item::tag("beta"),
            Item::Number(1),
        ],
    );
    check(
        "1.1m1",
        &[
            Item::Number(1),
            Item::Number(1),
            Item::tag("milestone"),
            Item::Number(1),
        ],
    );
    check("1.1a", &[Item::Number(1), Item::Number(1), Item::tag("a")]);
    check(
        "1.1a-1",
        &[
            Item::Number(1),
            Item::Number(1),
            Item::tag("a"),
            Item::Number(1),
        ],
    );
    check(
        "1.1a.1",
        &[
            Item::Number(1),
            Item::Number(1),
            Item::tag("a"),
            Item::Number(1),
        ],
    );
    check(
        "1.1c1",
        &[
            Item::Number(1),
            Item::Number(1),
            Item::tag("c"),
            Item::Number(1),
        ],
    );
}

#[test]
fn build_metadata() {
    check("1+", &[Item::Number(1), Item::build_metadata("")]);
    check(
        "1+Foo.BAR-1+x_2",
        &[Item::Number(1), Item::build_metadata("Foo.BAR-1+x_2")],
    );
    check(
        "1.0-rc+a+b",
        &[
            Item::Number(1),
            Item::Number(0),
            Item::tag("rc"),
            Item::build_metadata("a+b"),
        ],
    );
}

#[test]
fn non_ascii() {
    check(
        "1.0-éa",
        &[Item::Number(1), Item::Number(0), Item::tag("éa")],
    );
    check(
        "1.0-ÉA",
        &[Item::Number(1), Item::Number(0), Item::tag("éa")],
    );
    check(
        "1.0-日本語",
        &[Item::Number(1), Item::Number(0), Item::tag("日本語")],
    );
    // combining marks aren't letters
    check(
        "1.0-e\u{0301}",
        &[
            Item::Number(1),
            Item::Number(0),
            Item::tag("e"),
            Item::tag("\u{0301}"),
        ],
    );
    assert_eq!(
        Version::new("1.0-éa").cmp(&Version::new("1.0-éb")),
        Ordering::Less
    );
    assert_eq!(
        Version::new("1.0-ÉA").compare_semantic(&Version::new("1.0-éa")),
        Ordering::Equal
    );
}

#[test]
fn locale_independent_lowercasing() {
    // Ported from VersionTokenizerLocaleTests.scala
    assert_eq!(
        Version::new("1.0.FINAL").compare_semantic(&Version::new("1.0")),
        Ordering::Equal
    );
    assert_eq!(
        Version::parse_items("1.0.FINAL"),
        vec![Item::Number(1), Item::Number(0), Item::tag("final")]
    );
    assert_eq!(
        Version::parse_items("1.MIN"),
        vec![Item::Number(1), Item::Min]
    );
    assert_eq!(
        Version::parse_items("1-~\u{0130}"),
        vec![Item::Number(1), Item::tag("~"), Item::tag("i\u{0307}")]
    );
}
