use rustier_core::parse::{
    JavaOrScalaDependency, parse_dependency_params, parse_java_or_scala_dependency_params,
    parse_module_version,
};
use rustier_core::{
    Attributes, BomDependency, Classifier, Configuration, Dependency, DependencyManagementKey,
    DependencyManagementValues, Extension, MinimizedExclusions, Module, ModuleName, Organization,
    Publication, Type,
};
use rustier_versions::{Latest, VersionConstraint};

const URL_ENCODED: &str = "file%3A%2F%2Fsome%2Fencoded%2Furl";

fn mod_(org: &str, name: &str) -> Module {
    Module::new(Organization::new(org), ModuleName::new(name))
}

#[test]
fn basic_coordinates_and_configs() {
    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep.module.organization.as_str(), "org.apache.avro");
    assert_eq!(dep.module.name.as_str(), "avro");
    assert_eq!(dep.version_constraint.as_str(), "1.7.4");
    assert_eq!(dep.configuration, Configuration::empty());
    assert_eq!(dep.publication.attributes(), Attributes::empty());

    let (dep, _) =
        parse_dependency_params("org.apache.avro:avro", "2.11.11", Configuration::empty()).unwrap();
    assert!(dep.version_constraint.as_str().is_empty());

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4:runtime",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep.version_constraint.as_str(), "1.7.4");
    assert_eq!(dep.configuration, Configuration::runtime());

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro: :runtime",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert!(dep.version_constraint.as_str().is_empty());
    assert_eq!(dep.configuration, Configuration::runtime());

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:[1.7,1.8):runtime",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep.version_constraint.as_str(), "[1.7,1.8)");
    assert_eq!(dep.configuration, Configuration::runtime());
}

#[test]
fn attrs_extensions_types_urls_exclusions() {
    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4:runtime,classifier=tests",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(
        dep.publication.attributes(),
        Attributes::new(Type::empty(), Classifier::tests())
    );

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro: :runtime,classifier=tests",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert!(dep.version_constraint.as_str().is_empty());
    assert_eq!(
        dep.publication.attributes(),
        Attributes::new(Type::empty(), Classifier::tests())
    );

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4:runtime,ext=exe",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(
        dep.publication,
        Publication::new(
            "",
            Type::empty(),
            Extension::new("exe"),
            Classifier::empty()
        )
    );

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4:runtime,type=typetype",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(
        dep.publication,
        Publication::new(
            "",
            Type::new("typetype"),
            Extension::empty(),
            Classifier::empty()
        )
    );

    let (dep, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4:runtime,ext=exe,type=typetype",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(
        dep.publication,
        Publication::new(
            "",
            Type::new("typetype"),
            Extension::new("exe"),
            Classifier::empty()
        )
    );

    let (dep, params) = parse_dependency_params(
        &format!(
            "org.apache.avro:avro:[1.7,1.8):runtime,classifier=tests,url={URL_ENCODED},exclude=org%nme"
        ),
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep.version_constraint.as_str(), "[1.7,1.8)");
    assert_eq!(dep.configuration, Configuration::runtime());
    assert_eq!(
        dep.publication.attributes(),
        Attributes::new(Type::empty(), Classifier::tests())
    );
    assert_eq!(params.get("url").map(String::as_str), Some(URL_ENCODED));
    let mut expected_excl = std::collections::BTreeSet::new();
    expected_excl.insert((Organization::new("org"), ModuleName::new("nme")));
    assert_eq!(dep.minimized_exclusions.to_set(), expected_excl);
}

