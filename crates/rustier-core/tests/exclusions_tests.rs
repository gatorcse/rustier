use std::collections::BTreeSet;

use rustier_core::versions_lib::VersionConstraint;
use rustier_core::{
    Dependency, DependencySet, MinimizedExclusions, Module, ModuleName, Organization,
};

fn exclusions_add(
    e1: &BTreeSet<(Organization, ModuleName)>,
    e2: &BTreeSet<(Organization, ModuleName)>,
) -> BTreeSet<(Organization, ModuleName)> {
    MinimizedExclusions::from_exclusions(e1.iter().cloned())
        .join(&MinimizedExclusions::from_exclusions(e2.iter().cloned()))
        .to_set()
}

fn pair(org: &str, name: &str) -> (Organization, ModuleName) {
    (Organization::new(org), ModuleName::new(name))
}

#[test]
fn add_basic_zero() {
    let e1: BTreeSet<_> = [pair("org1", "name1")].into_iter().collect();
    let e2: BTreeSet<_> = [pair("org2", "name2")].into_iter().collect();
    let empty = BTreeSet::new();

    assert_eq!(exclusions_add(&e1, &empty), e1);
    assert_eq!(exclusions_add(&empty, &e1), e1);
    assert_eq!(exclusions_add(&e2, &empty), e2);
    assert_eq!(exclusions_add(&empty, &e2), e2);
}

#[test]
fn add_basic() {
    let e1: BTreeSet<_> = [pair("org1", "name1")].into_iter().collect();
    let e2: BTreeSet<_> = [pair("org2", "name2")].into_iter().collect();
    let expected: BTreeSet<_> = e1.union(&e2).cloned().collect();

    assert_eq!(exclusions_add(&e1, &e2), expected);
    assert_eq!(exclusions_add(&e2, &e1), expected);
}

#[test]
fn add_name_glob() {
    let e1: BTreeSet<_> = [pair("org1", "name1")].into_iter().collect();
    let e2: BTreeSet<_> = [pair("org2", "name2")].into_iter().collect();
    let enb: BTreeSet<_> = [pair("org1", "*")].into_iter().collect();

    assert_eq!(exclusions_add(&e1, &enb), enb);
    assert_eq!(exclusions_add(&enb, &e1), enb);

    let e2_enb: BTreeSet<_> = e2.union(&enb).cloned().collect();
    assert_eq!(exclusions_add(&e2, &enb), e2_enb);
    assert_eq!(exclusions_add(&enb, &e2), e2_enb);
}

#[test]
fn add_org_glob() {
    let e1: BTreeSet<_> = [pair("org1", "name1")].into_iter().collect();
    let e2: BTreeSet<_> = [pair("org2", "name2")].into_iter().collect();
    let eob: BTreeSet<_> = [pair("*", "name1")].into_iter().collect();

    assert_eq!(exclusions_add(&e1, &eob), eob);
    assert_eq!(exclusions_add(&eob, &e1), eob);

    let e2_eob: BTreeSet<_> = e2.union(&eob).cloned().collect();
    assert_eq!(exclusions_add(&e2, &eob), e2_eob);
    assert_eq!(exclusions_add(&eob, &e2), e2_eob);
}

#[test]
fn add_glob() {
    let e1: BTreeSet<_> = [pair("org1", "name1")].into_iter().collect();
    let e2: BTreeSet<_> = [pair("org2", "name2")].into_iter().collect();
    let eb: BTreeSet<_> = [pair("*", "*")].into_iter().collect();

    assert_eq!(exclusions_add(&e1, &eb), eb);
    assert_eq!(exclusions_add(&eb, &e1), eb);
    assert_eq!(exclusions_add(&e2, &eb), eb);
    assert_eq!(exclusions_add(&eb, &e2), eb);
}

#[test]
fn dependency_set_minimized_set_is_insertion_order_independent() {
    let mod_a = Module::new(Organization::new("org"), ModuleName::new("lib"));
    let base = Dependency::new(mod_a, VersionConstraint::new("1.0"));
    let with_excl = base
        .clone()
        .add_exclusion(Organization::new("x"), ModuleName::new("y"));
    let with_wildcard_excl = base
        .clone()
        .add_exclusion(Organization::new("x"), ModuleName::new("*"));

    let s1 = DependencySet::empty()
        .add(with_excl.clone())
        .add(with_wildcard_excl.clone())
        .add(base.clone());
    let s2 = DependencySet::empty()
        .add(base.clone())
        .add(with_wildcard_excl)
        .add(with_excl);

    assert_eq!(s1.minimized_set(), [base.clone()].into_iter().collect());
    assert_eq!(s2.minimized_set(), [base].into_iter().collect());
}
