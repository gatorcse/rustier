use rustier_versions::{AmbiguousSemVerError, ParseCompatibilityError, VersionCompatibility};

fn assert_copy_and_hash<T: Copy + std::hash::Hash>(_: T) {}

#[test]
fn compatibility_traits() {
    assert_eq!(
        VersionCompatibility::default(),
        VersionCompatibility::Default
    );
    assert_eq!(
        "early-semver".parse::<VersionCompatibility>(),
        Ok(VersionCompatibility::EarlySemVer)
    );
    assert_eq!(
        VersionCompatibility::EarlySemVer.to_string(),
        "early-semver"
    );
    assert_eq!(
        "semver".parse::<VersionCompatibility>(),
        Err(ParseCompatibilityError::AmbiguousSemVer)
    );
    assert_eq!(
        "unknown".parse::<VersionCompatibility>(),
        Err(ParseCompatibilityError::Unknown("unknown".to_owned()))
    );
    assert_copy_and_hash(AmbiguousSemVerError);
}

fn compatible(compat: VersionCompatibility, wanted: &str, selected: &str) {
    assert!(
        compat.is_compatible(wanted, selected),
        "Expected {selected:?} to be compatible with {wanted:?} per {compat:?}"
    );
}

fn incompatible(compat: VersionCompatibility, wanted: &str, selected: &str) {
    assert!(
        !compat.is_compatible(wanted, selected),
        "Expected {selected:?} not to be compatible with {wanted:?} per {compat:?}"
    );
}

fn minimum_compatible(compat: VersionCompatibility, version: &str, expected_minimum: &str) {
    assert_eq!(
        compat.minimum_compatible_version(version),
        expected_minimum,
        "minimum_compatible_version({version:?}) under {compat:?}"
    );
}

#[test]
fn early_semver() {
    let c = VersionCompatibility::EarlySemVer;
    compatible(c, "1.1.0", "1.2.3");
    compatible(c, "1.0.0", "1.2.3");
    compatible(c, "1.1.0", "1.2.3-RC1");
    incompatible(c, "1.2.3-RC1", "1.2.3-RC2");

    compatible(c, "0.1.1", "0.1.2");
    incompatible(c, "0.1.1", "0.2.2");

    minimum_compatible(c, "1.0.1", "1");
    minimum_compatible(c, "1.1.2", "1");
    minimum_compatible(c, "0.0.1", "0.0");
    minimum_compatible(c, "0.1.2", "0.1");
    minimum_compatible(c, "1.0.0", "1");
    minimum_compatible(c, "0.0.0", "0.0");
    minimum_compatible(c, "0.1.0", "0.1");
}

#[test]
fn semver_spec() {
    let c = VersionCompatibility::SemVerSpec;
    compatible(c, "1.1.0", "1.2.3");
    compatible(c, "1.0.0", "1.2.3");
    compatible(c, "1.1.0", "1.2.3-RC1");
    incompatible(c, "1.2.3-RC1", "1.2.3-RC2");

    incompatible(c, "0.1.1", "0.1.2");
    incompatible(c, "0.1.1", "0.2.2");

    minimum_compatible(c, "1.0.1", "1");
    minimum_compatible(c, "1.1.2", "1");
    minimum_compatible(c, "0.0.1", "0.0.1");
    minimum_compatible(c, "0.1.2", "0.1.2");
    minimum_compatible(c, "1.0.0", "1");
    minimum_compatible(c, "0.0.0", "0.0.0");
    minimum_compatible(c, "0.1.0", "0.1.0");
}

#[test]
fn maven_style_qualifiers() {
    let early = VersionCompatibility::EarlySemVer;
    compatible(early, "3.7.0.Final", "3.10.1.Final");
    compatible(early, "4.1.100.Final", "4.1.104.Final");
    incompatible(early, "3.10.1.Final", "3.7.0.Final");
    incompatible(early, "3.7.0.Final", "4.0.0.Final");

    compatible(early, "9.2.14.v20151106", "9.4.25.v20191220");
    incompatible(early, "9.4.25.v20191220", "9.2.14.v20151106");
    incompatible(early, "9.2.14.v20151106", "10.0.0.v20200101");

    compatible(early, "4.1.100", "4.1.104.Final");
    compatible(early, "4.1.100.Final", "4.1.104");

    compatible(early, "1.2.3.RELEASE", "1.5.0.RELEASE");
    compatible(early, "1.2.3.GA", "1.5.0.GA");
    compatible(early, "8.0.1.jre8", "8.4.1.jre8");

    compatible(early, "0.1.1.Final", "0.1.2.Final");
    incompatible(early, "0.1.1.Final", "0.2.0.Final");

    let spec = VersionCompatibility::SemVerSpec;
    compatible(spec, "3.7.0.Final", "3.10.1.Final");
    compatible(spec, "9.2.14.v20151106", "9.4.25.v20191220");
    incompatible(spec, "3.10.1.Final", "3.7.0.Final");

    let pre_releases = [
        "1.2.3-RC1",
        "1.2.3-M3",
        "1.2.3-alpha1",
        "1.2.3-beta2",
        "1.2.3-SNAPSHOT",
        "1.2.3-milestone2",
        "1.2.3-pre2",
        "1.2.3.RC1",
        "1.2.3.SNAPSHOT",
        "1.2.3.pre2",
    ];
    for compat in [early, spec] {
        for wanted in pre_releases {
            incompatible(compat, wanted, "1.9.9");
        }
    }
}

