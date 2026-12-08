use std::collections::{BTreeMap, BTreeSet};

use rustier_core::{Activation, ActivationOs, JdkActivation};
use rustier_versions::{Version, VersionInterval, VersionParse};

fn parse_version(s: &str) -> Version {
    VersionParse::version(s).unwrap()
}

fn parse_interval(s: &str) -> VersionInterval {
    VersionParse::version_interval(s).unwrap()
}

fn mac_os() -> ActivationOs {
    let mut families = BTreeSet::new();
    families.insert("mac".to_owned());
    families.insert("unix".to_owned());
    ActivationOs {
        arch: Some("x86_64".to_owned()),
        families,
        name: Some("mac os x".to_owned()),
        version: Some("10.12".to_owned()),
    }
}

#[test]
fn os_from_properties() {
    let mut props = BTreeMap::new();
    props.insert("os.arch".to_owned(), "x86_64".to_owned());
    props.insert("os.name".to_owned(), "Mac OS X".to_owned());
    props.insert("os.version".to_owned(), "10.12".to_owned());
    props.insert("path.separator".to_owned(), ":".to_owned());
    assert_eq!(ActivationOs::from_properties(&props), mac_os());

    let mut linux_props = BTreeMap::new();
    linux_props.insert("os.arch".to_owned(), "arm".to_owned());
    linux_props.insert("os.name".to_owned(), "Linux".to_owned());
    linux_props.insert("os.version".to_owned(), "4.1.13-v7+".to_owned());
    linux_props.insert("path.separator".to_owned(), ":".to_owned());
    let mut unix = BTreeSet::new();
    unix.insert("unix".to_owned());
    assert_eq!(
        ActivationOs::from_properties(&linux_props),
        ActivationOs {
            arch: Some("arm".to_owned()),
            families: unix,
            name: Some("linux".to_owned()),
            version: Some("4.1.13-v7+".to_owned()),
        }
    );
}

