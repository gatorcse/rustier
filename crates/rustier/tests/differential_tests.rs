#![cfg(feature = "blocking")]

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use common::{TestHttpServer, dep_, mod_, sha1_hex};
use rustier::{
    CachePolicy, Classifier, Fetch, FileCache, MainArtifacts, MavenRepository, ModuleName,
    Organization, Repository, Resolve, TreeOptions, Version, VersionConstraint, Versions, print,
    repositories, system_os_info,
};

static CS_VERSION_CHECKED: OnceLock<()> = OnceLock::new();
static CS_EMPTY_MIRRORS: OnceLock<tempfile::NamedTempFile> = OnceLock::new();

fn empty_mirrors_file() -> &'static Path {
    CS_EMPTY_MIRRORS
        .get_or_init(|| tempfile::NamedTempFile::new().expect("create empty mirrors file"))
        .path()
}

fn cs_command(args: &[&str]) -> Command {
    let mut cmd = Command::new("cs");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("COURSIER_") {
            cmd.env_remove(&k);
        }
    }
    cmd.env_remove("JAVA_VERSION");
    cmd.env("COURSIER_MIRRORS", empty_mirrors_file());
    cmd.args(args);
    cmd
}

fn ensure_cs_version_2_1_27() {
    CS_VERSION_CHECKED.get_or_init(|| {
        let output = cs_command(&["version"])
            .output()
            .expect("failed to execute `cs version`");
        assert!(
            output.status.success(),
            "`cs version` failed (status {}):\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        assert_eq!(
            version, "2.1.27",
            "expected local `cs version` to be 2.1.27, got {version:?}"
        );
    });
}

