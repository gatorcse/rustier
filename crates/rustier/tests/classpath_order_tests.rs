mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use common::{MockCache, TestHttpServer, dep_, handmade_metadata_base, sha1_hex};
use rustier::core::{Classifier, Configuration, MavenRepository, ModuleName, Organization};
use rustier::{Fetch, FileCache, MainArtifacts, Repository, Version, os_info_for, repositories};

fn base_mock_fetch() -> Fetch<MockCache> {
    Fetch::with_cache(MockCache::new())
        .no_mirrors()
        .with_repositories([Arc::new(repositories::central()) as Arc<dyn Repository>])
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for("macos", "aarch64"))
                .with_jdk_version(Version::new("21.0.2"))
        })
}

fn filenames(paths: Vec<PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .map(|p| {
            p.file_name()
                .expect("artifact file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[derive(Default)]
struct PomSpec<'a> {
    packaging: Option<&'a str>,
    dep_mgmt: &'a str,
    deps: &'a str,
    relocation: Option<(&'a str, &'a str, &'a str)>,
    profiles: &'a str,
}

fn pom_xml(group: &str, artifact: &str, version: &str, spec: &PomSpec<'_>) -> Vec<u8> {
    let pkg = spec
        .packaging
        .map(|p| format!("<packaging>{p}</packaging>"))
        .unwrap_or_default();
    let dm = if spec.dep_mgmt.is_empty() {
        String::new()
    } else {
        format!(
            "<dependencyManagement><dependencies>{}</dependencies></dependencyManagement>",
            spec.dep_mgmt
        )
    };
    let d = if spec.deps.is_empty() {
        String::new()
    } else {
        format!("<dependencies>{}</dependencies>", spec.deps)
    };
    let rel = spec
        .relocation
        .map(|(rg, ra, rv)| {
            format!(
                "<distributionManagement><relocation><groupId>{rg}</groupId><artifactId>{ra}</artifactId><version>{rv}</version></relocation></distributionManagement>"
            )
        })
        .unwrap_or_default();
    let prof = if spec.profiles.is_empty() {
        String::new()
    } else {
        format!("<profiles>{}</profiles>", spec.profiles)
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>{group}</groupId>
  <artifactId>{artifact}</artifactId>
  <version>{version}</version>
  {pkg}{dm}{d}{rel}{prof}
</project>
"#
    )
    .into_bytes()
}

fn add_pom(
    routes: &mut HashMap<String, (u16, Vec<u8>)>,
    group: &str,
    artifact: &str,
    version: &str,
    spec: &PomSpec<'_>,
) {
    let bytes = pom_xml(group, artifact, version, spec);
    let gp = group.replace('.', "/");
    let path = format!("/maven/{gp}/{artifact}/{version}/{artifact}-{version}.pom");
    routes.insert(format!("{path}.sha1"), (200, sha1_hex(&bytes).into_bytes()));
    routes.insert(path, (200, bytes));
}

fn add_jar(
    routes: &mut HashMap<String, (u16, Vec<u8>)>,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
) {
    let gp = group.replace('.', "/");
    let suffix = classifier.map(|c| format!("-{c}")).unwrap_or_default();
    let path = format!("/maven/{gp}/{artifact}/{version}/{artifact}-{version}{suffix}.jar");
    let bytes = format!("PK\x03\x04{group}:{artifact}:{version}:{suffix}").into_bytes();
    routes.insert(format!("{path}.sha1"), (200, sha1_hex(&bytes).into_bytes()));
    routes.insert(path, (200, bytes));
}

fn build_synthetic_routes() -> HashMap<String, (u16, Vec<u8>)> {
    let mut routes = HashMap::new();
    let empty = PomSpec::default();

    // 1. BFS tie-breaking diamond
    add_pom(
        &mut routes,
        "com.ex",
        "root-a",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>mid-1</artifactId><version>1.0.0</version></dependency>\
                   <dependency><groupId>com.ex</groupId><artifactId>leaf-a</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "root-a", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "root-b",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>mid-2</artifactId><version>1.0.0</version></dependency>\
                   <dependency><groupId>com.ex</groupId><artifactId>leaf-b</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "root-b", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "mid-1",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>shared</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "mid-1", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "mid-2",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>shared</artifactId><version>1.1.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "mid-2", "1.0.0", None);
    add_pom(&mut routes, "com.ex", "leaf-a", "1.0.0", &empty);
    add_jar(&mut routes, "com.ex", "leaf-a", "1.0.0", None);
    add_pom(&mut routes, "com.ex", "leaf-b", "1.0.0", &empty);
    add_jar(&mut routes, "com.ex", "leaf-b", "1.0.0", None);
    add_pom(&mut routes, "com.ex", "shared", "1.0.0", &empty);
    add_jar(&mut routes, "com.ex", "shared", "1.0.0", None);
    add_pom(&mut routes, "com.ex", "shared", "1.1.0", &empty);
    add_jar(&mut routes, "com.ex", "shared", "1.1.0", None);

    // 2. Exclusions intersection vs union
    add_pom(
        &mut routes,
        "com.ex",
        "excl-root",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>branch-excl</artifactId><version>1.0.0</version>\
                     <exclusions><exclusion><groupId>com.ex</groupId><artifactId>leaf-a</artifactId></exclusion></exclusions>\
                   </dependency>\
                   <dependency><groupId>com.ex</groupId><artifactId>branch-keep</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "excl-root", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "branch-excl",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>mid-with-leaf</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "branch-excl", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "branch-keep",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>mid-with-leaf</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "branch-keep", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "mid-with-leaf",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>leaf-a</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "mid-with-leaf", "1.0.0", None);

    // 3. Relocations
    add_pom(
        &mut routes,
        "com.ex",
        "reloc-app",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>legacy-lib</artifactId><version>1.0.0</version></dependency>\
                   <dependency><groupId>com.ex</groupId><artifactId>leaf-a</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "reloc-app", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "legacy-lib",
        "1.0.0",
        &PomSpec {
            relocation: Some(("com.ex", "modern-lib", "2.0.0")),
            ..PomSpec::default()
        },
    );
    add_pom(
        &mut routes,
        "com.ex",
        "modern-lib",
        "2.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>leaf-b</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "modern-lib", "2.0.0", None);

    // 4. BOM imports + dependencyManagement overrides
    add_pom(
        &mut routes,
        "com.ex",
        "bom-1",
        "1.0.0",
        &PomSpec {
            packaging: Some("pom"),
            dep_mgmt: "<dependency><groupId>com.ex</groupId><artifactId>shared</artifactId><version>1.0.0</version></dependency>\
                       <dependency><groupId>com.ex</groupId><artifactId>leaf-a</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_pom(
        &mut routes,
        "com.ex",
        "bom-2",
        "1.0.0",
        &PomSpec {
            packaging: Some("pom"),
            dep_mgmt: "<dependency><groupId>com.ex</groupId><artifactId>shared</artifactId><version>1.1.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_pom(
        &mut routes,
        "com.ex",
        "bom-app",
        "1.0.0",
        &PomSpec {
            dep_mgmt: "<dependency><groupId>com.ex</groupId><artifactId>bom-1</artifactId><version>1.0.0</version><type>pom</type><scope>import</scope></dependency>\
                       <dependency><groupId>com.ex</groupId><artifactId>bom-2</artifactId><version>1.0.0</version><type>pom</type><scope>import</scope></dependency>",
            deps: "<dependency><groupId>com.ex</groupId><artifactId>shared</artifactId></dependency>\
                   <dependency><groupId>com.ex</groupId><artifactId>leaf-a</artifactId></dependency>\
                   <dependency><groupId>com.ex</groupId><artifactId>mid-2</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "bom-app", "1.0.0", None);
    add_pom(
        &mut routes,
        "com.ex",
        "dm-app",
        "1.0.0",
        &PomSpec {
            dep_mgmt: "<dependency><groupId>com.ex</groupId><artifactId>shared</artifactId><version>1.0.0</version></dependency>",
            deps: "<dependency><groupId>com.ex</groupId><artifactId>mid-2</artifactId><version>1.0.0</version></dependency>",
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "dm-app", "1.0.0", None);

    // 5. OS / JDK profile activations + native classifiers
    let profiles = r#"
<profile>
  <id>mac-arm</id>
  <activation><os><family>Mac</family><arch>aarch64</arch></os></activation>
  <dependencies>
    <dependency><groupId>com.ex</groupId><artifactId>native-lib</artifactId><version>1.0.0</version><classifier>osx-aarch_64</classifier></dependency>
  </dependencies>
</profile>
<profile>
  <id>linux-x64</id>
  <activation><os><family>Linux</family><arch>amd64</arch></os></activation>
  <dependencies>
    <dependency><groupId>com.ex</groupId><artifactId>native-lib</artifactId><version>1.0.0</version><classifier>linux-x86_64</classifier></dependency>
  </dependencies>
</profile>
<profile>
  <id>win-x64</id>
  <activation><os><family>Windows</family><arch>amd64</arch></os></activation>
  <dependencies>
    <dependency><groupId>com.ex</groupId><artifactId>native-lib</artifactId><version>1.0.0</version><classifier>windows-x86_64</classifier></dependency>
  </dependencies>
</profile>
<profile>
  <id>jdk17plus</id>
  <activation><jdk>[17,)</jdk></activation>
  <dependencies>
    <dependency><groupId>com.ex</groupId><artifactId>jdk-modern</artifactId><version>1.0.0</version></dependency>
  </dependencies>
</profile>
<profile>
  <id>jdk8</id>
  <activation><jdk>1.8</jdk></activation>
  <dependencies>
    <dependency><groupId>com.ex</groupId><artifactId>jdk-legacy</artifactId><version>1.0.0</version></dependency>
  </dependencies>
</profile>
"#;
    add_pom(
        &mut routes,
        "com.ex",
        "os-jdk-app",
        "1.0.0",
        &PomSpec {
            deps: "<dependency><groupId>com.ex</groupId><artifactId>leaf-a</artifactId><version>1.0.0</version></dependency>",
            profiles,
            ..PomSpec::default()
        },
    );
    add_jar(&mut routes, "com.ex", "os-jdk-app", "1.0.0", None);
    add_jar(
        &mut routes,
        "com.ex",
        "os-jdk-app",
        "1.0.0",
        Some("sources"),
    );
    add_pom(&mut routes, "com.ex", "native-lib", "1.0.0", &empty);
    add_jar(&mut routes, "com.ex", "native-lib", "1.0.0", None);
    add_jar(
        &mut routes,
        "com.ex",
        "native-lib",
        "1.0.0",
        Some("osx-aarch_64"),
    );
    add_jar(
        &mut routes,
        "com.ex",
        "native-lib",
        "1.0.0",
        Some("linux-x86_64"),
    );
    add_jar(
        &mut routes,
        "com.ex",
        "native-lib",
        "1.0.0",
        Some("windows-x86_64"),
    );
    add_pom(&mut routes, "com.ex", "jdk-modern", "1.0.0", &empty);
    add_jar(&mut routes, "com.ex", "jdk-modern", "1.0.0", None);
    add_jar(
        &mut routes,
        "com.ex",
        "jdk-modern",
        "1.0.0",
        Some("sources"),
    );
    add_pom(&mut routes, "com.ex", "jdk-legacy", "1.0.0", &empty);
    add_jar(&mut routes, "com.ex", "jdk-legacy", "1.0.0", None);
    add_jar(&mut routes, "com.ex", "leaf-a", "1.0.0", Some("sources"));

    routes
}

#[tokio::test]
async fn offline_test_metadata_bfs_tie_breaking_forward_and_reverse() {
    let forward = base_mock_fetch()
        .add_dependencies([
            dep_("io.get-coursier:coursier-core_2.12:2.0.0-RC6"),
            dep_("io.get-coursier:coursier_2.12:2.0.0-RC6-16"),
        ])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(forward),
        vec![
            "coursier-core_2.12-2.0.0-RC6-16.jar",
            "coursier_2.12-2.0.0-RC6-16.jar",
            "scala-library-2.12.10.jar",
            "coursier-util_2.12-2.0.0-RC6-16.jar",
            "scala-xml_2.12-1.3.0.jar",
            "coursier-cache_2.12-2.0.0-RC6-16.jar",
            "argonaut-shapeless_6.2_2.12-1.2.0-M12.jar",
            "windows-ansi-0.0.3.jar",
            "argonaut_2.12-6.2.4.jar",
            "shapeless_2.12-2.3.3.jar",
            "jansi-1.18.jar",
            "scala-reflect-2.12.10.jar",
            "macro-compat_2.12-1.1.1.jar",
        ]
    );

    let reverse = base_mock_fetch()
        .add_dependencies([
            dep_("io.get-coursier:coursier_2.12:2.0.0-RC6-16"),
            dep_("io.get-coursier:coursier-core_2.12:2.0.0-RC6"),
        ])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(reverse),
        vec![
            "coursier_2.12-2.0.0-RC6-16.jar",
            "coursier-core_2.12-2.0.0-RC6-16.jar",
            "scala-library-2.12.10.jar",
            "coursier-cache_2.12-2.0.0-RC6-16.jar",
            "argonaut-shapeless_6.2_2.12-1.2.0-M12.jar",
            "coursier-util_2.12-2.0.0-RC6-16.jar",
            "scala-xml_2.12-1.3.0.jar",
            "windows-ansi-0.0.3.jar",
            "argonaut_2.12-6.2.4.jar",
            "shapeless_2.12-2.3.3.jar",
            "jansi-1.18.jar",
            "scala-reflect-2.12.10.jar",
            "macro-compat_2.12-1.1.1.jar",
        ]
    );
}

#[tokio::test]
async fn offline_test_metadata_boms_relocations_exclusions_and_profiles() {
    let log4j_bom_files = base_mock_fetch()
        .add_bom(
            rustier::Module::new(
                Organization::new("org.apache.logging.log4j"),
                ModuleName::new("log4j-bom"),
            ),
            rustier::VersionConstraint::new("2.22.1"),
        )
        .add_dependencies([dep_("org.apache.logging.log4j:log4j-slf4j2-impl")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(log4j_bom_files),
        vec![
            "log4j-slf4j2-impl-2.22.1.jar",
            "log4j-api-2.22.1.jar",
            "slf4j-api-2.0.9.jar",
            "log4j-core-2.22.1.jar",
        ]
    );

    let jackson_bom_files = base_mock_fetch()
        .add_bom(
            rustier::Module::new(
                Organization::new("com.fasterxml.jackson"),
                ModuleName::new("jackson-bom"),
            ),
            rustier::VersionConstraint::new("2.18.2"),
        )
        .add_dependencies([dep_("com.fasterxml.jackson.core:jackson-databind")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(jackson_bom_files),
        vec![
            "jackson-databind-2.18.2.jar",
            "jackson-annotations-2.18.2.jar",
            "jackson-core-2.18.2.jar",
        ]
    );

    let argonaut_full = base_mock_fetch()
        .add_dependencies([dep_("io.argonaut:argonaut_2.12:6.2.2")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(argonaut_full),
        vec![
            "argonaut_2.12-6.2.2.jar",
            "scala-reflect-2.12.6.jar",
            "scala-library-2.12.6.jar",
        ]
    );

    let argonaut_excl = base_mock_fetch()
        .add_dependencies([dep_("io.argonaut:argonaut_2.12:6.2.2")])
        .map_resolution_params(|p| {
            p.add_exclusions([(
                Organization::new("org.scala-lang"),
                ModuleName::new("scala-reflect"),
            )])
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(filenames(argonaut_excl), vec!["argonaut_2.12-6.2.2.jar"]);

    let bctsp = base_mock_fetch()
        .add_dependencies([dep_("bouncycastle:bctsp-jdk14:138")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(bctsp),
        vec![
            "bctsp-jdk14-1.38.jar",
            "bcprov-jdk14-1.38.jar",
            "bcmail-jdk14-1.38.jar",
        ]
    );

    let commons_io = base_mock_fetch()
        .add_dependencies([dep_("org.apache.commons:commons-io:1.3.2")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(filenames(commons_io), vec!["commons-io-1.3.2.jar"]);

    let brotli_mac_intel = base_mock_fetch()
        .add_dependencies([dep_("com.aayushatharva.brotli4j:brotli4j:1.16.0")])
        .map_resolution_params(|p| p.with_os_info(os_info_for("macos", "x86_64")))
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(brotli_mac_intel),
        vec![
            "brotli4j-1.16.0.jar",
            "native-osx-x86_64-1.16.0.jar",
            "service-1.16.0.jar",
        ]
    );

    let netty = base_mock_fetch()
        .add_dependencies([dep_("io.netty:netty-all:4.1.115.Final")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(netty),
        vec![
            "netty-all-4.1.115.Final.jar",
            "netty-buffer-4.1.115.Final.jar",
            "netty-codec-4.1.115.Final.jar",
            "netty-codec-dns-4.1.115.Final.jar",
            "netty-codec-haproxy-4.1.115.Final.jar",
            "netty-codec-http-4.1.115.Final.jar",
            "netty-codec-http2-4.1.115.Final.jar",
            "netty-codec-memcache-4.1.115.Final.jar",
            "netty-codec-mqtt-4.1.115.Final.jar",
            "netty-codec-redis-4.1.115.Final.jar",
            "netty-codec-smtp-4.1.115.Final.jar",
            "netty-codec-socks-4.1.115.Final.jar",
            "netty-codec-stomp-4.1.115.Final.jar",
            "netty-codec-xml-4.1.115.Final.jar",
            "netty-common-4.1.115.Final.jar",
            "netty-handler-4.1.115.Final.jar",
            "netty-transport-native-unix-common-4.1.115.Final.jar",
            "netty-handler-proxy-4.1.115.Final.jar",
            "netty-handler-ssl-ocsp-4.1.115.Final.jar",
            "netty-resolver-4.1.115.Final.jar",
            "netty-resolver-dns-4.1.115.Final.jar",
            "netty-transport-4.1.115.Final.jar",
            "netty-transport-rxtx-4.1.115.Final.jar",
            "netty-transport-sctp-4.1.115.Final.jar",
            "netty-transport-udt-4.1.115.Final.jar",
            "netty-transport-classes-epoll-4.1.115.Final.jar",
            "netty-transport-classes-kqueue-4.1.115.Final.jar",
            "netty-resolver-dns-classes-macos-4.1.115.Final.jar",
            "netty-transport-native-epoll-4.1.115.Final-linux-x86_64.jar",
            "netty-transport-native-epoll-4.1.115.Final-linux-aarch_64.jar",
            "netty-transport-native-epoll-4.1.115.Final-linux-riscv64.jar",
            "netty-transport-native-kqueue-4.1.115.Final-osx-x86_64.jar",
            "netty-transport-native-kqueue-4.1.115.Final-osx-aarch_64.jar",
            "netty-resolver-dns-native-macos-4.1.115.Final-osx-x86_64.jar",
            "netty-resolver-dns-native-macos-4.1.115.Final-osx-aarch_64.jar",
        ]
    );
}

#[tokio::test]
async fn offline_handmade_metadata_ordered_classpath() {
    let m2_repo = MavenRepository::new(format!("{}http/abc.com", handmade_metadata_base()));
    let mut dep = dep_("com.thoughtworks:top_2.12:0.1.0-SNAPSHOT");
    dep.configuration = Configuration::test();

    let files = base_mock_fetch()
        .add_repositories([Arc::new(m2_repo) as Arc<dyn Repository>])
        .add_dependencies([dep])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(files),
        vec![
            "top_2.12-0.1.0-SNAPSHOT.jar",
            "top_2.12-0.1.0-SNAPSHOT-tests.jar",
            "scala-library-2.12.8.jar",
            "common_2.12-0.1.0-SNAPSHOT.jar",
            "akka-actor_2.12-2.5.21.jar",
            "jackson-databind-2.9.8.jar",
            "rxjava-2.2.8.jar",
            "config-1.3.3.jar",
            "scala-java8-compat_2.12-0.8.0.jar",
            "jackson-annotations-2.9.0.jar",
            "jackson-core-2.9.8.jar",
            "reactive-streams-1.0.2.jar",
        ]
    );
}

#[tokio::test]
async fn offline_http_bfs_exclusions_relocations_and_boms_order() {
    let server = TestHttpServer::start(build_synthetic_routes());
    let repo: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/maven", server.base_url)));

    let cache_dir = tempfile::TempDir::new().unwrap();
    let fetch = Fetch::with_cache(FileCache::with_location(cache_dir.path()))
        .no_mirrors()
        .with_repositories(vec![repo]);

    // BFS tie-breaking [root-a, root-b] vs [root-b, root-a]
    let bfs_ab = fetch
        .clone()
        .add_dependencies([dep_("com.ex:root-a:1.0.0"), dep_("com.ex:root-b:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(bfs_ab),
        vec![
            "root-a-1.0.0.jar",
            "root-b-1.0.0.jar",
            "mid-1-1.0.0.jar",
            "leaf-a-1.0.0.jar",
            "mid-2-1.0.0.jar",
            "leaf-b-1.0.0.jar",
            "shared-1.1.0.jar",
        ]
    );

    let bfs_ba = fetch
        .clone()
        .add_dependencies([dep_("com.ex:root-b:1.0.0"), dep_("com.ex:root-a:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(bfs_ba),
        vec![
            "root-b-1.0.0.jar",
            "root-a-1.0.0.jar",
            "mid-2-1.0.0.jar",
            "leaf-b-1.0.0.jar",
            "mid-1-1.0.0.jar",
            "leaf-a-1.0.0.jar",
            "shared-1.1.0.jar",
        ]
    );

    // Exclusions: intersection keeps leaf-a via branch-keep; root exclusion removes it
    let excl_kept = fetch
        .clone()
        .add_dependencies([dep_("com.ex:excl-root:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(excl_kept),
        vec![
            "excl-root-1.0.0.jar",
            "branch-excl-1.0.0.jar",
            "branch-keep-1.0.0.jar",
            "mid-with-leaf-1.0.0.jar",
            "leaf-a-1.0.0.jar",
        ]
    );

    let excl_removed = fetch
        .clone()
        .add_dependencies([dep_("com.ex:excl-root:1.0.0")])
        .map_resolution_params(|p| {
            p.add_exclusions([(Organization::new("com.ex"), ModuleName::new("leaf-a"))])
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(excl_removed),
        vec![
            "excl-root-1.0.0.jar",
            "branch-excl-1.0.0.jar",
            "branch-keep-1.0.0.jar",
            "mid-with-leaf-1.0.0.jar",
        ]
    );

    // Relocations: relocated dependency expands at level 1 -> modern-lib after leaf-a
    let reloc = fetch
        .clone()
        .add_dependencies([dep_("com.ex:reloc-app:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(reloc),
        vec![
            "reloc-app-1.0.0.jar",
            "leaf-a-1.0.0.jar",
            "modern-lib-2.0.0.jar",
            "leaf-b-1.0.0.jar",
        ]
    );

    // BOM imports + dependencyManagement overrides (bom-1 imported before bom-2 wins shared:1.0.0)
    let bom = fetch
        .clone()
        .add_dependencies([dep_("com.ex:bom-app:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(bom),
        vec![
            "bom-app-1.0.0.jar",
            "shared-1.0.0.jar",
            "leaf-a-1.0.0.jar",
            "mid-2-1.0.0.jar",
        ]
    );

    // Transitive dependencyManagement override: dm-app overrides mid-2 -> shared:1.1.0 to 1.0.0
    let dm = fetch
        .add_dependencies([dep_("com.ex:dm-app:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(dm),
        vec!["dm-app-1.0.0.jar", "mid-2-1.0.0.jar", "shared-1.0.0.jar"]
    );
}

#[tokio::test]
async fn offline_http_os_jdk_profiles_and_classifiers_order() {
    let server = TestHttpServer::start(build_synthetic_routes());
    let repo: Arc<dyn Repository> =
        Arc::new(MavenRepository::new(format!("{}/maven", server.base_url)));

    let cache_dir = tempfile::TempDir::new().unwrap();
    let fetch = Fetch::with_cache(FileCache::with_location(cache_dir.path()))
        .no_mirrors()
        .with_repositories(vec![repo]);

    let mac_jdk21 = fetch
        .clone()
        .add_dependencies([dep_("com.ex:os-jdk-app:1.0.0")])
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for("macos", "aarch64"))
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(mac_jdk21),
        vec![
            "os-jdk-app-1.0.0.jar",
            "jdk-modern-1.0.0.jar",
            "native-lib-1.0.0-osx-aarch_64.jar",
            "leaf-a-1.0.0.jar",
        ]
    );

    let linux_jdk8 = fetch
        .clone()
        .add_dependencies([dep_("com.ex:os-jdk-app:1.0.0")])
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for("linux", "x86_64"))
                .with_jdk_version(Version::new("1.8.0_392"))
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(linux_jdk8),
        vec![
            "os-jdk-app-1.0.0.jar",
            "jdk-legacy-1.0.0.jar",
            "native-lib-1.0.0-linux-x86_64.jar",
            "leaf-a-1.0.0.jar",
        ]
    );

    let win_jdk21 = fetch
        .clone()
        .add_dependencies([dep_("com.ex:os-jdk-app:1.0.0")])
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for("windows", "x86_64"))
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(win_jdk21),
        vec![
            "os-jdk-app-1.0.0.jar",
            "jdk-modern-1.0.0.jar",
            "native-lib-1.0.0-windows-x86_64.jar",
            "leaf-a-1.0.0.jar",
        ]
    );

    // Main artifacts + sources classifier: main artifacts come first in BFS order, then sources
    let main_and_sources = fetch
        .add_dependencies([dep_("com.ex:os-jdk-app:1.0.0")])
        .add_classifiers([Classifier::sources()])
        .with_main_artifacts(MainArtifacts::Include)
        .map_resolution_params(|p| {
            p.with_os_info(os_info_for("macos", "aarch64"))
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(
        filenames(main_and_sources),
        vec![
            "os-jdk-app-1.0.0.jar",
            "jdk-modern-1.0.0.jar",
            "native-lib-1.0.0-osx-aarch_64.jar",
            "leaf-a-1.0.0.jar",
            "os-jdk-app-1.0.0-sources.jar",
            "jdk-modern-1.0.0-sources.jar",
            "leaf-a-1.0.0-sources.jar",
        ]
    );
}
