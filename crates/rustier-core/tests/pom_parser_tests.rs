use rustier_core::maven::parse_raw_pom;
use rustier_core::{License, Module, ModuleName, Organization, Scm};
use rustier_versions::{Latest, VersionConstraint};

#[test]
fn scm_field_is_optional() {
    let proj = parse_raw_pom(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 http://maven.apache.org/xsd/maven-4.0.0.xsd">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome-project</artifactId>
    <version>1.0-SNAPSHOT</version>
</project>"#,
    )
    .unwrap();
    assert!(proj.info.scm.is_none());
}

#[test]
fn all_fields_in_scm_are_optional() {
    let proj = parse_raw_pom(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome-project</artifactId>
    <version>1.0-SNAPSHOT</version>
    <scm>
    </scm>
</project>"#,
    )
    .unwrap();
    let scm = proj.info.scm.unwrap();
    assert!(scm.url.is_none());
    assert!(scm.connection.is_none());
    assert!(scm.developer_connection.is_none());
}

#[test]
fn can_parse_scm_info() {
    let proj = parse_raw_pom(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome-project</artifactId>
    <version>1.0-SNAPSHOT</version>
    <scm>
      <url>https://github.com/coursier/coursier</url>
      <connection>scm:git:git@github.com:coursier/coursier.git</connection>
      <developerConnection>foo</developerConnection>
    </scm>
</project>"#,
    )
    .unwrap();
    assert_eq!(
        proj.info.scm,
        Some(Scm {
            url: Some("https://github.com/coursier/coursier".to_owned()),
            connection: Some("scm:git:git@github.com:coursier/coursier.git".to_owned()),
            developer_connection: Some("foo".to_owned()),
        })
    );
}

#[test]
fn properties_are_parsed() {
    let proj = parse_raw_pom(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome-project</artifactId>
    <version>1.0-SNAPSHOT</version>
    <properties>
        <info.versionScheme>semver-spec</info.versionScheme>
    </properties>
</project>"#,
    )
    .unwrap();
    assert_eq!(
        proj.properties,
        vec![("info.versionScheme".to_owned(), "semver-spec".to_owned())]
    );
}

#[test]
fn licenses_parsing() {
    let no_licenses = parse_raw_pom(
        r#"<project><modelVersion>4.0.0</modelVersion><groupId>com.example</groupId><artifactId>a</artifactId><version>1.0</version></project>"#,
    )
    .unwrap();
    assert!(no_licenses.info.license_info.is_empty());

    let single = parse_raw_pom(
        r#"<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>awesome-project</artifactId>
  <version>1.0-SNAPSHOT</version>
  <licenses>
    <license>
      <name>Apache License, Version 2.0</name>
      <url>https://www.apache.org/licenses/LICENSE-2.0.txt</url>
    </license>
  </licenses>
</project>"#,
    )
    .unwrap();
    assert_eq!(
        single.info.license_info,
        vec![License {
            name: "Apache License, Version 2.0".to_owned(),
            url: Some("https://www.apache.org/licenses/LICENSE-2.0.txt".to_owned()),
            distribution: None,
            comments: None,
        }]
    );
    assert_eq!(
        single.info.licenses(),
        vec![(
            "Apache License, Version 2.0",
            Some("https://www.apache.org/licenses/LICENSE-2.0.txt")
        )]
    );

    let multiple = parse_raw_pom(
        r#"<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>awesome-project</artifactId>
  <version>1.0-SNAPSHOT</version>
  <licenses>
    <license>
      <name>Apache License, Version 2.0</name>
      <url>https://www.apache.org/licenses/LICENSE-2.0.txt</url>
    </license>
    <license>
      <name>Fake Awesome License 3.0</name>
      <url>https://fake-awesome-license.org</url>
    </license>
  </licenses>
</project>"#,
    )
    .unwrap();
    assert_eq!(multiple.info.license_info.len(), 2);

    let with_extra = parse_raw_pom(
        r#"<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>awesome-project</artifactId>
  <version>1.0-SNAPSHOT</version>
  <licenses>
    <license>
      <name>Apache License, Version 2.0</name>
      <url>https://www.apache.org/licenses/LICENSE-2.0.txt</url>
      <distribution>repo</distribution>
      <comments>Very insightful comment</comments>
    </license>
  </licenses>
</project>"#,
    )
    .unwrap();
    assert_eq!(
        with_extra.info.license_info,
        vec![License {
            name: "Apache License, Version 2.0".to_owned(),
            url: Some("https://www.apache.org/licenses/LICENSE-2.0.txt".to_owned()),
            distribution: Some("repo".to_owned()),
            comments: Some("Very insightful comment".to_owned()),
        }]
    );
}

