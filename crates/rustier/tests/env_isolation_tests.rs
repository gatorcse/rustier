mod common;

use std::collections::HashMap;
use std::env;
use std::process::Command;
use std::sync::Arc;

use common::{TestHttpServer, dep_, mod_, sha1_hex};
use rustier::core::ActivationOs;
use rustier::{
    CachePolicy, CoursierEnv, Fetch, FileCache, MavenRepository, Repository, ResolutionParams,
    Resolve, Version, Versions, repositories, system_os_info,
};

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, val) in vars {
            saved.push((key, env::var(key).ok()));
            unsafe {
                match val {
                    Some(v) => env::set_var(key, v),
                    None => env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..).rev() {
            unsafe {
                match prev {
                    Some(v) => env::set_var(key, v),
                    None => env::remove_var(key),
                }
            }
        }
    }
}

fn build_repo_routes() -> HashMap<String, (u16, Vec<u8>)> {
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
  <profiles>
    <profile>
      <id>jdk17-profile</id>
      <activation>
        <jdk>17.0.5</jdk>
      </activation>
      <dependencies>
        <dependency>
          <groupId>com.example</groupId>
          <artifactId>jdk-only-dep</artifactId>
          <version>1.0.0</version>
        </dependency>
      </dependencies>
    </profile>
    <profile>
      <id>unix-or-windows-profile</id>
      <activation>
        <os>
          <family>unix</family>
        </os>
      </activation>
      <dependencies>
        <dependency>
          <groupId>com.example</groupId>
          <artifactId>os-only-dep</artifactId>
          <version>1.0.0</version>
        </dependency>
      </dependencies>
    </profile>
    <profile>
      <id>win-profile</id>
      <activation>
        <os>
          <family>windows</family>
        </os>
      </activation>
      <dependencies>
        <dependency>
          <groupId>com.example</groupId>
          <artifactId>os-only-dep</artifactId>
          <version>1.0.0</version>
        </dependency>
      </dependencies>
    </profile>
  </profiles>
</project>
"#;
    let leaf_pom = |artifact: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>{artifact}</artifactId>
  <version>1.0.0</version>
</project>
"#
        )
        .into_bytes()
    };
    let app_metadata = br#"<?xml version="1.0" encoding="UTF-8"?>
<metadata>
  <groupId>com.example</groupId>
  <artifactId>app</artifactId>
  <versioning>
    <latest>1.1.0</latest>
    <release>1.1.0</release>
    <versions>
      <version>1.0.0</version>
      <version>1.1.0</version>
    </versions>
  </versioning>
</metadata>
"#;

    add("/maven/com/example/app/1.0.0/app-1.0.0.pom", app_pom);
    add("/maven/com/example/app/1.0.0/app-1.0.0.jar", b"app-jar");
    add("/maven/com/example/app/maven-metadata.xml", app_metadata);
    add(
        "/maven/com/example/jdk-only-dep/1.0.0/jdk-only-dep-1.0.0.pom",
        &leaf_pom("jdk-only-dep"),
    );
    add(
        "/maven/com/example/jdk-only-dep/1.0.0/jdk-only-dep-1.0.0.jar",
        b"jdk-only-jar",
    );
    add(
        "/maven/com/example/os-only-dep/1.0.0/os-only-dep-1.0.0.pom",
        &leaf_pom("os-only-dep"),
    );
    add(
        "/maven/com/example/os-only-dep/1.0.0/os-only-dep-1.0.0.jar",
        b"os-only-jar",
    );

    routes
}

