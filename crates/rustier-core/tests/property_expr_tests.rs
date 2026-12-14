use std::collections::BTreeMap;

use rustier_core::{MAX_DEPTH, MAX_EXPANDED_LENGTH, PropertyExpr, SimplePart};

#[test]
fn composite_parts_are_matchable_from_outside_the_crate() {
    let value = "release-${revision}.jar";
    let PropertyExpr::Composite { parts, raw } = PropertyExpr::parse(value) else {
        panic!("expected a composite property");
    };
    assert_eq!(raw, value);
    let [
        SimplePart::Literal(prefix),
        SimplePart::Reference { name, raw },
        SimplePart::Literal(suffix),
    ] = parts.as_slice()
    else {
        panic!("unexpected property parts: {parts:?}");
    };
    assert_eq!(prefix, "release-");
    assert_eq!(name, "revision");
    assert_eq!(raw, "${revision}");
    assert_eq!(suffix, ".jar");
}

fn substitute(value: &str, properties: &BTreeMap<String, String>, trim: bool) -> String {
    PropertyExpr::parse(value).substitute(properties, trim)
}

fn doubling_chain(length: usize, first: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("p0".to_owned(), first.to_owned());
    for i in 1..=length {
        map.insert(
            format!("p{i}"),
            format!("${{p{prev}}}${{p{prev}}}", prev = i - 1),
        );
    }
    map
}

fn linear_chain(length: usize) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("p0".to_owned(), "value".to_owned());
    for i in 1..=length {
        map.insert(format!("p{i}"), format!("${{p{prev}}}", prev = i - 1));
    }
    map
}

#[test]
fn doubling_chain_small() {
    let props = doubling_chain(10, "ab");
    assert_eq!(substitute("${p10}", &props, false), "ab".repeat(1024));
}

#[test]
fn doubling_chain_empty_values() {
    let props = doubling_chain(60, "");
    assert_eq!(substitute("a${p60}b", &props, false), "ab");
}

#[test]
fn doubling_chain_too_large() {
    let props = doubling_chain(40, "x");
    assert_eq!(substitute("${p40}", &props, false), "${p40}");
    assert_eq!(substitute("a-${p40}-b", &props, false), "a-${p40}-b");
}

#[test]
fn doubling_chain_too_large_memoized() {
    let half = MAX_EXPANDED_LENGTH / 2 + 1;
    let mut props = BTreeMap::new();
    props.insert("big".to_owned(), "x".repeat(half));
    for i in 1..=3 {
        props.insert(format!("q{i}"), format!("${{big}}{i}"));
    }
    props.insert("all".to_owned(), "${q1}${q2}${q3}".to_owned());
    assert_eq!(substitute("${all}", &props, false), "${all}");
}

#[test]
fn linear_chain_long() {
    let length = MAX_DEPTH - 10;
    let props = linear_chain(length);
    assert_eq!(
        substitute(&format!("${{p{length}}}"), &props, false),
        "value"
    );
}

#[test]
fn linear_chain_long_composite() {
    let length = MAX_DEPTH - 10;
    let mut props = BTreeMap::new();
    props.insert("p0".to_owned(), "value".to_owned());
    for i in 1..=length {
        props.insert(format!("p{i}"), format!("${{p{prev}}}-", prev = i - 1));
    }
    assert_eq!(
        substitute(&format!("${{p{length}}}"), &props, false),
        format!("value{}", "-".repeat(length))
    );
}

#[test]
fn linear_chain_too_deep() {
    let length = 100_000;
    let props = linear_chain(length);
    let expr = format!("a-${{p{length}}}-b");
    assert_eq!(substitute(&expr, &props, false), expr);
}

#[test]
fn cycles() {
    let mut props = BTreeMap::new();
    props.insert("a".to_owned(), "${b}".to_owned());
    props.insert("b".to_owned(), "${a}".to_owned());
    assert_eq!(substitute("${a}", &props, false), "${a}");

    let mut comp = BTreeMap::new();
    comp.insert("a".to_owned(), "1${b}".to_owned());
    comp.insert("b".to_owned(), "2${a}".to_owned());
    assert_eq!(substitute("x-${a}-y", &comp, false), "x-${a}-y");

    let mut self_ref = BTreeMap::new();
    self_ref.insert("a".to_owned(), "${a}".to_owned());
    assert_eq!(substitute("${a}", &self_ref, false), "${a}");
}

#[test]
fn memoization_keeps_trimming() {
    let mut props = BTreeMap::new();
    props.insert("a".to_owned(), " 1 ".to_owned());
    props.insert("b".to_owned(), " ${a} ".to_owned());
    props.insert("c".to_owned(), "${b}-${b}".to_owned());

    assert_eq!(substitute("${c}", &props, true), "1-1");
    assert_eq!(substitute("${c}", &props, false), "  1  -  1  ");
}
