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

#[test]
fn module_from_str_pure_java_and_scala_rejection() {
    use rustier_core::{Module, ParseError};

    let m: Module = "org.slf4j:slf4j-api".parse().unwrap();
    assert_eq!(m.organization.as_str(), "org.slf4j");
    assert_eq!(m.name.as_str(), "slf4j-api");
    assert!(m.attributes.is_empty());

    let with_attrs: Module = "com.example:artifact;scalaVersion=2.13;platform=jvm"
        .parse()
        .unwrap();
    assert_eq!(
        with_attrs
            .attributes
            .get("scalaVersion")
            .map(String::as_str),
        Some("2.13")
    );
    assert_eq!(
        with_attrs.attributes.get("platform").map(String::as_str),
        Some("jvm")
    );

    let scala_bin_err: ParseError = "org.typelevel::cats-core".parse::<Module>().unwrap_err();
    assert!(scala_bin_err.to_string().contains("parse_module"));
    assert!(
        scala_bin_err
            .to_string()
            .contains("parse_java_or_scala_module")
    );

    let scala_full_err = "org.scalameta:::semanticdb-scalac"
        .parse::<Module>()
        .unwrap_err();
    assert!(scala_full_err.to_string().contains("parse_module"));

    assert!("missing-colon".parse::<Module>().is_err());
}
