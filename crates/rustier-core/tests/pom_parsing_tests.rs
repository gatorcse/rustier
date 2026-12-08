use std::collections::BTreeMap;

use rustier_core::maven::{
    parse_dependency, parse_profile, parse_project, parse_property, parse_xml,
};
use rustier_core::{
    Activation, ActivationOs, Classifier, Configuration, Dependency, Info, Module, ModuleName,
    Organization, Profile, Project, Scm, Type,
};
use rustier_versions::{Version, VersionConstraint};

fn simple_dep(org: &str, name: &str, ver: &str) -> Dependency {
    Dependency::new(
        Module::new(Organization::new(org), ModuleName::new(name)),
        VersionConstraint::new(ver),
    )
}

#[test]
fn read_classifier() {
    let dep_node = r#"
        <dependency>
          <groupId>comp</groupId>
          <artifactId>lib</artifactId>
          <version>2.1</version>
          <classifier>extra</classifier>
        </dependency>"#;
    let xml = parse_xml(dep_node).unwrap();
    let result = parse_dependency(&xml).unwrap();
    let expected = (
        Configuration::empty(),
        simple_dep("comp", "lib", "2.1").with_attributes(Type::empty(), Classifier::new("extra")),
    );
    assert_eq!(result, expected);
}

#[test]
fn profile_parsing_variants() {
    let no_act =
        parse_profile(&parse_xml("<profile><id>profile1</id></profile>").unwrap()).unwrap();
    assert_eq!(
        no_act,
        Profile {
            id: "profile1".to_owned(),
            active_by_default: None,
            activation: Activation::empty(),
            dependencies: Vec::new(),
            dependency_management: Vec::new(),
            properties: BTreeMap::new(),
        }
    );

    let no_id = parse_profile(
        &parse_xml(
            "<profile><activation><activeByDefault>true</activeByDefault></activation></profile>",
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(no_id.id, "");
    assert_eq!(no_id.active_by_default, Some(true));

    let by_default = parse_profile(
        &parse_xml("<profile><id>profile1</id><activation><activeByDefault>true</activeByDefault></activation></profile>")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(by_default.active_by_default, Some(true));

    let prop_no_val = parse_profile(
        &parse_xml("<profile><id>profile1</id><activation><property><name>hadoop.profile</name></property></activation></profile>")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        prop_no_val.activation.properties,
        vec![("hadoop.profile".to_owned(), None)]
    );

    let prop_with_val = parse_profile(
        &parse_xml("<profile><id>profile1</id><activation><property><name>hadoop.profile</name><value>yes</value></property></activation></profile>")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        prop_with_val.activation.properties,
        vec![("hadoop.profile".to_owned(), Some("yes".to_owned()))]
    );

    let deps = parse_profile(
        &parse_xml(
            "<profile><id>profile1</id><dependencies><dependency><groupId>comp</groupId><artifactId>lib</artifactId><version>0.2</version></dependency></dependencies></profile>",
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        deps.dependencies,
        vec![(Configuration::empty(), simple_dep("comp", "lib", "0.2"))]
    );

    let dep_mgmt = parse_profile(
        &parse_xml(
            "<profile><id>profile1</id><dependencyManagement><dependencies><dependency><groupId>comp</groupId><artifactId>lib</artifactId><version>0.2</version><scope>test</scope></dependency></dependencies></dependencyManagement></profile>",
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        dep_mgmt.dependency_management,
        vec![(Configuration::test(), simple_dep("comp", "lib", "0.2"))]
    );

    let props = parse_profile(
        &parse_xml(
            "<profile><id>profile1</id><properties><first.prop>value1</first.prop></properties></profile>",
        )
        .unwrap(),
    )
    .unwrap();
    let mut expected_props = BTreeMap::new();
    expected_props.insert("first.prop".to_owned(), "value1".to_owned());
    assert_eq!(props.properties, expected_props);

    let spaced = parse_profile(
        &parse_xml(
            "<profile><id>profile1</id><properties><first.prop>   value1   </first.prop></properties></profile>",
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(spaced.properties, expected_props);
}

#[test]
fn be_fine_with_comments_in_properties() {
    let properties = r#"
  <properties>
    <maven.compile.source>1.6</maven.compile.source>
    <maven.compile.target>1.6</maven.compile.target>
    <commons.componentid>io</commons.componentid>
    <commons.rc.version>RC1</commons.rc.version>
    <commons.release.version>2.4</commons.release.version>
    <commons.release.desc>(requires JDK 1.6+)</commons.release.desc>
    <commons.release.2.version>2.2</commons.release.2.version>
    <commons.release.2.desc>(requires JDK 1.5+)</commons.release.2.desc>
    <commons.jira.id>IO</commons.jira.id>
    <commons.jira.pid>12310477</commons.jira.pid>
    <commons.osgi.export>
        <!-- Explicit list of packages from IO 1.4 -->
        org.apache.commons.io;
        org.apache.commons.io.comparator;
        org.apache.commons.io.filefilter;
        org.apache.commons.io.input;
        org.apache.commons.io.output;version=1.4.9999;-noimport:=true,
        <!-- Same list plus * for new packages -->
        org.apache.commons.io;
        org.apache.commons.io.comparator;
        org.apache.commons.io.filefilter;
        org.apache.commons.io.input;
        org.apache.commons.io.output;
        org.apache.commons.io.*;version=${project.version};-noimport:=true
    </commons.osgi.export>
  </properties>"#;

    let node = parse_xml(properties).unwrap();
    assert_eq!(node.label(), "properties");

    let props: BTreeMap<String, String> = node
        .children()
        .iter()
        .filter(|c| c.is_element())
        .map(|c| parse_property(c).unwrap())
        .collect();

    assert!(props.contains_key("commons.release.2.desc"));
    assert!(props.contains_key("commons.osgi.export"));
    assert_eq!(props["commons.rc.version"], "RC1");
    assert_eq!(props["commons.release.2.desc"], "(requires JDK 1.5+)");
    assert!(props["commons.osgi.export"].contains("org.apache.commons.io.filefilter;"));
    assert!(props["commons.osgi.export"].contains("org.apache.commons.io.input;"));
}

#[test]
fn project_with_scm() {
    let pom = r#"
<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome-project</artifactId>
    <version>1.0-SNAPSHOT</version>
    <url>https://example.com</url>
    <scm>
      <url>https://github.com/coursier/coursier</url>
      <connection>scm:git:git@github.com:coursier/coursier.git</connection>
    </scm>
</project>"#;

    let mut expected = Project::new(
        Module::new(
            Organization::new("com.example"),
            ModuleName::new("awesome-project"),
        ),
        Version::new("1.0-SNAPSHOT"),
    );
    expected.info = Info {
        description: String::new(),
        home_page: "https://example.com".to_owned(),
        developers: Vec::new(),
        publication: None,
        scm: Some(Scm {
            url: Some("https://github.com/coursier/coursier".to_owned()),
            connection: Some("scm:git:git@github.com:coursier/coursier.git".to_owned()),
            developer_connection: None,
        }),
        license_info: Vec::new(),
    };

    let result = parse_project(&parse_xml(pom).unwrap()).unwrap();
    assert_eq!(result, expected);
}

#[test]
fn case_insensitive_os_activation() {
    let profile_node = r#"
        <profile>
          <id>profile1</id>
          <activation>
            <os>
              <family>Windows</family>
              <arch>amd64</arch>
            </os>
          </activation>
        </profile>"#;
    let profile = parse_profile(&parse_xml(profile_node).unwrap()).unwrap();
    let mut props = BTreeMap::new();
    props.insert("os.name".to_owned(), "Windows 10".to_owned());
    props.insert("os.arch".to_owned(), "amd64".to_owned());
    props.insert("os.version".to_owned(), "10.0".to_owned());
    props.insert("path.separator".to_owned(), ";".to_owned());
    let windows_os = ActivationOs::from_properties(&props);
    assert!(profile.activation.os.is_active(&windows_os));
}