fn run_cs(args: &[&str]) -> String {
    ensure_cs_version_2_1_27();
    let output = cs_command(args)
        .output()
        .expect("failed to execute `cs` CLI");
    assert!(
        output.status.success(),
        "`cs {:?}` failed (status {}):\nstdout:\n{}\nstderr:\n{}",
        args,
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn normalize_lines(s: &str) -> Vec<String> {
    s.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn cache_relative_path(cache_root: &Path, path: &Path) -> String {
    let rel: PathBuf = match path.strip_prefix(cache_root) {
        Ok(r) => r.to_path_buf(),
        Err(_) => {
            let canon_root =
                std::fs::canonicalize(cache_root).unwrap_or_else(|_| cache_root.to_path_buf());
            let canon_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            canon_path
                .strip_prefix(&canon_root)
                .unwrap_or_else(|_| {
                    panic!(
                        "path {} is not under cache root {}",
                        path.display(),
                        cache_root.display()
                    )
                })
                .to_path_buf()
        }
    };
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn cache_relative_paths(
    cache_root: &Path,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
) -> Vec<String> {
    paths
        .into_iter()
        .map(|p| cache_relative_path(cache_root, p.as_ref()))
        .collect()
}

fn cs_classpath_relative_paths(cache_root: &Path, raw_classpath: &str) -> Vec<String> {
    let trimmed = raw_classpath.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    std::env::split_paths(trimmed)
        .map(|p| cache_relative_path(cache_root, p.as_ref()))
        .collect()
}

fn render_rustier_plain(res: &rustier::Resolution) -> String {
    let projects: HashMap<_, _> = res
        .project_cache()
        .iter()
        .map(|(k, (_, p))| (k.clone(), p.clone()))
        .collect();
    print::dependencies_unknown_configs(
        &res.minimized_dependencies(false, true, true)
            .into_iter()
            .collect::<Vec<_>>(),
        &projects,
        false,
        true,
        true,
    )
}

fn render_rustier_classpath_order(res: &rustier::Resolution) -> String {
    let projects: HashMap<_, _> = res
        .project_cache()
        .iter()
        .map(|(k, (_, p))| (k.clone(), p.clone()))
        .collect();
    print::dependencies_unknown_configs(
        &res.ordered_dependencies(true),
        &projects,
        false,
        true,
        false,
    )
}

fn assert_resolve_parity(
    cs_base_args: &[&str],
    deps: &[&str],
    res: &rustier::Resolution,
    check_classpath_order: bool,
) {
    let mut plain_args = Vec::from(cs_base_args);
    plain_args.extend_from_slice(deps);
    let cs_plain = run_cs(&plain_args);
    assert_eq!(
        normalize_lines(&render_rustier_plain(res)),
        normalize_lines(&cs_plain),
        "plain resolve mismatch for {deps:?}"
    );

    if check_classpath_order {
        let mut order_args = Vec::from(cs_base_args);
        order_args.push("--classpath-order");
        order_args.extend_from_slice(deps);
        let cs_ordered = run_cs(&order_args);
        assert_eq!(
            normalize_lines(&render_rustier_classpath_order(res)),
            normalize_lines(&cs_ordered),
            "classpath-order resolve mismatch for {deps:?}"
        );
    }

    let mut tree_args = Vec::from(cs_base_args);
    tree_args.push("--tree");
    tree_args.extend_from_slice(deps);
    let cs_tree = run_cs(&tree_args);
    let rustier_tree = print::dependency_tree(
        res,
        &TreeOptions {
            colors: true,
            ..TreeOptions::default()
        },
    );
    assert_eq!(
        normalize_lines(&rustier_tree),
        normalize_lines(&cs_tree),
        "--tree mismatch for {deps:?}"
    );

    let mut rev_args = Vec::from(cs_base_args);
    rev_args.push("--reverse-tree");
    rev_args.extend_from_slice(deps);
    let cs_rev = run_cs(&rev_args);
    let rustier_rev = print::dependency_tree(
        res,
        &TreeOptions {
            reverse: true,
            colors: true,
            ..TreeOptions::default()
        },
    );
    assert_eq!(
        normalize_lines(&rustier_rev),
        normalize_lines(&cs_rev),
        "--reverse-tree mismatch for {deps:?}"
    );
}

fn build_fixture_routes() -> HashMap<String, (u16, Vec<u8>)> {
    let mut routes = HashMap::new();
    let mut add = |path: &str, bytes: &[u8]| {
        routes.insert(path.to_owned(), (200, bytes.to_vec()));
        routes.insert(format!("{path}.sha1"), (200, sha1_hex(bytes).into_bytes()));
    };

    let app_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>app</artifactId>
  <version>1.0.0</version>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib-a</artifactId>
      <version>1.0.0</version>
    </dependency>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib-b</artifactId>
      <version>1.0.0</version>
    </dependency>
  </dependencies>
</project>
"#;
    let lib_a_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>lib-a</artifactId>
  <version>1.0.0</version>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>shared</artifactId>
      <version>1.0.0</version>
    </dependency>
  </dependencies>
</project>
"#;
    let lib_b_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>lib-b</artifactId>
  <version>1.0.0</version>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>shared</artifactId>
      <version>1.1.0</version>
    </dependency>
  </dependencies>
</project>
"#;
    let shared_100_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>shared</artifactId>
  <version>1.0.0</version>
</project>
"#;
    let shared_110_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>shared</artifactId>
  <version>1.1.0</version>
</project>
"#;
    let shared_metadata = br#"<?xml version="1.0" encoding="UTF-8"?>
<metadata>
  <groupId>com.example</groupId>
  <artifactId>shared</artifactId>
  <versioning>
    <latest>1.1.0</latest>
    <release>1.1.0</release>
    <versions>
      <version>1.0.0</version>
      <version>1.1.0</version>
    </versions>
    <lastUpdated>20250101000000</lastUpdated>
  </versioning>
</metadata>
"#;
    let bom_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>bom</artifactId>
  <version>1.0.0</version>
  <packaging>pom</packaging>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>com.example</groupId>
        <artifactId>managed-dep</artifactId>
        <version>1.2.0</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
</project>
"#;
    let managed_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>managed-dep</artifactId>
  <version>1.2.0</version>
</project>
"#;
    let profile_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>profile-app</artifactId>
  <version>1.0.0</version>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>managed-dep</artifactId>
      <version>1.2.0</version>
    </dependency>
  </dependencies>
  <profiles>
    <profile>
      <id>mac-arm</id>
      <activation><os><family>Mac</family><arch>aarch64</arch></os></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>native-bin</artifactId><version>1.0.0</version><classifier>osx-aarch_64</classifier></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>mac-x64</id>
      <activation><os><family>Mac</family><arch>x86_64</arch></os></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>native-bin</artifactId><version>1.0.0</version><classifier>osx-x86_64</classifier></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>linux-x64</id>
      <activation><os><family>Linux</family><arch>amd64</arch></os></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>native-bin</artifactId><version>1.0.0</version><classifier>linux-x86_64</classifier></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>linux-arm64</id>
      <activation><os><family>Linux</family><arch>aarch64</arch></os></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>native-bin</artifactId><version>1.0.0</version><classifier>linux-aarch_64</classifier></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>win-x64</id>
      <activation><os><family>Windows</family><arch>amd64</arch></os></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>native-bin</artifactId><version>1.0.0</version><classifier>windows-x86_64</classifier></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>jdk17plus</id>
      <activation><jdk>[17,)</jdk></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>jdk-mod</artifactId><version>2.0.0</version></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>jdk8</id>
      <activation><jdk>1.8</jdk></activation>
      <dependencies>
        <dependency><groupId>com.example</groupId><artifactId>jdk-mod</artifactId><version>1.0.0</version></dependency>
      </dependencies>
    </profile>
  </profiles>
</project>
"#;
    let native_bin_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>native-bin</artifactId>
  <version>1.0.0</version>
</project>
"#;
    let jdk_mod_100_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>jdk-mod</artifactId>
  <version>1.0.0</version>
</project>
"#;
    let jdk_mod_200_pom = br#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>jdk-mod</artifactId>
  <version>2.0.0</version>
</project>
"#;

    add("/maven/com/example/app/1.0.0/app-1.0.0.pom", app_pom);
    add(
        "/maven/com/example/app/1.0.0/app-1.0.0.jar",
        b"app-1.0.0-jar",
    );
    add(
        "/maven/com/example/app/1.0.0/app-1.0.0-sources.jar",
        b"app-1.0.0-sources",
    );
    add("/maven/com/example/lib-a/1.0.0/lib-a-1.0.0.pom", lib_a_pom);
    add(
        "/maven/com/example/lib-a/1.0.0/lib-a-1.0.0.jar",
        b"lib-a-1.0.0-jar",
    );
    add("/maven/com/example/lib-b/1.0.0/lib-b-1.0.0.pom", lib_b_pom);
    add(
        "/maven/com/example/lib-b/1.0.0/lib-b-1.0.0.jar",
        b"lib-b-1.0.0-jar",
    );
    add(
        "/maven/com/example/shared/1.0.0/shared-1.0.0.pom",
        shared_100_pom,
    );
    add(
        "/maven/com/example/shared/1.0.0/shared-1.0.0.jar",
        b"shared-1.0.0-jar",
    );
    add(
        "/maven/com/example/shared/1.1.0/shared-1.1.0.pom",
        shared_110_pom,
    );
    add(
        "/maven/com/example/shared/1.1.0/shared-1.1.0.jar",
        b"shared-1.1.0-jar",
    );
    add(
        "/maven/com/example/shared/maven-metadata.xml",
        shared_metadata,
    );
    add("/maven/com/example/bom/1.0.0/bom-1.0.0.pom", bom_pom);
    add(
        "/maven/com/example/managed-dep/1.2.0/managed-dep-1.2.0.pom",
        managed_pom,
    );
    add(
        "/maven/com/example/managed-dep/1.2.0/managed-dep-1.2.0.jar",
        b"managed-dep-1.2.0-jar",
    );
    add(
        "/maven/com/example/profile-app/1.0.0/profile-app-1.0.0.pom",
        profile_pom,
    );
    add(
        "/maven/com/example/profile-app/1.0.0/profile-app-1.0.0.jar",
        b"profile-app-1.0.0-jar",
    );
    add(
        "/maven/com/example/native-bin/1.0.0/native-bin-1.0.0.pom",
        native_bin_pom,
    );
    for clf in [
        "osx-aarch_64",
        "osx-x86_64",
        "linux-x86_64",
        "linux-aarch_64",
        "windows-x86_64",
    ] {
        add(
            &format!("/maven/com/example/native-bin/1.0.0/native-bin-1.0.0-{clf}.jar"),
            format!("native-bin-{clf}").as_bytes(),
        );
    }
    add(
        "/maven/com/example/jdk-mod/1.0.0/jdk-mod-1.0.0.pom",
        jdk_mod_100_pom,
    );
    add(
        "/maven/com/example/jdk-mod/1.0.0/jdk-mod-1.0.0.jar",
        b"jdk-mod-1.0.0-jar",
    );
    add(
        "/maven/com/example/jdk-mod/2.0.0/jdk-mod-2.0.0.pom",
        jdk_mod_200_pom,
    );
    add(
        "/maven/com/example/jdk-mod/2.0.0/jdk-mod-2.0.0.jar",
        b"jdk-mod-2.0.0-jar",
    );

    routes.insert(
        "/maven/com/".to_owned(),
        (
            200,
            b"<html><body><a href=\"example/\">example/</a></body></html>".to_vec(),
        ),
    );
    routes.insert(
        "/maven/com/example/".to_owned(),
        (
            200,
            b"<html><body><a href=\"app/\">app/</a><a href=\"bom/\">bom/</a><a href=\"lib-a/\">lib-a/</a><a href=\"lib-b/\">lib-b/</a><a href=\"managed-dep/\">managed-dep/</a><a href=\"shared/\">shared/</a></body></html>"
                .to_vec(),
        ),
    );

    routes
}

#[test]
#[ignore = "requires local `cs` 2.1.27 CLI; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_resolve_and_trees() {
    let server = TestHttpServer::start(build_fixture_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let cs_cache = tempfile::TempDir::new().unwrap();
    let rustier_cache = tempfile::TempDir::new().unwrap();

    let cs_cache_str = cs_cache.path().to_str().unwrap();
    let repo: Arc<dyn Repository> = Arc::new(MavenRepository::new(&repo_url));
    let res = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap()
        .into_resolution();

    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            &repo_url,
            "--cache",
            cs_cache_str,
            "--jdk-version",
            "21.0.2",
        ],
        &["com.example:app:1.0.0"],
        &res,
        true,
    );

    let res_forced = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .map_resolution_params(|p| {
            p.add_force_version([(mod_("com.example:shared"), VersionConstraint::new("1.0.0"))])
                .with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap()
        .into_resolution();
    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            &repo_url,
            "--cache",
            cs_cache_str,
            "--jdk-version",
            "21.0.2",
            "--force-version",
            "com.example:shared:1.0.0",
        ],
        &["com.example:app:1.0.0"],
        &res_forced,
        true,
    );

    let res_bom = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![repo])
        .add_bom(
            rustier::Module::new(Organization::new("com.example"), ModuleName::new("bom")),
            VersionConstraint::new("1.0.0"),
        )
        .add_dependencies([dep_("com.example:managed-dep")])
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap()
        .into_resolution();
    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            &repo_url,
            "--cache",
            cs_cache_str,
            "--jdk-version",
            "21.0.2",
            "--bom",
            "com.example:bom:1.0.0",
        ],
        &["com.example:managed-dep:"],
        &res_bom,
        true,
    );
}