#[test]
fn slashes_invalid_in_coordinates() {
    let bad_group = parse_raw_pom(
        r#"<project>
    <modelVersion>4.0.0</modelVersion>
    <groupId>com/example</groupId>
    <artifactId>awesome.project</artifactId>
    <version>1.0-SNAPSHOT</version>
</project>"#,
    )
    .unwrap_err();
    assert!(bad_group.to_string().contains("com/example"));

    let bad_artifact = parse_raw_pom(
        r#"<project>
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome\project</artifactId>
    <version>1.0-SNAPSHOT</version>
</project>"#,
    )
    .unwrap_err();
    assert!(bad_artifact.to_string().contains("awesome\\project"));

    let bad_version = parse_raw_pom(
        r#"<project>
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>awesome_project</artifactId>
    <version>1.0/SNAPSHOT</version>
</project>"#,
    )
    .unwrap_err();
    assert!(bad_version.to_string().contains("1.0/SNAPSHOT"));
}

#[test]
fn parent_version_interval_and_inheritance() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <parent>
        <groupId>com.example</groupId>
        <artifactId>parent</artifactId>
        <version>[1.0,2.0)</version>
    </parent>
    <artifactId>child</artifactId>
    <version>1.0</version>
</project>"#;
    let proj = parse_raw_pom(pom).unwrap();
    assert_eq!(
        proj.parent,
        Some((
            Module::new(Organization::new("com.example"), ModuleName::new("parent")),
            VersionConstraint::new("[1.0,2.0)")
        ))
    );

    let inherited_pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <parent>
        <groupId>com.example</groupId>
        <artifactId>parent</artifactId>
        <version>[1.0,2.0)</version>
    </parent>
    <artifactId>child</artifactId>
</project>"#;
    let inherited = parse_raw_pom(inherited_pom).unwrap();
    assert_eq!(inherited.version.as_str(), "[1.0,2.0)");
}

#[test]
fn maven_2_meta_versions() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.example</groupId>
    <artifactId>child</artifactId>
    <version>1.0</version>
    <dependencies>
        <dependency>
            <groupId>com.example</groupId>
            <artifactId>lib1</artifactId>
            <version>RELEASE</version>
        </dependency>
        <dependency>
            <groupId>com.example</groupId>
            <artifactId>lib2</artifactId>
            <version>LATEST</version>
        </dependency>
    </dependencies>
    <dependencyManagement>
        <dependencies>
            <dependency>
                <groupId>com.example</groupId>
                <artifactId>lib3</artifactId>
                <version>RELEASE</version>
            </dependency>
        </dependencies>
    </dependencyManagement>
</project>"#;

    let proj = parse_raw_pom(pom).unwrap();
    let deps: Vec<(&str, Option<Latest>)> = proj
        .dependencies
        .iter()
        .map(|(_, d)| (d.module.name.as_str(), d.version_constraint.latest()))
        .collect();
    assert_eq!(
        deps,
        vec![
            ("lib1", Some(Latest::Release)),
            ("lib2", Some(Latest::Integration)),
        ]
    );

    let dm: Vec<(&str, Option<Latest>)> = proj
        .dependency_management
        .iter()
        .map(|(_, d)| (d.module.name.as_str(), d.version_constraint.latest()))
        .collect();
    assert_eq!(dm, vec![("lib3", Some(Latest::Release))]);
}