#[test]
fn scala_cross_versions_and_exclusions() {
    let (dep, _) = parse_dependency_params(
        "io.get-coursier.scala-native::sandbox_native0.3:0.3.0-coursier-1,classifier=tests",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(
        dep.module.organization.as_str(),
        "io.get-coursier.scala-native"
    );
    assert!(dep.module.name.as_str().contains("sandbox_native0.3_"));
    assert_eq!(dep.version_constraint.as_str(), "0.3.0-coursier-1");

    let (dep, _) = parse_dependency_params(
        "io.get-coursier.scala-native::sandbox_native0.3:[0.3.0,0.4.0),classifier=tests,exclude=foo%bar",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep.version_constraint.as_str(), "[0.3.0,0.4.0)");
    let mut expected_excl = std::collections::BTreeSet::new();
    expected_excl.insert((Organization::new("foo"), ModuleName::new("bar")));
    assert_eq!(dep.minimized_exclusions.to_set(), expected_excl);

    let (dep, _) = parse_dependency_params(
        "com.lihaoyi:::ammonite:1.6.7,exclude=aa%*",
        "2.12.8",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep.module.organization.as_str(), "com.lihaoyi");
    assert_eq!(dep.module.name.as_str(), "ammonite_2.12.8");
    assert_eq!(dep.version_constraint.as_str(), "1.6.7");
    let mut expected_aa = std::collections::BTreeSet::new();
    expected_aa.insert((Organization::new("aa"), ModuleName::new("*")));
    assert_eq!(dep.minimized_exclusions.to_set(), expected_aa);
}

#[test]
fn boms_and_overrides() {
    let expected_bom = Dependency::new(
        mod_("io.get-coursier.scala-native", "sandbox_native0.3_2.13"),
        VersionConstraint::new("0.4.0"),
    )
    .add_bom(BomDependency::new(
        mod_("org.apache.spark", "spark-parent_2.13"),
        VersionConstraint::new("3.5.4"),
    ));

    let (dep, _) = parse_dependency_params(
        "io.get-coursier.scala-native::sandbox_native0.3:0.4.0,bom=org.apache.spark%spark-parent_2.13%3.5.4",
        "2.13.15",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep, expected_bom);

    let expected_multi_bom = expected_bom.add_bom(BomDependency::new(
        mod_("io.quarkus", "quarkus-bom"),
        VersionConstraint::new("3.16.2"),
    ));
    let (dep, _) = parse_dependency_params(
        "io.get-coursier.scala-native::sandbox_native0.3:0.4.0,bom=org.apache.spark%spark-parent_2.13%3.5.4,bom=io.quarkus%quarkus-bom%3.16.2",
        "2.13.15",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep, expected_multi_bom);

    let expected_ovr = Dependency::new(
        mod_("io.get-coursier.scala-native", "sandbox_native0.3_2.13"),
        VersionConstraint::new("0.4.0"),
    )
    .add_override(
        DependencyManagementKey {
            organization: Organization::new("io.get-coursier"),
            name: ModuleName::new("coursier-thing"),
            ty: Type::jar(),
            classifier: Classifier::empty(),
        },
        DependencyManagementValues {
            config: Configuration::empty(),
            version_constraint: VersionConstraint::new("1.2"),
            minimized_exclusions: MinimizedExclusions::zero(),
            optional: None,
            global: false,
        },
    );
    let (dep, _) = parse_dependency_params(
        "io.get-coursier.scala-native::sandbox_native0.3:0.4.0,override=io.get-coursier%coursier-thing%1.2",
        "2.13.15",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep, expected_ovr);

    let expected_multi_ovr = expected_ovr.add_override(
        DependencyManagementKey {
            organization: Organization::new("io.get-coursierz"),
            name: ModuleName::new("coursier-other-thing"),
            ty: Type::jar(),
            classifier: Classifier::empty(),
        },
        DependencyManagementValues {
            config: Configuration::empty(),
            version_constraint: VersionConstraint::new("2.1"),
            minimized_exclusions: MinimizedExclusions::zero(),
            optional: None,
            global: false,
        },
    );
    let (dep, _) = parse_dependency_params(
        "io.get-coursier.scala-native::sandbox_native0.3:0.4.0,override=io.get-coursier%coursier-thing%1.2,override=io.get-coursierz%coursier-other-thing%2.1",
        "2.13.15",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep, expected_multi_ovr);
}

#[test]
fn java_or_scala_dependency_variants() {
    let (dep, params) =
        parse_java_or_scala_dependency_params("org::name:ver", Configuration::empty()).unwrap();
    assert!(params.is_empty());
    assert_eq!(
        dep,
        JavaOrScalaDependency::Scala {
            base_dependency: Dependency::new(mod_("org", "name"), VersionConstraint::new("ver")),
            full_cross_version: false,
            with_platform_suffix: false,
            exclude: Vec::new(),
        }
    );

    let (dep, _) =
        parse_java_or_scala_dependency_params("org::name", Configuration::empty()).unwrap();
    assert_eq!(
        dep,
        JavaOrScalaDependency::Scala {
            base_dependency: Dependency::new(mod_("org", "name"), VersionConstraint::empty()),
            full_cross_version: false,
            with_platform_suffix: false,
            exclude: Vec::new(),
        }
    );

    let (dep, _) =
        parse_java_or_scala_dependency_params("org:::name:ver", Configuration::empty()).unwrap();
    assert_eq!(
        dep,
        JavaOrScalaDependency::Scala {
            base_dependency: Dependency::new(mod_("org", "name"), VersionConstraint::new("ver")),
            full_cross_version: true,
            with_platform_suffix: false,
            exclude: Vec::new(),
        }
    );

    let (dep, _) =
        parse_java_or_scala_dependency_params("org:::name", Configuration::empty()).unwrap();
    assert_eq!(
        dep,
        JavaOrScalaDependency::Scala {
            base_dependency: Dependency::new(mod_("org", "name"), VersionConstraint::empty()),
            full_cross_version: true,
            with_platform_suffix: false,
            exclude: Vec::new(),
        }
    );

    let (dep, _) =
        parse_java_or_scala_dependency_params("org:::name:ver:conf", Configuration::empty())
            .unwrap();
    assert_eq!(
        dep,
        JavaOrScalaDependency::Scala {
            base_dependency: Dependency::new(mod_("org", "name"), VersionConstraint::new("ver"))
                .with_configuration(Configuration::new("conf")),
            full_cross_version: true,
            with_platform_suffix: false,
            exclude: Vec::new(),
        }
    );

    let (dep, _) =
        parse_java_or_scala_dependency_params("org:::name: :conf", Configuration::empty()).unwrap();
    assert_eq!(
        dep,
        JavaOrScalaDependency::Scala {
            base_dependency: Dependency::new(mod_("org", "name"), VersionConstraint::empty())
                .with_configuration(Configuration::new("conf")),
            full_cross_version: true,
            with_platform_suffix: false,
            exclude: Vec::new(),
        }
    );
}

#[test]
fn illegal_inputs_and_slash_validation() {
    let err1 = parse_dependency_params(
        "junit:junit:4.12,classifier",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap_err();
    assert!(
        err1.to_string()
            .contains("Invalid empty classifier attribute")
    );

    let err2 = parse_dependency_params("a:b:c,batman=robin", "2.11.11", Configuration::empty())
        .unwrap_err();
    assert!(
        err2.to_string()
            .contains("The only attributes allowed are:")
    );

    let err3 = parse_dependency_params("a:b:c,exclude=aaa", "2.11.11", Configuration::empty())
        .unwrap_err();
    assert!(err3.to_string().contains("Unrecognized excluded module"));

    let bad_org = parse_dependency_params(
        "org/apache/avro:avro:1.7.4",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap_err();
    assert!(bad_org.to_string().contains("org/apache/avro"));

    let bad_name = parse_dependency_params(
        "org-apache-avro:avro\\avro:1.7.4",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap_err();
    assert!(bad_name.to_string().contains("avro\\avro"));

    let bad_ver = parse_dependency_params(
        "org-apache-avro:avro:1.7.4/SNAPSHOT",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap_err();
    assert!(bad_ver.to_string().contains("1.7.4/SNAPSHOT"));

    assert!(parse_dependency_params("org:name::1.0", "2.13.15", Configuration::empty()).is_err());
    assert!(parse_dependency_params("org::name:::1.0", "2.13.15", Configuration::empty()).is_err());
    assert!(
        parse_dependency_params(
            "a:b:1.0,exclude=org%name%%extra",
            "2.13.15",
            Configuration::empty()
        )
        .is_err()
    );
}

#[test]
fn maven_2_meta_versions_in_dependency_parser() {
    let (dep_rel, _) = parse_dependency_params(
        "org.apache.avro:avro:RELEASE",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(dep_rel.version_constraint.latest(), Some(Latest::Release));
    assert!(dep_rel.version_constraint.preferred().is_none());
    assert_eq!(dep_rel.version_constraint.as_str(), "RELEASE");
    assert_eq!(
        dep_rel.version_constraint.generate_string(),
        "latest.release"
    );

    let (dep_lat, _) = parse_dependency_params(
        "org.apache.avro:avro:LATEST",
        "2.11.11",
        Configuration::empty(),
    )
    .unwrap();
    assert_eq!(
        dep_lat.version_constraint.latest(),
        Some(Latest::Integration)
    );
    assert!(dep_lat.version_constraint.preferred().is_none());
    assert_eq!(dep_lat.version_constraint.as_str(), "LATEST");
    assert_eq!(
        dep_lat.version_constraint.generate_string(),
        "latest.integration"
    );

    let (_, ver) = parse_module_version("org.apache.avro:avro:RELEASE", "2.11.11").unwrap();
    assert_eq!(ver.latest(), Some(Latest::Release));

    let (dep_bom, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4,bom=org.apache.spark%spark-parent_2.13%RELEASE",
        "2.13.15",
        Configuration::empty(),
    )
    .unwrap();
    let latests: Vec<Option<Latest>> = dep_bom
        .bom_dependencies
        .iter()
        .map(|b| b.version_constraint.latest())
        .collect();
    assert_eq!(latests, vec![Some(Latest::Release)]);

    let (dep_ovr, _) = parse_dependency_params(
        "org.apache.avro:avro:1.7.4,override=org.apache.avro%avro-tools%LATEST",
        "2.13.15",
        Configuration::empty(),
    )
    .unwrap();
    let ovr_latests: Vec<Option<Latest>> = dep_ovr
        .overrides
        .map()
        .values()
        .map(|v| v.version_constraint.latest())
        .collect();
    assert_eq!(ovr_latests, vec![Some(Latest::Integration)]);
}

#[test]
fn dependency_from_str_and_parse_error_trait() {
    fn assert_std_error<E: std::error::Error>(_: &E) {}

    let dep: Dependency = "com.google.guava:guava:33.3.1-jre".parse().unwrap();
    assert_eq!(dep.module, mod_("com.google.guava", "guava"));
    assert_eq!(dep.version_constraint.as_str(), "33.3.1-jre");

    let with_params: Dependency =
        "org.apache.avro:avro:1.7.4:runtime,classifier=tests,exclude=org.slf4j%slf4j-simple"
            .parse()
            .unwrap();
    assert_eq!(with_params.configuration, Configuration::runtime());
    assert_eq!(with_params.publication.classifier, Classifier::tests());
    assert!(!with_params.minimized_exclusions.allows(
        &Organization::new("org.slf4j"),
        &ModuleName::new("slf4j-simple")
    ));

    let url_err = "com.example:lib:1.0.0,url=https://example.com/lib.jar"
        .parse::<Dependency>()
        .unwrap_err();
    assert_std_error(&url_err);
    assert!(url_err.to_string().contains("Unexpected parameter"));

    let scala_err = "org.typelevel::cats-core:2.12.0"
        .parse::<Dependency>()
        .unwrap_err();
    assert_std_error(&scala_err);
    assert!(scala_err.to_string().contains("parse_dependency"));

    let scala_full_err = "org.scalameta:::semanticdb-scalac:4.9.9"
        .parse::<Dependency>()
        .unwrap_err();
    assert!(scala_full_err.to_string().contains("parse_dependency"));

    let scala_excl_err = "com.example:lib:1.0.0,exclude=org.typelevel%%cats-core"
        .parse::<Dependency>()
        .unwrap_err();
    assert!(scala_excl_err.to_string().contains("parse_dependency"));

    let malformed_err = "not-a-coord".parse::<Dependency>().unwrap_err();
    assert_std_error(&malformed_err);
}