#[test]
#[ignore = "requires local `cs` 2.1.27 CLI; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_fetch_and_shared_v1_cache() {
    let server = TestHttpServer::start(build_fixture_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let repo: Arc<dyn Repository> = Arc::new(MavenRepository::new(&repo_url));

    let shared_cs_first = tempfile::TempDir::new().unwrap();
    let shared_cs_str = shared_cs_first.path().to_str().unwrap();
    let cs_classpath = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        shared_cs_str,
        "--jdk-version",
        "21.0.2",
        "--classpath",
        "com.example:app:1.0.0",
    ]);
    let cs_rel = cs_classpath_relative_paths(shared_cs_first.path(), &cs_classpath);
    assert_eq!(cs_rel.len(), 4);
    assert_eq!(
        cs_rel
            .iter()
            .map(|p| p.rsplit('/').next().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "app-1.0.0.jar",
            "lib-a-1.0.0.jar",
            "lib-b-1.0.0.jar",
            "shared-1.1.0.jar",
        ]
    );

    let offline_rustier_cache = FileCache::with_location(shared_cs_first.path())
        .with_cache_policies(vec![CachePolicy::LocalOnly]);
    let rustier_offline_res = Fetch::with_cache(offline_rustier_cache)
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap();
    let rustier_offline_rel =
        cache_relative_paths(shared_cs_first.path(), rustier_offline_res.file_paths());
    assert_eq!(rustier_offline_rel, cs_rel);

    let shared_rustier_first = tempfile::TempDir::new().unwrap();
    let rustier_cache = FileCache::with_location(shared_rustier_first.path());
    let rustier_res = Fetch::with_cache(rustier_cache)
        .no_mirrors()
        .with_repositories(vec![repo])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .add_classifiers([Classifier::sources()])
        .with_main_artifacts(MainArtifacts::Include)
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap();
    let rustier_rel = cache_relative_paths(shared_rustier_first.path(), rustier_res.file_paths());
    assert!(
        rustier_rel
            .iter()
            .any(|p| p.ends_with("/app-1.0.0-sources.jar"))
    );

    let cs_offline_classpath = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        shared_rustier_first.path().to_str().unwrap(),
        "--mode",
        "offline",
        "--jdk-version",
        "21.0.2",
        "--classpath",
        "com.example:app:1.0.0",
    ]);
    let cs_offline_rel =
        cs_classpath_relative_paths(shared_rustier_first.path(), &cs_offline_classpath);
    assert_eq!(cs_offline_rel, cs_rel);

    let cs_offline_sources_cp = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        shared_rustier_first.path().to_str().unwrap(),
        "--mode",
        "offline",
        "--jdk-version",
        "21.0.2",
        "--classpath",
        "--sources",
        "--default",
        "com.example:app:1.0.0",
    ]);
    let cs_offline_sources_rel =
        cs_classpath_relative_paths(shared_rustier_first.path(), &cs_offline_sources_cp);
    assert_eq!(rustier_rel, cs_offline_sources_rel);
}