#[test]
fn os_active() {
    let mac = mac_os();

    assert!(
        ActivationOs {
            arch: Some("x86_64".to_owned()),
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );
    assert!(
        !ActivationOs {
            arch: Some("arm".to_owned()),
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );

    let mut fam_mac = BTreeSet::new();
    fam_mac.insert("mac".to_owned());
    assert!(
        ActivationOs {
            families: fam_mac,
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );

    let mut fam_win = BTreeSet::new();
    fam_win.insert("windows".to_owned());
    assert!(
        !ActivationOs {
            families: fam_win,
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );

    assert!(
        ActivationOs {
            name: Some("mac os x".to_owned()),
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );
    assert!(
        !ActivationOs {
            name: Some("linux".to_owned()),
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );

    assert!(
        ActivationOs {
            version: Some("10.12".to_owned()),
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );
    assert!(
        !ActivationOs {
            version: Some("10.11".to_owned()),
            ..ActivationOs::empty()
        }
        .is_active(&mac)
    );
}

#[test]
fn properties_activation() {
    let activation = Activation {
        properties: vec![
            ("required".to_owned(), None),
            ("requiredWithValue".to_owned(), Some("foo".to_owned())),
            ("requiredWithNegValue".to_owned(), Some("!bar".to_owned())),
        ],
        os: ActivationOs::empty(),
        jdk: None,
    };

    let mut match_props = BTreeMap::new();
    match_props.insert("required".to_owned(), "a".to_owned());
    match_props.insert("requiredWithValue".to_owned(), "foo".to_owned());
    match_props.insert("requiredWithNegValue".to_owned(), "baz".to_owned());
    assert!(activation.is_active(&match_props, &ActivationOs::empty(), None));

    let mut missing_neg = BTreeMap::new();
    missing_neg.insert("required".to_owned(), "a".to_owned());
    missing_neg.insert("requiredWithValue".to_owned(), "foo".to_owned());
    assert!(activation.is_active(&missing_neg, &ActivationOs::empty(), None));

    let mut no_req = BTreeMap::new();
    no_req.insert("requiredWithValue".to_owned(), "foo".to_owned());
    no_req.insert("requiredWithNegValue".to_owned(), "baz".to_owned());
    assert!(!activation.is_active(&no_req, &ActivationOs::empty(), None));

    let mut wrong_val = BTreeMap::new();
    wrong_val.insert("required".to_owned(), "a".to_owned());
    wrong_val.insert("requiredWithValue".to_owned(), "fooz".to_owned());
    wrong_val.insert("requiredWithNegValue".to_owned(), "baz".to_owned());
    assert!(!activation.is_active(&wrong_val, &ActivationOs::empty(), None));

    let mut neg_matched = BTreeMap::new();
    neg_matched.insert("required".to_owned(), "a".to_owned());
    neg_matched.insert("requiredWithValue".to_owned(), "foo".to_owned());
    neg_matched.insert("requiredWithNegValue".to_owned(), "bar".to_owned());
    assert!(!activation.is_active(&neg_matched, &ActivationOs::empty(), None));
}

#[test]
fn jdk_version_activation() {
    let jdk_version = parse_version("1.8.0_112");
    let empty_props = BTreeMap::new();

    assert!(
        Activation {
            properties: Vec::new(),
            os: ActivationOs::empty(),
            jdk: Some(JdkActivation::Versions(vec![parse_version("1.8.0_112")])),
        }
        .is_active(&empty_props, &ActivationOs::empty(), Some(&jdk_version))
    );

    assert!(
        Activation {
            properties: Vec::new(),
            os: ActivationOs::empty(),
            jdk: Some(JdkActivation::Versions(vec![
                parse_version("1.8.0_102"),
                parse_version("1.8.0_112"),
            ])),
        }
        .is_active(&empty_props, &ActivationOs::empty(), Some(&jdk_version))
    );

    assert!(
        !Activation {
            properties: Vec::new(),
            os: ActivationOs::empty(),
            jdk: Some(JdkActivation::Versions(vec![parse_version("1.8.0_102")])),
        }
        .is_active(&empty_props, &ActivationOs::empty(), Some(&jdk_version))
    );

    assert!(
        !Activation {
            properties: Vec::new(),
            os: ActivationOs::empty(),
            jdk: Some(JdkActivation::Versions(vec![
                parse_version("1.8.0_92"),
                parse_version("1.8.0_102"),
            ])),
        }
        .is_active(&empty_props, &ActivationOs::empty(), Some(&jdk_version))
    );

    assert!(
        Activation {
            properties: Vec::new(),
            os: ActivationOs::empty(),
            jdk: Some(JdkActivation::Interval(parse_interval("[1.8,)"))),
        }
        .is_active(&empty_props, &ActivationOs::empty(), Some(&jdk_version))
    );

    assert!(
        !Activation {
            properties: Vec::new(),
            os: ActivationOs::empty(),
            jdk: Some(JdkActivation::Interval(parse_interval("[1.7,1.8)"))),
        }
        .is_active(&empty_props, &ActivationOs::empty(), Some(&jdk_version))
    );
}

#[test]
fn combined_activation() {
    let jdk_version = parse_version("1.8.0_112");
    let mac = mac_os();
    let mut fam_mac = BTreeSet::new();
    fam_mac.insert("mac".to_owned());

    let activation = Activation {
        properties: vec![
            ("required".to_owned(), None),
            ("requiredWithValue".to_owned(), Some("foo".to_owned())),
            ("requiredWithNegValue".to_owned(), Some("!bar".to_owned())),
        ],
        os: ActivationOs {
            families: fam_mac,
            ..ActivationOs::empty()
        },
        jdk: Some(JdkActivation::Interval(parse_interval("[1.8,)"))),
    };

    let mut match_props = BTreeMap::new();
    match_props.insert("required".to_owned(), "a".to_owned());
    match_props.insert("requiredWithValue".to_owned(), "foo".to_owned());
    match_props.insert("requiredWithNegValue".to_owned(), "baz".to_owned());
    assert!(activation.is_active(&match_props, &mac, Some(&jdk_version)));

    let mut no_req = BTreeMap::new();
    no_req.insert("requiredWithValue".to_owned(), "foo".to_owned());
    no_req.insert("requiredWithNegValue".to_owned(), "baz".to_owned());
    assert!(!activation.is_active(&no_req, &mac, Some(&jdk_version)));
}
