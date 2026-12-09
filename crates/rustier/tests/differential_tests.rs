mod common;

use std::collections::{BTreeSet, HashMap};
use std::process::Command;
use std::sync::Arc;

use common::{TestHttpServer, dep_, mod_, sha1_hex};
use rustier::{
    CachePolicy, Classifier, Fetch, FileCache, MavenRepository, ModuleName, Organization, Print,
    Resolve, TreeOptions, VersionConstraint, Versions,
};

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

fn run_cs(args: &[&str]) -> String {
    let output = Command::new("cs")
        .args(args)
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

#[test]
#[ignore = "requires local `cs` CLI; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_resolve_and_trees() {
    let server = TestHttpServer::start(build_fixture_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let cs_cache = tempfile::TempDir::new().unwrap();
    let rustier_cache = tempfile::TempDir::new().unwrap();

    let cs_cache_str = cs_cache.path().to_str().unwrap();
    let cs_plain = run_cs(&[
        "resolve",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        cs_cache_str,
        "com.example:app:1.0.0",
    ]);

    let repo: Arc<dyn rustier::Repository> = Arc::new(MavenRepository::new(&repo_url));
    let res = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run_blocking()
        .unwrap();

    let projects: HashMap<_, _> = res
        .project_cache
        .iter()
        .map(|(k, (_, p))| (k.clone(), p.clone()))
        .collect();
    let rustier_plain = Print::dependencies_unknown_configs(
        &res.minimized_dependencies(false, true, true)
            .into_iter()
            .collect::<Vec<_>>(),
        &projects,
        false,
        true,
        true,
    );
    assert_eq!(normalize_lines(&rustier_plain), normalize_lines(&cs_plain));

    let cs_tree = run_cs(&[
        "resolve",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        cs_cache_str,
        "--tree",
        "com.example:app:1.0.0",
    ]);
    let rustier_tree = Print::dependency_tree(
        &res,
        &TreeOptions {
            colors: true,
            ..TreeOptions::default()
        },
    );
    assert_eq!(normalize_lines(&rustier_tree), normalize_lines(&cs_tree));

    let cs_rev_tree = run_cs(&[
        "resolve",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        cs_cache_str,
        "--reverse-tree",
        "com.example:app:1.0.0",
    ]);
    let rustier_rev_tree = Print::dependency_tree(
        &res,
        &TreeOptions {
            reverse: true,
            colors: true,
            ..TreeOptions::default()
        },
    );
    assert_eq!(
        normalize_lines(&rustier_rev_tree),
        normalize_lines(&cs_rev_tree)
    );

    let cs_forced = run_cs(&[
        "resolve",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        cs_cache_str,
        "--force-version",
        "com.example:shared:1.0.0",
        "com.example:app:1.0.0",
    ]);
    let res_forced = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .map_resolution_params(|p| {
            p.add_force_version([(mod_("com.example:shared"), VersionConstraint::new("1.0.0"))])
        })
        .run_blocking()
        .unwrap();
    let forced_projects: HashMap<_, _> = res_forced
        .project_cache
        .iter()
        .map(|(k, (_, p))| (k.clone(), p.clone()))
        .collect();
    let rustier_forced = Print::dependencies_unknown_configs(
        &res_forced
            .minimized_dependencies(false, true, true)
            .into_iter()
            .collect::<Vec<_>>(),
        &forced_projects,
        false,
        true,
        true,
    );
    assert_eq!(
        normalize_lines(&rustier_forced),
        normalize_lines(&cs_forced)
    );

    let cs_bom = run_cs(&[
        "resolve",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        cs_cache_str,
        "--bom",
        "com.example:bom:1.0.0",
        "com.example:managed-dep:",
    ]);
    let res_bom = Resolve::with_cache(FileCache::with_location(rustier_cache.path()))
        .no_mirrors()
        .with_repositories(vec![repo])
        .add_bom(
            rustier::Module::new(Organization::new("com.example"), ModuleName::new("bom")),
            VersionConstraint::new("1.0.0"),
        )
        .add_dependencies([dep_("com.example:managed-dep")])
        .run_blocking()
        .unwrap();
    let bom_projects: HashMap<_, _> = res_bom
        .project_cache
        .iter()
        .map(|(k, (_, p))| (k.clone(), p.clone()))
        .collect();
    let rustier_bom = Print::dependencies_unknown_configs(
        &res_bom
            .minimized_dependencies(false, true, true)
            .into_iter()
            .collect::<Vec<_>>(),
        &bom_projects,
        false,
        true,
        true,
    );
    assert_eq!(normalize_lines(&rustier_bom), normalize_lines(&cs_bom));
}

#[test]
#[ignore = "requires local `cs` CLI; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
fn diff_cs_fetch_and_shared_v1_cache() {
    let server = TestHttpServer::start(build_fixture_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let repo: Arc<dyn rustier::Repository> = Arc::new(MavenRepository::new(&repo_url));

    let shared_cs_first = tempfile::TempDir::new().unwrap();
    let shared_cs_str = shared_cs_first.path().to_str().unwrap();
    let cs_files_out = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        shared_cs_str,
        "com.example:app:1.0.0",
    ]);
    let cs_paths: BTreeSet<String> = normalize_lines(&cs_files_out)
        .into_iter()
        .map(|p| {
            std::path::Path::new(&p)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        cs_paths,
        [
            "app-1.0.0.jar",
            "lib-a-1.0.0.jar",
            "lib-b-1.0.0.jar",
            "shared-1.1.0.jar",
        ]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect()
    );

    let offline_rustier_cache = FileCache::with_location(shared_cs_first.path())
        .with_cache_policies(vec![CachePolicy::LocalOnly]);
    let rustier_offline_files = Fetch::with_cache(offline_rustier_cache)
        .no_mirrors()
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run_blocking()
        .unwrap();
    let rustier_names: BTreeSet<String> = rustier_offline_files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(rustier_names, cs_paths);

    let shared_rustier_first = tempfile::TempDir::new().unwrap();
    let rustier_cache = FileCache::with_location(shared_rustier_first.path());
    let rustier_files = Fetch::with_cache(rustier_cache)
        .no_mirrors()
        .with_repositories(vec![repo])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .add_classifiers([Classifier::sources()])
        .with_main_artifacts(Some(true))
        .run_blocking()
        .unwrap();
    assert!(
        rustier_files
            .iter()
            .any(|p| p.file_name().unwrap().to_string_lossy() == "app-1.0.0-sources.jar")
    );

    let cs_offline_out = run_cs(&[
        "fetch",
        "--no-default",
        "-r",
        &repo_url,
        "--cache",
        shared_rustier_first.path().to_str().unwrap(),
        "--mode",
        "offline",
        "com.example:app:1.0.0",
    ]);
    let cs_offline_names: BTreeSet<String> = normalize_lines(&cs_offline_out)
        .into_iter()
        .map(|p| {
            std::path::Path::new(&p)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(cs_offline_names, cs_paths);
}

#[test]
#[ignore = "requires local `cs` CLI; run with `cargo test -p rustier --test differential_tests -- --ignored`"]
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
    let repo: Arc<dyn rustier::Repository> = Arc::new(MavenRepository::new(&repo_url));
    let rustier_versions = Versions::with_cache(FileCache::with_location(rustier_cache_dir.path()))
        .no_mirrors()
        .with_repositories(vec![repo])
        .with_module(mod_("com.example:shared"))
        .run_blocking()
        .unwrap();
    let rustier_avail: Vec<String> = rustier_versions
        .available
        .iter()
        .map(|v| v.as_str().to_owned())
        .collect();

    assert_eq!(rustier_avail, cs_versions);
    assert_eq!(rustier_avail, vec!["1.0.0", "1.1.0"]);
}