#[tokio::test]
#[ignore = "requires local `cs` 2.1.27 CLI"]
async fn diff_cs_verified_files_share_v1_cache() {
    use rustier::cache::{
        ExpectedArtifact, HitPolicy, TransferStatus, Verification, compute_digest,
    };

    let server = TestHttpServer::start(build_fixture_routes());
    let repo = format!("{}/maven", server.base_url);
    let coordinate = "com.example:shared:1.1.0";
    let artifact =
        rustier::Artifact::new(format!("{repo}/com/example/shared/1.1.0/shared-1.1.0.jar"));

    // A Coursier-written file must be reusable without contacting the repository.
    let first = tempfile::tempdir().unwrap();
    let cp = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo,
        "--cache",
        first.path().to_str().unwrap(),
        "--classpath",
        coordinate,
    ]);
    let paths = cs_classpath_relative_paths(first.path(), &cp);
    assert_eq!(paths.len(), 1);
    let jar = first.path().join(&paths[0]);
    assert_eq!(std::fs::read(&jar).unwrap(), b"shared-1.1.0-jar");
    let expected = ExpectedArtifact {
        size: jar.metadata().unwrap().len(),
        sha256: compute_digest("SHA-256", &jar).unwrap().try_into().unwrap(),
    };
    let hit = FileCache::with_location(first.path())
        .with_cache_policies([CachePolicy::LocalOnly])
        .verified_file(&artifact, expected, HitPolicy::Strict)
        .await
        .unwrap();
    assert_eq!(hit.status, TransferStatus::Present);
    assert_eq!(hit.verification, Verification::Hashed);
    assert_eq!(hit.bytes_downloaded, 0);
    assert_eq!(cache_relative_path(first.path(), &hit.path), paths[0]);

    // In a fresh cache Coursier supplies only the POM. Rustier writes the JAR.
    let second = tempfile::tempdir().unwrap();
    let root = second.path().to_str().unwrap();
    run_cs(&[
        "resolve",
        "--no-default",
        "-r",
        &repo,
        "--cache",
        root,
        coordinate,
    ]);
    let download = FileCache::with_location(second.path())
        .verified_file(&artifact, expected, HitPolicy::Strict)
        .await
        .unwrap();
    assert_eq!(download.status, TransferStatus::Downloaded);
    assert_eq!(download.bytes_downloaded, expected.size);
    assert_eq!(cache_relative_path(second.path(), &download.path), paths[0]);

    drop(server);
    let offline = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo,
        "--cache",
        root,
        "--mode",
        "offline",
        "--classpath",
        coordinate,
    ]);
    assert_eq!(cs_classpath_relative_paths(second.path(), &offline), paths);
}