#[test]
fn package_versioning() {
    let c = VersionCompatibility::PackVer;
    incompatible(c, "1.1.0", "1.2.3");
    incompatible(c, "1.0.0", "1.2.3");
    incompatible(c, "1.1.0", "1.2.3-RC1");
    compatible(c, "1.0.0", "1.0.1");
    compatible(c, "0.1.0", "0.1.0+foo");

    minimum_compatible(c, "1.0.1", "1.0");
    minimum_compatible(c, "1.1.2", "1.1");
    minimum_compatible(c, "0.0.1", "0.0");
    minimum_compatible(c, "0.1.2", "0.1");
    minimum_compatible(c, "1.0.0", "1.0");
}

#[test]
fn semantically_equal_versions_early_semver() {
    let c = VersionCompatibility::EarlySemVer;

    // padding
    compatible(c, "1.2.0", "1.2");
    compatible(c, "1.2", "1.2.0");
    compatible(c, "1.0", "1");
    compatible(c, "1", "1.0.0");
    compatible(c, "1.2", "1.3");
    compatible(c, "1.2.0", "1.3");
    incompatible(c, "1.3", "1.2.0");
    incompatible(c, "1.2.1", "1.2");

    // release qualifiers
    compatible(c, "1.2.Final", "1.2");
    compatible(c, "1.2", "1.2.Final");
    compatible(c, "1.2.GA", "1.2.0.Final");
    compatible(c, "1.2.0.Final", "1.2.1");
    compatible(c, "1.Final", "1.0");
    incompatible(c, "1.2.1.Final", "1.2.0");
    incompatible(c, "1.2.SP1", "1.2");

    // build metadata
    compatible(c, "1.2.0+b", "1.2.0");
    compatible(c, "1.2.0", "1.2.0+b");
    compatible(c, "1.2.0+a", "1.2.0+b");
    compatible(c, "1.2+a", "1.2.0");
    incompatible(c, "1.2.1+a", "1.2.0+b");

    // number representations
    compatible(c, "0000000001.2.3", "1.2.3");
    compatible(c, "1.2.0000000003", "1.2.3");
    incompatible(c, "10000000000.2.3", "10000000001.2.3");

    // short 0.x versions
    compatible(c, "0", "0.0");
    compatible(c, "0.0", "0");
    compatible(c, "0", "0.0.1");
    compatible(c, "0.0.0", "0");
    compatible(c, "0.Final", "0.0");
    compatible(c, "0+a", "0.0");
    compatible(c, "0.0", "0+a");
    compatible(c, "0.1.0", "0.1");
    compatible(c, "0.1.Final", "0.1.1");
    compatible(c, "0.1.0+a", "0.1");
    compatible(c, "0000000000.1", "0.1.2");
    incompatible(c, "0", "0.1");
    incompatible(c, "0.1", "0");
    incompatible(c, "0.0.1", "0");
    incompatible(c, "0.Final", "0.1");
    incompatible(c, "0", "1");
    incompatible(c, "1", "0");
    incompatible(c, "0.1", "0.2");

    // non numeric significant parts
    incompatible(c, "foo", "0");
    incompatible(c, "Final", "0");
    incompatible(c, "0", "Final");
    incompatible(c, "0.foo", "0.0.1");
    incompatible(c, "0.x", "0.0.1");
}