#[tokio::test]
async fn with_cache_constructors_ignore_hostile_env_and_keep_standalone_params_unchanged() {
    let server = TestHttpServer::start(build_repo_routes());
    let repo_url = format!("{}/maven", server.base_url);
    let repo: Arc<dyn Repository> = Arc::new(MavenRepository::new(&repo_url));

    let tmp = tempfile::tempdir().unwrap();
    let broken_dir = tmp.path().join("broken-config");
    std::fs::create_dir_all(&broken_dir).unwrap();
    let broken_mirror_file = broken_dir.join("mirror.properties");
    std::fs::write(&broken_mirror_file, "broken.to=https://invalid.example\n").unwrap();
    let broken_extra_file = broken_dir.join("extra-mirror.properties");
    std::fs::write(&broken_extra_file, "extra.to=https://invalid.example\n").unwrap();
    std::fs::write(
        broken_dir.join("credentials.properties"),
        "bad.host=127.0.0.1\nbad.user=u\nbad.password=p\n",
    )
    .unwrap();
    let hostile_cache_dir = tmp.path().join("hostile-cache");
    let isolated_cache_dir = tmp.path().join("isolated-cache");

    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::set(&[
        ("COURSIER_REPOSITORIES", Some("not a valid repo ::: [[[")),
        (
            "COURSIER_MIRRORS",
            Some(broken_mirror_file.to_str().unwrap()),
        ),
        (
            "COURSIER_EXTRA_MIRRORS",
            Some(broken_extra_file.to_str().unwrap()),
        ),
        ("COURSIER_CONFIG_DIR", Some(broken_dir.to_str().unwrap())),
        ("COURSIER_CACHE", Some(hostile_cache_dir.to_str().unwrap())),
        ("COURSIER_MODE", Some("offline")),
        ("COURSIER_TTL", Some("not-a-ttl")),
        ("COURSIER_CHECKSUMS", Some("SHA-512")),
        ("COURSIER_CREDENTIALS", Some("invalid-creds")),
        ("COURSIER_JDK_VERSION", Some("17.0.5")),
        ("JAVA_VERSION", Some("17.0.5")),
        ("HTTP_PROXY", Some("http://127.0.0.1:9")),
        ("HTTPS_PROXY", Some("http://127.0.0.1:9")),
        ("http_proxy", Some("http://127.0.0.1:9")),
        ("https_proxy", Some("http://127.0.0.1:9")),
        ("CI", Some("true")),
    ]);

    // Standalone ResolutionParams::new() and builder ::new() are deterministic by default, while ::from_env() opts in.
    let standalone_params = ResolutionParams::new();
    assert!(!standalone_params.use_system_os_info());
    assert!(!standalone_params.use_system_jdk_version());
    let det_resolve = Resolve::new();
    assert!(det_resolve.mirror_conf_files().is_empty());
    assert!(!det_resolve.resolution_params().use_system_os_info());
    assert!(!det_resolve.resolution_params().use_system_jdk_version());
    assert!(Versions::new().mirror_conf_files().is_empty());
    assert!(!Fetch::new().resolution_params().use_system_os_info());
    assert_ne!(
        rustier::Artifacts::new().cache().location(),
        hostile_cache_dir.as_path()
    );
    let env_params = ResolutionParams::from_env();
    assert!(env_params.use_system_os_info());
    assert!(env_params.use_system_jdk_version());

    let cache = FileCache::with_location(&isolated_cache_dir);

    // map_resolution_params and with_resolution_params(ResolutionParams::new()) both stay 100% env-isolated.
    let mapped_resolve =
        Resolve::with_cache(cache.clone()).map_resolution_params(|p| p.with_max_iterations(50));
    assert!(!mapped_resolve.resolution_params().use_system_os_info());
    assert!(!mapped_resolve.resolution_params().use_system_jdk_version());
    assert_eq!(mapped_resolve.resolution_params().max_iterations(), 50);

    let replaced_resolve =
        Resolve::with_cache(cache.clone()).with_resolution_params(ResolutionParams::new());
    assert!(!replaced_resolve.resolution_params().use_system_os_info());
    assert!(
        !replaced_resolve
            .resolution_params()
            .use_system_jdk_version()
    );
    let replaced_init = replaced_resolve.inputs();
    assert_eq!(replaced_init.os_info(), &ActivationOs::empty());
    assert!(replaced_init.jdk_version().is_none());
    let replaced_res = replaced_resolve
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .expect("Resolve::with_cache + ResolutionParams::new() must stay env-isolated")
        .into_resolution();
    let replaced_mods: Vec<String> = replaced_res
        .dependencies()
        .iter()
        .map(|d| d.module.repr())
        .collect();
    assert_eq!(replaced_mods, vec!["com.example:app"]);

    let resolve = Resolve::with_cache(cache.clone());
    assert_eq!(
        resolve.repositories().len(),
        repositories::hard_coded_default_repositories().len()
    );
    assert_eq!(
        resolve.repositories()[0].as_maven().unwrap().root_url(),
        repositories::central().root_url()
    );
    assert!(resolve.mirror_conf_files().is_empty());
    assert!(resolve.mirrors().is_empty());
    assert!(!resolve.resolution_params().use_system_os_info());
    assert!(!resolve.resolution_params().use_system_jdk_version());
    let init_res = resolve.inputs();
    assert_eq!(init_res.os_info(), &ActivationOs::empty());
    assert!(init_res.jdk_version().is_none());
    assert!(resolve.all_mirrors().unwrap().is_empty());

    let versions = Versions::with_cache(cache.clone());
    assert_eq!(versions.repositories().len(), 1);
    assert_eq!(
        versions.repositories()[0].as_maven().unwrap().root_url(),
        repositories::central().root_url()
    );
    assert!(versions.mirror_conf_files().is_empty());
    assert!(versions.mirrors().is_empty());
    assert!(versions.all_mirrors().unwrap().is_empty());

    let fetch = Fetch::with_cache(cache.clone());
    assert_eq!(fetch.repositories().len(), 1);
    assert_eq!(
        fetch.repositories()[0].as_maven().unwrap().root_url(),
        repositories::central().root_url()
    );
    assert!(fetch.resolve_builder().mirror_conf_files().is_empty());
    assert!(fetch.mirrors().is_empty());
    assert!(!fetch.resolution_params().use_system_os_info());
    assert!(!fetch.resolution_params().use_system_jdk_version());

    // CoursierEnv::from_process() captures malformed COURSIER_REPOSITORIES into warnings() without panicking.
    let captured_env = CoursierEnv::from_process();
    assert_eq!(captured_env.warnings().len(), 1);
    assert!(captured_env.warnings()[0].contains("COURSIER_REPOSITORIES"));
    assert_eq!(captured_env.jdk_version(), Some(&Version::new("17.0.5")));
    assert_eq!(captured_env.os_info(), &system_os_info());
    assert_eq!(
        captured_env.repositories()[0]
            .as_maven()
            .unwrap()
            .root_url(),
        repositories::central().root_url()
    );
    assert_eq!(captured_env.mirror_conf_files().len(), 2);

    // End-to-end resolution, version listing, and fetch ignore hostile env & system OS/JDK.
    let res = resolve
        .with_repositories(vec![Arc::clone(&repo)])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .expect("Resolve::with_cache should succeed under hostile env")
        .into_resolution();
    let mods: Vec<String> = res.dependencies().iter().map(|d| d.module.repr()).collect();
    assert_eq!(mods, vec!["com.example:app"]);

    let vers = versions
        .with_repositories(vec![Arc::clone(&repo)])
        .with_module(mod_("com.example:app"))
        .run()
        .await
        .expect("Versions::with_cache should succeed under hostile env")
        .versions()
        .unwrap();
    assert_eq!(
        vers.available
            .iter()
            .map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["1.0.0", "1.1.0"]
    );

    let files = fetch
        .with_repositories(vec![repo])
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .expect("Fetch::with_cache should succeed under hostile env")
        .into_files();
    assert_eq!(files.len(), 1);
    assert!(files[0].starts_with(&isolated_cache_dir));
    assert!(!hostile_cache_dir.exists());
}