#[test]
#[ignore = "requires local `cs` 2.1.27 CLI; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_versions() {
    let server = TestHttpServer::start(build_fixture_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let cache_dir = tempfile::TempDir::new().unwrap();

    let cs_out = run_cs(&[
        "complete-dep",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        cache_dir.path().to_str().unwrap(),
        "com.example:shared:",
    ]);
    let cs_versions: Vec<String> = normalize_lines(&cs_out);

    let rustier_cache_dir = tempfile::TempDir::new().unwrap();
    let repo: Arc<dyn Repository> = Arc::new(MavenRepository::new(&repo_url));
    let rustier_versions = Versions::with_cache(FileCache::with_location(rustier_cache_dir.path()))
        .no_mirrors()
        .with_repositories(vec![repo])
        .with_module(mod_("com.example:shared"))
        .run_blocking()
        .unwrap()
        .versions()
        .unwrap();
    let rustier_avail: Vec<String> = rustier_versions
        .available
        .iter()
        .map(|v| v.as_str().to_owned())
        .collect();

    assert_eq!(rustier_avail, cs_versions);
    assert_eq!(rustier_avail, vec!["1.0.0", "1.1.0"]);
}

#[test]
#[ignore = "requires local `cs` 2.1.27 CLI and Maven Central access; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_scala_2_and_scala_3_ecosystems() {
    let cs_cache = tempfile::TempDir::new().unwrap();
    let cs_cache_str = cs_cache.path().to_str().unwrap();
    let rustier_cache = tempfile::TempDir::new().unwrap();
    let central: Arc<dyn Repository> = Arc::new(repositories::central());
    let jdk = "21.0.2";

    // 1. Scala 2 ecosystem: cats-effect + circe (full JAR classpath + resolve/tree parity)
    let scala2_deps = [
        "org.typelevel:cats-effect_2.13:3.5.7",
        "io.circe:circe-core_2.13:0.14.10",
    ];
    let cs_scala2_cp = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        "central",
        "--cache",
        cs_cache_str,
        "--jdk-version",
        jdk,
        "--classpath",
        scala2_deps[0],
        scala2_deps[1],
    ]);
    let cs_scala2_rel = cs_classpath_relative_paths(cs_cache.path(), &cs_scala2_cp);

    let rustier_scala2_res = Fetch::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&central)])
        .add_dependencies(scala2_deps.iter().map(|d| dep_(d)))
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new(jdk))
        })
        .run_blocking()
        .unwrap();
    let rustier_scala2_rel =
        cache_relative_paths(rustier_cache.path(), rustier_scala2_res.file_paths());
    assert!(!cs_scala2_rel.is_empty());
    assert_eq!(rustier_scala2_rel, cs_scala2_rel);
    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            "central",
            "--cache",
            cs_cache_str,
            "--jdk-version",
            jdk,
        ],
        &scala2_deps,
        rustier_scala2_res.resolution(),
        true,
    );

    // 2. Scala 3 ecosystem: scala3-compiler + Zinc compiler-bridge (metadata-only parity)
    let scala3_deps = [
        "org.scala-lang:scala3-compiler_3:3.3.3",
        "org.scala-sbt:compiler-bridge_2.13:1.10.2",
    ];
    let rustier_scala3_res = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![central])
        .add_dependencies(scala3_deps.iter().map(|d| dep_(d)))
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new(jdk))
        })
        .run_blocking()
        .unwrap()
        .into_resolution();
    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            "central",
            "--cache",
            cs_cache_str,
            "--jdk-version",
            jdk,
        ],
        &scala3_deps,
        &rustier_scala3_res,
        true,
    );
}

