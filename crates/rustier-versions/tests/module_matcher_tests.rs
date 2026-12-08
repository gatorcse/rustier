use std::collections::{BTreeMap, BTreeSet};

use rustier_versions::{ModuleMatcher, ModuleMatchers};

fn check(matcher: &ModuleMatcher, org: &str, name: &str) {
    assert!(matcher.matches(org, name));
}

fn check_not(matcher: &ModuleMatcher, org: &str, name: &str) {
    assert!(!matcher.matches(org, name));
}

#[test]
fn all() {
    let m = ModuleMatcher::all();
    check(&m, "org.scala-lang", "scala-library");
    check(&m, "io.get-coursier", "versions_2.13");
}

#[test]
fn exact() {
    let matcher = ModuleMatcher::new("io.get-coursier", "versions_2.13");
    check(&matcher, "io.get-coursier", "versions_2.13");
    check_not(&matcher, "io.get-coursier", "versions_2.12");
    check_not(&matcher, "io.get-coursier.thing", "versions_2.13");
}

#[test]
fn special_chars() {
    let matcher = ModuleMatcher::new("io.get-coursier", "versions_2.13");
    check_not(&matcher, "ioaget-coursier", "versions_2.13");
    check_not(&matcher, "io.get-coursier", "versions_2a13");
}

#[test]
fn blob() {
    let matcher = ModuleMatcher::new("io.get-coursier*", "versions_*");
    check(&matcher, "io.get-coursier", "versions_2.13");
    check(
        &matcher,
        "io.get-coursier.scala-cli",
        "versions_native0.5_2.13",
    );
    check_not(&matcher, "org.get-coursier", "versions_2.13");
    check_not(&matcher, "io.get-coursier", "coursier_2.13");
}

#[test]
fn leading_blob() {
    let matcher = ModuleMatcher::new("*", "*_2.13");
    check(&matcher, "io.get-coursier", "versions_2.13");
    check_not(&matcher, "io.get-coursier", "versions_2.12");
}

#[test]
fn attributes() {
    let mut attrs_pat = BTreeMap::new();
    attrs_pat.insert("scope".to_owned(), "*".to_owned());
    let matcher = ModuleMatcher::with_attributes("io.get-coursier", "versions_2.13", attrs_pat);

    let mut scope_test = BTreeMap::new();
    scope_test.insert("scope".to_owned(), "test".to_owned());
    assert!(matcher.matches_with_attributes("io.get-coursier", "versions_2.13", &scope_test));

    assert!(!matcher.matches_with_attributes("io.get-coursier", "versions_2.13", &BTreeMap::new()));

    let mut other_test = BTreeMap::new();
    other_test.insert("other".to_owned(), "test".to_owned());
    assert!(!matcher.matches_with_attributes("io.get-coursier", "versions_2.13", &other_test));
}

#[test]
fn module_matchers() {
    let all = ModuleMatchers::all();
    assert!(all.matches("org.example", "lib"));

    let only = ModuleMatchers::only("org.example", "lib");
    assert!(only.matches("org.example", "lib"));
    assert!(!only.matches("org.example", "other"));

    let mut exclude = BTreeSet::new();
    exclude.insert(ModuleMatcher::new("org.example", "*"));
    let mut include = BTreeSet::new();
    include.insert(ModuleMatcher::new("org.example", "keep"));
    let matchers = ModuleMatchers::with_include_and_default(exclude, include, true);
    assert!(!matchers.matches("org.example", "drop"));
    assert!(matchers.matches("org.example", "keep"));
    assert!(matchers.matches("org.other", "anything"));
}