#[tokio::test]
async fn new_constructors_read_env_vars_and_system_activation() {
    let server = TestHttpServer::start(build_repo_routes());
    let repo_url = format!("{}/maven", server.base_url);

    let tmp = tempfile::tempdir().unwrap();
    let env_cache_dir = tmp.path().join("env-cache");
    let mirror_file = tmp.path().join("mirror.properties");
    std::fs::write(
        &mirror_file,
        format!("central.from=https://repo1.maven.org/maven2\ncentral.to={repo_url}\n"),
    )
    .unwrap();

    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::set(&[
        ("COURSIER_CACHE", Some(env_cache_dir.to_str().unwrap())),
        ("COURSIER_CONFIG_DIR", Some(tmp.path().to_str().unwrap())),
        ("COURSIER_REPOSITORIES", Some("central")),
        ("COURSIER_MIRRORS", Some(mirror_file.to_str().unwrap())),
        ("COURSIER_EXTRA_MIRRORS", None),
        ("COURSIER_JDK_VERSION", Some("17.0.5")),
        ("COURSIER_CHECKSUMS", Some("SHA-1")),
        ("COURSIER_MODE", Some("default")),
        ("COURSIER_TTL", None),
        ("COURSIER_CREDENTIALS", None),
        ("HTTP_PROXY", None),
        ("HTTPS_PROXY", None),
        ("http_proxy", None),
        ("https_proxy", None),
        ("CI", Some("1")),
    ]);

    // Resolve::from_env() / ::new() reads env repos, mirrors, cache, and enables system OS/JDK activation.
    let resolve = Resolve::from_env();
    assert_eq!(resolve.cache().location(), env_cache_dir.as_path());
    assert_eq!(resolve.mirror_conf_files().len(), 1);
    assert!(resolve.resolution_params().use_system_os_info());
    assert!(resolve.resolution_params().use_system_jdk_version());
    let init_res = resolve.inputs();
    assert_eq!(init_res.os_info(), &system_os_info());
    assert_eq!(init_res.jdk_version(), Some(&Version::new("17.0.5")));

    let res = resolve
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .expect("Resolve::from_env() should use env mirror and system OS/JDK")
        .into_resolution();
    let mut mods: Vec<String> = res.dependencies().iter().map(|d| d.module.repr()).collect();
    mods.sort();
    assert_eq!(
        mods,
        vec![
            "com.example:app",
            "com.example:jdk-only-dep",
            "com.example:os-only-dep",
        ]
    );

    // Versions::from_env() reads env repos, mirrors, and cache.
    let versions = Versions::from_env();
    assert_eq!(versions.cache().location(), env_cache_dir.as_path());
    assert_eq!(versions.mirror_conf_files().len(), 1);
    let vers = versions
        .with_module(mod_("com.example:app"))
        .run()
        .await
        .expect("Versions::from_env() should use env mirror")
        .versions()
        .unwrap();
    assert_eq!(
        vers.available
            .iter()
            .map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["1.0.0", "1.1.0"]
    );

    // Fetch::from_env() shares FileCache::from_env() across resolve and artifacts and applies env defaults.
    let fresh_cache_dir = tmp.path().join("fetch-env-cache");
    let _env_fetch = EnvGuard::set(&[
        ("COURSIER_CACHE", Some(fresh_cache_dir.to_str().unwrap())),
        ("COURSIER_REPOSITORIES", Some(&repo_url)),
        ("COURSIER_MIRRORS", None),
        ("COURSIER_CONFIG_DIR", Some(tmp.path().to_str().unwrap())),
    ]);
    let fetch = Fetch::from_env();
    assert_eq!(
        fetch.resolve_builder().cache().location(),
        fresh_cache_dir.as_path()
    );
    assert_eq!(
        fetch.artifacts_builder().cache().location(),
        fresh_cache_dir.as_path()
    );
    assert_eq!(
        fetch.artifacts_builder().cache().cache_policies(),
        CachePolicy::default_policies().as_slice()
    );
    assert_eq!(
        fetch.repositories()[0].as_maven().unwrap().root_url(),
        repo_url
    );
    assert!(fetch.resolution_params().use_system_os_info());
    assert!(fetch.resolution_params().use_system_jdk_version());

    let files = fetch
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .expect("Fetch::from_env() should resolve and download via env defaults")
        .into_files();
    assert_eq!(files.len(), 3);
    assert!(files.iter().all(|p| p.starts_with(&fresh_cache_dir)));

    // CoursierEnv::from_env() / ::from_process() helpers build working Resolve / Versions / Fetch and apply_to_*.
    let env_adapter = CoursierEnv::from_env();
    assert!(env_adapter.warnings().is_empty());
    assert_eq!(
        CoursierEnv::from_process().file_cache().location(),
        env_adapter.file_cache().location()
    );
    assert_eq!(
        env_adapter.file_cache().location(),
        fresh_cache_dir.as_path()
    );
    let env_res = env_adapter
        .resolve()
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_resolution();
    assert_eq!(env_res.dependencies().len(), 3);
    let env_vers = env_adapter
        .versions()
        .with_module(mod_("com.example:app"))
        .run()
        .await
        .unwrap()
        .versions()
        .unwrap();
    assert_eq!(env_vers.available.len(), 2);
    let env_files = env_adapter
        .fetch()
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(env_files.len(), 3);

    let custom_cache = FileCache::with_location(tmp.path().join("custom-applied-cache"));
    let applied_fetch = env_adapter.apply_to_fetch(Fetch::with_cache(custom_cache.clone()));
    let applied_files = applied_fetch
        .add_dependencies([dep_("com.example:app:1.0.0")])
        .run()
        .await
        .unwrap()
        .into_files();
    assert_eq!(applied_files.len(), 3);
    assert!(
        applied_files
            .iter()
            .all(|p| p.starts_with(custom_cache.location()))
    );
    let applied_vers = env_adapter
        .apply_to_versions(Versions::with_cache(custom_cache.clone()))
        .with_module(mod_("com.example:app"))
        .run()
        .await
        .unwrap()
        .versions()
        .unwrap();
    assert_eq!(applied_vers.available.len(), 2);

    // apply_to_resolve / apply_to_fetch preserve explicit os_info/jdk_version and don't duplicate mirror files.
    let explicit_jdk = Version::new("21.0.1");
    let explicit_os = rustier::os_info_for("windows", "x86_64");
    let preconfigured = Resolve::from_env()
        .with_new_cache(custom_cache)
        .map_resolution_params(|p| {
            p.with_os_info(explicit_os.clone())
                .with_jdk_version(explicit_jdk.clone())
        });
    let preserved = env_adapter.apply_to_resolve(preconfigured);
    assert_eq!(preserved.resolution_params().os_info(), Some(&explicit_os));
    assert_eq!(
        preserved.resolution_params().jdk_version(),
        Some(&explicit_jdk)
    );
    assert_eq!(
        preserved.mirror_conf_files().len(),
        env_adapter.mirror_conf_files().len()
    );
}