#[test]
#[ignore = "requires local `cs` 2.1.27 CLI and Maven Central access; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_os_jdk_profiles_and_native_classifiers() {
    // 1. Deterministic OS + JDK profile parity on local HTTP fixture
    let server = TestHttpServer::start(build_fixture_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let repo: Arc<dyn Repository> = Arc::new(MavenRepository::new(&repo_url));
    let cs_local_cache = tempfile::TempDir::new().unwrap();
    let rustier_local_cache = tempfile::TempDir::new().unwrap();

    for jdk in ["21.0.2", "1.8.0_392"] {
        let cs_cp = run_cs(&[
            "fetch",
            "--no-default",
            "-r",
            &repo_url,
            "--cache",
            cs_local_cache.path().to_str().unwrap(),
            "--jdk-version",
            jdk,
            "--classpath",
            "com.example:profile-app:1.0.0",
        ]);
        let cs_rel = cs_classpath_relative_paths(cs_local_cache.path(), &cs_cp);

        let rustier_res = Fetch::with_cache(FileCache::with_location(rustier_local_cache.path()))
            .no_mirrors()
            .with_repositories(vec![Arc::clone(&repo)])
            .add_dependencies([dep_("com.example:profile-app:1.0.0")])
            .map_resolution_params(|p| {
                p.with_os_info(system_os_info())
                    .with_jdk_version(Version::new(jdk))
            })
            .run_blocking()
            .unwrap();
        let rustier_rel =
            cache_relative_paths(rustier_local_cache.path(), rustier_res.file_paths());
        assert_eq!(rustier_rel, cs_rel, "profile-app mismatch for jdk {jdk}");
    }

    // 2. Live Maven Central native classifiers & OS profile activation (Netty tcnative + brotli4j)
    let cs_cache = tempfile::TempDir::new().unwrap();
    let cs_cache_str = cs_cache.path().to_str().unwrap();
    let rustier_cache = tempfile::TempDir::new().unwrap();
    let central: Arc<dyn Repository> = Arc::new(repositories::central());

    let native_deps = [
        "io.netty:netty-tcnative-boringssl-static:2.0.69.Final",
        "com.aayushatharva.brotli4j:brotli4j:1.16.0",
    ];
    let cs_native_cp = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        "central",
        "--cache",
        cs_cache_str,
        "--jdk-version",
        "21.0.2",
        "--classpath",
        native_deps[0],
        native_deps[1],
    ]);
    let cs_native_rel = cs_classpath_relative_paths(cs_cache.path(), &cs_native_cp);

    let rustier_native_res = Fetch::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&central)])
        .add_dependencies(native_deps.iter().map(|d| dep_(d)))
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap();
    let rustier_native_rel =
        cache_relative_paths(rustier_cache.path(), rustier_native_res.file_paths());
    assert!(!cs_native_rel.is_empty());
    assert_eq!(rustier_native_rel, cs_native_rel);

    // 3. Pinned Netty full graph (metadata-only resolve / classpath-order / trees)
    let netty_res = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![central])
        .add_dependencies([dep_("io.netty:netty-all:4.1.115.Final")])
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new("21.0.2"))
        })
        .run_blocking()
        .unwrap()
        .into_resolution();
    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            "central",
            "--cache",
            cs_cache_str,
            "--jdk-version",
            "21.0.2",
        ],
        &["io.netty:netty-all:4.1.115.Final"],
        &netty_res,
        true,
    );
}

