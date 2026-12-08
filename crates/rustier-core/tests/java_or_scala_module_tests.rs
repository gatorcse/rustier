use rustier_core::parse::{parse_java_or_scala_module, scala_binary_version};

#[test]
fn scala_binary_version_cases() {
    assert_eq!(scala_binary_version("2.10.0-M1"), "2.10.0-M1");
    assert_eq!(scala_binary_version("2.10.0-RC1"), "2.10.0-RC1");
    assert_eq!(scala_binary_version("2.10.0"), "2.10");
    assert_eq!(scala_binary_version("2.10.1-M1"), "2.10");
    assert_eq!(scala_binary_version("2.10.1-RC1"), "2.10");
    assert_eq!(scala_binary_version("2.10.1"), "2.10");
    assert_eq!(scala_binary_version("3.0.0-M2"), "3.0.0-M2");
    assert_eq!(scala_binary_version("3.0.0-M3-bin-SNAPSHOT"), "3.0.0-M3");
    assert_eq!(
        scala_binary_version("3.0.0-M3-bin-20201215-cbe50b3-NIGHTLY"),
        "3.0.0-M3"
    );
    assert_eq!(
        scala_binary_version("3.0.0-M3.5-bin-20201215-cbe50b3-NIGHTLY"),
        "3.0.0-M3.5"
    );
    assert_eq!(scala_binary_version("3.0.0-RC1"), "3.0.0-RC1");
    assert_eq!(scala_binary_version("3.0.0"), "3");
    assert_eq!(scala_binary_version("3.1.0-M1"), "3");
    assert_eq!(scala_binary_version("3.1.0-RC1-bin-SNAPSHOT"), "3");
    assert_eq!(scala_binary_version("3.1.0-RC1"), "3");
    assert_eq!(scala_binary_version("3.1.0"), "3");
    assert_eq!(scala_binary_version("3.0.1-RC1"), "3");
    assert_eq!(scala_binary_version("3.0.1-M1"), "3");
    assert_eq!(scala_binary_version("3.0.1-RC1-bin-SNAPSHOT"), "3");
    assert_eq!(scala_binary_version("3.0.1-bin-SNAPSHOT"), "3");
    assert_eq!(scala_binary_version("3.0.1-SNAPSHOT"), "3");
}

#[test]
fn java_or_scala_module_rejects_misplaced_colons() {
    assert!(parse_java_or_scala_module("org:name::1.0").is_err());
    assert!(parse_java_or_scala_module("org::::name").is_err());
    assert!(parse_java_or_scala_module("org:name:ver").is_err());
    assert!(parse_java_or_scala_module("org::name").is_ok());
    assert!(parse_java_or_scala_module("org:::name").is_ok());
}