#[test]
fn subprocess_with_cache_has_zero_stderr_under_hostile_env() {
    let exe = env::current_exe().expect("current test binary");
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("hostile-config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let mirror_file = config_dir.join("mirror.properties");
    std::fs::write(&mirror_file, "broken.to=https://invalid.example\n").unwrap();
    std::fs::write(config_dir.join("credentials.properties"), "not-valid").unwrap();

    let run_child = |mode: &str| {
        Command::new(&exe)
            .args(["--exact", "subprocess_env_isolation_child", "--nocapture"])
            .env("RUSTIER_ENV_ISOLATION_CHILD", mode)
            .env("COURSIER_REPOSITORIES", "not valid repo ::: [[[")
            .env("COURSIER_MIRRORS", &mirror_file)
            .env("COURSIER_EXTRA_MIRRORS", &mirror_file)
            .env("COURSIER_CONFIG_DIR", &config_dir)
            .env("COURSIER_CACHE", tmp.path().join("hostile-cache"))
            .env("COURSIER_MODE", "offline")
            .env("COURSIER_TTL", "bad-ttl")
            .env("COURSIER_CHECKSUMS", "SHA-512")
            .env("COURSIER_CREDENTIALS", "invalid-creds")
            .env("COURSIER_JDK_VERSION", "17.0.5")
            .env("JAVA_VERSION", "17.0.5")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("http_proxy", "http://127.0.0.1:9")
            .env("https_proxy", "http://127.0.0.1:9")
            .env("CI", "1")
            .output()
            .expect("spawn subprocess")
    };

    // 1. with_location + with_cache must succeed with completely empty stderr.
    let isolated_out = run_child("isolated");
    let isolated_stderr = String::from_utf8_lossy(&isolated_out.stderr);
    let isolated_stdout = String::from_utf8_lossy(&isolated_out.stdout);
    assert!(
        isolated_out.status.success(),
        "isolated child failed:\nstdout:\n{isolated_stdout}\nstderr:\n{isolated_stderr}"
    );
    assert!(
        isolated_stderr.is_empty(),
        "expected zero stderr under with_location + with_cache, got:\n{isolated_stderr}"
    );

    // 2. CoursierEnv::from_env() under the same malformed env captures warnings without stderr.
    let env_out = run_child("coursier_env_silent");
    let env_stderr = String::from_utf8_lossy(&env_out.stderr);
    assert!(env_out.status.success());
    assert!(
        env_stderr.is_empty(),
        "expected CoursierEnv::from_env() to emit zero stderr, got:\n{env_stderr}"
    );

    // 3. ::from_env() builders under the same malformed env also emit zero stderr
    // and silently fall back to Maven Central (callers wanting warnings use CoursierEnv::from_env()).
    let new_out = run_child("new_silent_fallback");
    let new_stderr = String::from_utf8_lossy(&new_out.stderr);
    assert!(new_out.status.success());
    assert!(
        new_stderr.is_empty(),
        "expected Resolve::from_env() to emit zero stderr on malformed COURSIER_REPOSITORIES, got stderr:\n{new_stderr}"
    );
}

#[tokio::test]
async fn subprocess_env_isolation_child() {
    let Some(mode) = env::var_os("RUSTIER_ENV_ISOLATION_CHILD") else {
        return;
    };

    if mode == "isolated" {
        let server = TestHttpServer::start(build_repo_routes());
        let repo_url = format!("{}/maven", server.base_url);
        let repo: Arc<dyn Repository> = Arc::new(MavenRepository::new(&repo_url));
        let tmp = tempfile::tempdir().unwrap();
        let cache = FileCache::with_location(tmp.path().join("cache"));

        let res = Resolve::with_cache(cache.clone())
            .with_repositories(vec![Arc::clone(&repo)])
            .add_dependencies([dep_("com.example:app:1.0.0")])
            .run()
            .await
            .unwrap()
            .into_resolution();
        assert_eq!(res.dependencies().len(), 1);

        let vers = Versions::with_cache(cache.clone())
            .with_repositories(vec![Arc::clone(&repo)])
            .with_module(mod_("com.example:app"))
            .run()
            .await
            .unwrap()
            .versions()
            .unwrap();
        assert_eq!(vers.available.len(), 2);

        let files = Fetch::with_cache(cache)
            .with_repositories(vec![repo])
            .add_dependencies([dep_("com.example:app:1.0.0")])
            .run()
            .await
            .unwrap()
            .into_files();
        assert_eq!(files.len(), 1);
    } else if mode == "coursier_env_silent" {
        let env = CoursierEnv::from_env();
        assert_eq!(env.warnings().len(), 1);
        assert!(env.warnings()[0].contains("COURSIER_REPOSITORIES"));
    } else if mode == "new_silent_fallback" {
        let resolve = Resolve::from_env();
        assert_eq!(
            resolve.repositories().len(),
            repositories::hard_coded_default_repositories().len()
        );
        assert_eq!(
            resolve.repositories()[0].as_maven().unwrap().root_url(),
            repositories::central().root_url()
        );
        assert!(rustier::default_mirrors().is_empty());
    } else {
        panic!("unexpected RUSTIER_ENV_ISOLATION_CHILD mode: {mode:?}");
    }
}