#[test]
#[ignore = "requires local `cs` 2.1.27 CLI and Maven Central access; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_large_bom_dep_mgmt_exclusions_relocations() {
    let cs_cache = tempfile::TempDir::new().unwrap();
    let cs_cache_str = cs_cache.path().to_str().unwrap();
    let rustier_cache = tempfile::TempDir::new().unwrap();
    let central: Arc<dyn Repository> = Arc::new(repositories::central());
    let jdk = "21.0.2";

    // 1. Jackson BOM + databind + jsr310 (full JAR classpath parity)
    let jackson_deps = [
        "com.fasterxml.jackson.core:jackson-databind:",
        "com.fasterxml.jackson.datatype:jackson-datatype-jsr310:",
    ];
    let cs_jackson_cp = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        "central",
        "--cache",
        cs_cache_str,
        "--jdk-version",
        jdk,
        "--bom",
        "com.fasterxml.jackson:jackson-bom:2.18.2",
        "--classpath",
        jackson_deps[0],
        jackson_deps[1],
    ]);
    let cs_jackson_rel = cs_classpath_relative_paths(cs_cache.path(), &cs_jackson_cp);

    let rustier_jackson_res = Fetch::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&central)])
        .add_bom(
            rustier::Module::new(
                Organization::new("com.fasterxml.jackson"),
                ModuleName::new("jackson-bom"),
            ),
            VersionConstraint::new("2.18.2"),
        )
        .add_dependencies(jackson_deps.iter().map(|d| dep_(d)))
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new(jdk))
        })
        .run_blocking()
        .unwrap();
    let rustier_jackson_rel =
        cache_relative_paths(rustier_cache.path(), rustier_jackson_res.file_paths());
    assert!(!cs_jackson_rel.is_empty());
    assert_eq!(rustier_jackson_rel, cs_jackson_rel);

    // 2. Guava + exclusion + real-world Maven Central relocation (full JAR classpath parity)
    let cs_guava_reloc_cp = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        "central",
        "--cache",
        cs_cache_str,
        "--jdk-version",
        jdk,
        "-E",
        "com.google.guava:failureaccess",
        "--classpath",
        "com.google.guava:guava:33.4.8-jre",
        "bouncycastle:bctsp-jdk14:138",
    ]);
    let cs_guava_reloc_rel = cs_classpath_relative_paths(cs_cache.path(), &cs_guava_reloc_cp);

    let rustier_guava_reloc_res = Fetch::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&central)])
        .add_dependencies([
            dep_("com.google.guava:guava:33.4.8-jre"),
            dep_("bouncycastle:bctsp-jdk14:138"),
        ])
        .map_resolution_params(|p| {
            p.add_exclusions([(
                Organization::new("com.google.guava"),
                ModuleName::new("failureaccess"),
            )])
            .with_os_info(system_os_info())
            .with_jdk_version(Version::new(jdk))
        })
        .run_blocking()
        .unwrap();
    let rustier_guava_reloc_rel =
        cache_relative_paths(rustier_cache.path(), rustier_guava_reloc_res.file_paths());
    assert!(!cs_guava_reloc_rel.is_empty());
    assert_eq!(rustier_guava_reloc_rel, cs_guava_reloc_rel);

    // 3. Large transitive graph: Apache Spark 3.5.3 (metadata-only ordered resolve + trees)
    let spark_res = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![central])
        .add_dependencies([dep_("org.apache.spark:spark-core_2.13:3.5.3")])
        .map_resolution_params(|p| {
            p.with_os_info(system_os_info())
                .with_jdk_version(Version::new(jdk))
        })
        .run_blocking()
        .unwrap()
        .into_resolution();
    assert_resolve_parity(
        &[
            "resolve",
            "--no-default",
            "-r",
            "central",
            "--cache",
            cs_cache_str,
            "--jdk-version",
            jdk,
        ],
        &["org.apache.spark:spark-core_2.13:3.5.3"],
        &spark_res,
        true,
    );
}