#[test]
fn semantically_equal_versions_semver_spec() {
    let c = VersionCompatibility::SemVerSpec;
    compatible(c, "1.2.0", "1.2");
    compatible(c, "1.2", "1.2.0");
    compatible(c, "1.0", "1");
    compatible(c, "1.Final", "1.0");
    compatible(c, "1.2.Final", "1.2");
    compatible(c, "1.2.0+a", "1.2.0+b");
    compatible(c, "0000000001.2.3", "1.2.3");
    incompatible(c, "1.2.1", "1.2");
    incompatible(c, "1", "2");

    incompatible(c, "0.1.0", "0.1");
    incompatible(c, "0.1", "0.1.0");
    incompatible(c, "0.1.Final", "0.1");
    incompatible(c, "0.1+a", "0.1");
    incompatible(c, "0", "0.0");
    incompatible(c, "0.0", "0");
    incompatible(c, "0", "Final");
}

#[test]
fn semantically_equal_versions_packver_and_default() {
    let c = VersionCompatibility::PackVer;
    compatible(c, "1", "1.0");
    compatible(c, "1.0", "1");
    compatible(c, "1", "1.0.3");
    compatible(c, "0", "0.0.1");
    incompatible(c, "1", "1.1");
    incompatible(c, "1.1", "1");

    compatible(c, "1.Final", "1.0");
    compatible(c, "1.0", "1.GA");
    compatible(c, "1.Final", "1.GA");
    compatible(c, "1.Final", "1.0.3");
    incompatible(c, "1.Final", "1.1");

    compatible(c, "1+a", "1.0");
    compatible(c, "1.0", "1+a");
    compatible(c, "1+a", "1+b");
    incompatible(c, "1+a", "1.1");

    compatible(c, "0000000001.2.3", "1.2.4");
    compatible(c, "1.0000000002", "1.2.4");

    compatible(c, "1.0.5", "1.0.1");
    compatible(c, "1.2-RC1", "1.2");
    compatible(c, "1.2", "1.2-RC1");

    compatible(c, "1-RC1", "1-RC2");
    compatible(c, "1.foo.1", "1.foo.2");
    compatible(c, "foo.bar.1", "foo.bar.2");
    incompatible(c, "1-RC1", "1.0");
    incompatible(c, "1", "1-RC1");
    incompatible(c, "1.foo", "1.0");
    incompatible(c, "Final", "GA");
    incompatible(c, "Final", "0");

    let d = VersionCompatibility::Default;
    compatible(d, "1", "1.0");
    compatible(d, "1.Final", "1.0");
}

#[test]
fn pre_releases() {
    for c in [
        VersionCompatibility::EarlySemVer,
        VersionCompatibility::SemVerSpec,
    ] {
        // constraints only accept themselves
        compatible(c, "1.2.3-RC1", "1.2.3-RC1");
        incompatible(c, "1.2.3-RC1", "1.2.3");
        incompatible(c, "1.2-RC1", "1.2");
        incompatible(c, "1-RC1", "1");
        incompatible(c, "1-RC1", "1.0");
        incompatible(c, "1.2.3-RC1", "1.2.3-RC1+b");
        incompatible(c, "1.2-RC1", "1.2.0-RC1");

        // come before their release
        compatible(c, "1.2.3", "1.2.4-RC1");
        compatible(c, "1.2", "1.2.1-RC1");
        incompatible(c, "1.2.3", "1.2.3-RC1");
        incompatible(c, "1.2", "1.2-RC1");
        incompatible(c, "1.2", "1.2.0-RC1");
        incompatible(c, "1.2.3", "1.2.3-SNAPSHOT");
        incompatible(c, "1", "1-RC1");
    }
}

