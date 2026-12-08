use std::collections::BTreeSet;

use rustier_core::{ExclusionData, MinimizedExclusions, ModuleName, Organization};

#[test]
fn manual_checks() {
    let a = ExclusionData::ExcludeAll;
    let mut orgs = BTreeSet::new();
    orgs.insert(Organization::new("foo"));
    orgs.insert(Organization::new("thing"));
    let b = ExclusionData::ExcludeSpecific {
        by_org: orgs,
        by_module: BTreeSet::new(),
        specific: BTreeSet::new(),
    };
    assert!(b.subset_of(&a));
    assert!(b.size() <= a.size());

    let mut org_foo = BTreeSet::new();
    org_foo.insert(Organization::new("foo"));
    let a2 = ExclusionData::ExcludeSpecific {
        by_org: org_foo,
        by_module: BTreeSet::new(),
        specific: BTreeSet::new(),
    };
    let mut specs = BTreeSet::new();
    specs.insert((Organization::new("foo"), ModuleName::new("a")));
    specs.insert((Organization::new("foo"), ModuleName::new("b")));
    let b2 = ExclusionData::ExcludeSpecific {
        by_org: BTreeSet::new(),
        by_module: BTreeSet::new(),
        specific: specs,
    };
    assert!(b2.subset_of(&a2));
    assert!(b2.size() <= a2.size());
}

#[test]
fn lattice_and_minimization_laws() {
    let none = MinimizedExclusions::zero();
    let all = MinimizedExclusions::one();
    let by_org =
        MinimizedExclusions::from_exclusions([(Organization::new("org.a"), ModuleName::new("*"))]);
    let specific_in_org = MinimizedExclusions::from_exclusions([
        (Organization::new("org.a"), ModuleName::new("*")),
        (Organization::new("org.a"), ModuleName::new("lib")),
    ]);
    assert_eq!(by_org, specific_in_org);
    assert!(!by_org.allows(&Organization::new("org.a"), &ModuleName::new("anything")));
    assert!(by_org.allows(&Organization::new("org.b"), &ModuleName::new("anything")));

    // Meet identity & absorbing elements
    assert_eq!(by_org.meet(&none), none);
    assert_eq!(none.meet(&by_org), none);
    assert_eq!(by_org.meet(&all), by_org);
    assert_eq!(all.meet(&by_org), by_org);

    // Join identity & absorbing elements
    assert_eq!(by_org.join(&none), by_org);
    assert_eq!(none.join(&by_org), by_org);
    assert_eq!(by_org.join(&all), all);
    assert_eq!(all.join(&by_org), all);

    // Meet between org:* and specific (org:lib) yields org:lib
    let spec_lib = MinimizedExclusions::from_exclusions([(
        Organization::new("org.a"),
        ModuleName::new("lib"),
    )]);
    assert_eq!(by_org.meet(&spec_lib), spec_lib);
    assert_eq!(spec_lib.meet(&by_org), spec_lib);
}