#[test]
fn minimum_compatible_version_laws() {
    let versions = [
        "0",
        "0.0",
        "0.0.0",
        "0.0.1",
        "0.1",
        "0.1.0",
        "0.1.2",
        "0.Final",
        "0.0.Final",
        "0+a",
        "0.1.0+a",
        "0.1.0-RC1",
        "0-RC1",
        "1",
        "1.0",
        "1.0.0",
        "1.2",
        "1.2.0",
        "1.2.3",
        "1.Final",
        "1.GA",
        "1.2.Final",
        "1.2.GA",
        "1+a",
        "1.2+a",
        "1.2.0+b",
        "1.2.3-RC1",
        "1.2-RC1",
        "1-RC1",
        "0000000001.2.3",
        "foo",
        "1.foo",
    ];
    let compatibilities = [
        VersionCompatibility::EarlySemVer,
        VersionCompatibility::SemVerSpec,
        VersionCompatibility::PackVer,
    ];

    // minimums
    minimum_compatible(VersionCompatibility::EarlySemVer, "0", "0");
    minimum_compatible(VersionCompatibility::EarlySemVer, "1", "1");
    minimum_compatible(VersionCompatibility::EarlySemVer, "1.2.0", "1");
    minimum_compatible(VersionCompatibility::EarlySemVer, "1.2.Final", "1");
    minimum_compatible(VersionCompatibility::EarlySemVer, "1.2.0+b", "1");
    minimum_compatible(VersionCompatibility::EarlySemVer, "1.2.0-RC1", "1");
    minimum_compatible(VersionCompatibility::EarlySemVer, "1-RC1", "1-RC1");

    minimum_compatible(VersionCompatibility::SemVerSpec, "1.2.0", "1");
    minimum_compatible(VersionCompatibility::SemVerSpec, "1.2", "1");
    minimum_compatible(VersionCompatibility::SemVerSpec, "0", "0");

    minimum_compatible(VersionCompatibility::PackVer, "1", "1");
    minimum_compatible(VersionCompatibility::PackVer, "1.0", "1.0");
    minimum_compatible(VersionCompatibility::PackVer, "1.0-RC1", "1.0-RC1");

    // accepts the version
    for compat in compatibilities {
        for version in versions {
            let minimum = compat.minimum_compatible_version(version);
            assert!(
                compat.is_compatible(&minimum, version),
                "Expected {version:?} to be compatible with its minimum {minimum:?} per {compat:?}"
            );
        }
    }

    // accepts what the version accepts
    for compat in compatibilities {
        for wanted in versions {
            for selected in versions {
                if compat.is_compatible(wanted, selected) {
                    let minimum = compat.minimum_compatible_version(wanted);
                    assert!(
                        compat.is_compatible(&minimum, selected),
                        "Expected {selected:?} to be compatible with {minimum:?} (minimum of {wanted:?}) per {compat:?}"
                    );
                }
            }
        }
    }

    // agree on versions compatible both ways
    for compat in compatibilities {
        for first in versions {
            for second in versions {
                if compat.is_compatible(first, second) && compat.is_compatible(second, first) {
                    let m1 = compat.minimum_compatible_version(first);
                    let m2 = compat.minimum_compatible_version(second);
                    assert!(
                        compat.is_compatible(&m1, &m2),
                        "Expected minimums {m1:?} and {m2:?} of {first:?} and {second:?} to be compatible per {compat:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn interval_constraints_and_all() {
    for compat in [
        VersionCompatibility::EarlySemVer,
        VersionCompatibility::SemVerSpec,
        VersionCompatibility::PackVer,
    ] {
        compatible(compat, "[1.0,2.0)", "1.5");
        compatible(compat, "[1.0,2.0)", "1");
        incompatible(compat, "[1.0,2.0)", "2.0");
        compatible(compat, "[0.1,0.3)", "0.2");
    }

    for compat in [
        VersionCompatibility::EarlySemVer,
        VersionCompatibility::SemVerSpec,
        VersionCompatibility::PackVer,
        VersionCompatibility::Strict,
    ] {
        incompatible(compat, "1.1+", "1.2.3");
        compatible(compat, "[1.1,1.3)", "1.2.3");
        incompatible(compat, "[1.1,1.2)", "1.2.3");
    }
}

#[test]
fn parse_and_names() {
    assert_eq!(
        VersionCompatibility::parse("default"),
        Ok(Some(VersionCompatibility::Default))
    );
    assert_eq!(
        VersionCompatibility::parse("always"),
        Ok(Some(VersionCompatibility::Always))
    );
    assert_eq!(
        VersionCompatibility::parse("strict"),
        Ok(Some(VersionCompatibility::Strict))
    );
    assert_eq!(
        VersionCompatibility::parse("early-semver"),
        Ok(Some(VersionCompatibility::EarlySemVer))
    );
    assert_eq!(
        VersionCompatibility::parse("semver-spec"),
        Ok(Some(VersionCompatibility::SemVerSpec))
    );
    assert_eq!(
        VersionCompatibility::parse("pvp"),
        Ok(Some(VersionCompatibility::PackVer))
    );
    assert_eq!(
        VersionCompatibility::parse("semver"),
        Err(AmbiguousSemVerError)
    );
    assert_eq!(VersionCompatibility::parse("unknown"), Ok(None));

    assert_eq!(VersionCompatibility::Always.name(), "always compatible");
    assert_eq!(VersionCompatibility::Strict.name(), "strict");
    assert_eq!(
        VersionCompatibility::SemVerSpec.name(),
        "strict semantic versioning"
    );
    assert_eq!(
        VersionCompatibility::EarlySemVer.name(),
        "early semantic versioning"
    );
    assert_eq!(
        VersionCompatibility::PackVer.name(),
        "package versioning policy"
    );
}
