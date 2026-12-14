mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustier_core::maven::{MAVEN_CENTRAL_URL, MavenRepository};
use rustier_core::parse::parse_dependency;
use rustier_core::versions_lib::{Version, VersionConstraint};
use rustier_core::{
    ActivationOs, Artifact, ArtifactFetch, BoxFuture, Classifier, Configuration, Conflict,
    Dependency, DependencyMapFn, Module, ModuleName, Organization, Publication, Repository,
    RepositoryError, Resolution, ResolutionInputs, ResolutionProcess, Type, override_full_suffix,
    override_scala_module,
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn mock_escape(input: &str) -> String {
    const UNSAFE: &str = " %$&+,:;=?@<>#";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b > 128 || UNSAFE.as_bytes().contains(&b) {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

fn url_as_path(url: &str) -> Result<String, String> {
    let (protocol, remaining) = url
        .split_once(':')
        .ok_or_else(|| format!("No protocol found in URL {url}"))?;
    let remaining0 = if let Some(s) = remaining.strip_prefix("///") {
        s
    } else if let Some(s) = remaining.strip_prefix('/') {
        s
    } else {
        return Err(format!("URL {url} doesn't contain an absolute path"));
    };
    let remaining1 = if remaining0.ends_with('/') {
        format!("{remaining0}.directory")
    } else {
        remaining0.to_owned()
    };
    let trimmed = remaining1.trim_start_matches('/');
    Ok(mock_escape(&format!("{protocol}/{trimmed}")))
}

struct MockFixtureFetch {
    base: PathBuf,
    base_changing: PathBuf,
}

impl MockFixtureFetch {
    fn new() -> Self {
        let base = workspace_root().join("tests/fixtures/metadata");
        let base_changing = base.join("changing");
        assert!(
            base.is_dir(),
            "Missing metadata fixtures at {}; run ./scripts/fetch-test-fixtures.sh",
            base.display()
        );
        Self {
            base,
            base_changing,
        }
    }
}

impl ArtifactFetch for MockFixtureFetch {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        let res = (|| {
            let url = artifact
                .url
                .strip_suffix("/.links")
                .unwrap_or(&artifact.url);
            let rel = url_as_path(url).map_err(RepositoryError::Other)?;
            let dir = if artifact.changing {
                &self.base_changing
            } else {
                &self.base
            };
            let path = dir.join(&rel);
            std::fs::read_to_string(&path)
                .map_err(|_| RepositoryError::NotFound(format!("Not found: {}", path.display())))
        })();
        Box::pin(std::future::ready(res))
    }
}

fn mod_(s: &str) -> Module {
    let parts: Vec<&str> = s.split(':').collect();
    assert_eq!(parts.len(), 2, "invalid module: {s}");
    Module::new(Organization::new(parts[0]), ModuleName::new(parts[1]))
}

fn dep_(s: &str) -> Dependency {
    parse_dependency(s, "").unwrap_or_else(|e| panic!("invalid dep {s}: {e}"))
}

fn vc(s: &str) -> VersionConstraint {
    VersionConstraint::new(s)
}

#[derive(Default)]
struct ResolveOpts {
    extra_repos: Vec<Arc<dyn Repository>>,
    profiles: Option<BTreeSet<String>>,
    map_dependencies: Option<DependencyMapFn>,
    force_versions: HashMap<Module, VersionConstraint>,
    force_dep_mgmt_versions: bool,
    ignore_optional_from_dep_mgmt: bool,
}

fn resolve_with_opts(deps: Vec<Dependency>, opts: &ResolveOpts) -> Resolution {
    let mut repos: Vec<Arc<dyn Repository>> = opts.extra_repos.clone();
    repos.push(Arc::new(MavenRepository::central()));

    let fetcher = MockFixtureFetch::new();

    let user_activations = opts.profiles.as_ref().map(|profiles| {
        profiles
            .iter()
            .map(|p| {
                if let Some(neg) = p.strip_prefix('!') {
                    (neg.to_owned(), false)
                } else {
                    (p.clone(), true)
                }
            })
            .collect::<BTreeMap<String, bool>>()
    });

    let res = ResolutionInputs::new()
        .with_root_dependencies(deps)
        .with_user_activations(user_activations)
        .with_map_dependencies(opts.map_dependencies.clone())
        .with_force_versions(opts.force_versions.clone())
        .with_force_dep_mgmt_versions(opts.force_dep_mgmt_versions)
        .with_ignore_optional_from_dep_mgmt(opts.ignore_optional_from_dep_mgmt)
        .with_os_info(ActivationOs::empty());

    let done = ResolutionProcess::new(res).run_sync(
        |batch| {
            common::block_on_ready(ResolutionProcess::fetch_from_repositories(
                &repos, &fetcher, batch,
            ))
        },
        rustier_core::DEFAULT_MAX_ITERATIONS,
    );

    assert!(
        done.errors().is_empty(),
        "Unexpected resolution errors: {:?}",
        done.errors()
    );
    assert!(
        done.conflicts().is_empty(),
        "Unexpected resolution conflicts: {:?}",
        done.conflicts()
    );
    assert!(done.is_done(), "Resolution did not reach fixpoint");
    done
}

fn snapshot_path(
    module: &Module,
    version: &VersionConstraint,
    config: &Configuration,
    ignore_optional_from_dep_mgmt: bool,
) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/resolutions")
        .join(module.organization.as_str())
        .join(module.name.as_str());

    if !module.attributes.is_empty() {
        let attr_part: String = module
            .attributes
            .iter()
            .map(|(k, v)| format!("{k}_{v}"))
            .collect::<Vec<_>>()
            .join("_");
        path = path.join(attr_part);
    }

    let mut file_name = version.as_str().to_owned();
    if ignore_optional_from_dep_mgmt {
        file_name.push_str("_ignore-optional-from-dep-mgmt");
    }
    if !config.is_empty() {
        file_name.push('_');
        file_name.push_str(&config.as_str().replace(['(', ')'], "_"));
    }
    path.join(file_name)
}

fn resolution_check_with_opts(
    module: Module,
    version: &str,
    configuration: Configuration,
    opts: ResolveOpts,
) -> Resolution {
    let ver_c = vc(version);
    let mut dep = Dependency::new(module.clone(), ver_c.clone());
    dep.configuration = configuration.clone();

    let res = resolve_with_opts(vec![dep], &opts);

    let mut actual_lines = Vec::new();
    let mut seen = HashSet::new();
    for d in res.ordered_dependencies(false) {
        let ver_str = res
            .project_cache()
            .get(&d.module_version_constraint())
            .map(|(_, p)| p.actual_version_or_version().as_str())
            .unwrap_or_else(|| d.version_constraint.as_str());
        let line = format!(
            "{}:{}:{}:{}",
            d.module.organization.as_str(),
            d.module.name_with_attributes(),
            ver_str,
            d.configuration.as_str()
        );
        if seen.insert(line.clone()) {
            actual_lines.push(line);
        }
    }

    let snap = snapshot_path(
        &module,
        &ver_c,
        &configuration,
        opts.ignore_optional_from_dep_mgmt,
    );
    let expected_raw = std::fs::read_to_string(&snap)
        .unwrap_or_else(|e| panic!("Failed to read snapshot {}: {e}", snap.display()));
    let expected_lines: Vec<String> = expected_raw.lines().map(ToOwned::to_owned).collect();

    if actual_lines != expected_lines {
        let max_len = actual_lines.len().max(expected_lines.len());
        let mut diff_msg = format!(
            "Snapshot mismatch for {} (actual {} lines vs expected {} lines):\n",
            snap.display(),
            actual_lines.len(),
            expected_lines.len()
        );
        let mut shown = 0;
        for i in 0..max_len {
            let a = actual_lines
                .get(i)
                .map(String::as_str)
                .unwrap_or("<missing>");
            let e = expected_lines
                .get(i)
                .map(String::as_str)
                .unwrap_or("<missing>");
            if a != e {
                diff_msg.push_str(&format!(
                    "  line {}:\n    expected: {e}\n    actual:   {a}\n",
                    i + 1
                ));
                shown += 1;
                if shown >= 15 {
                    diff_msg.push_str("  ... (more differences)\n");
                    break;
                }
            }
        }
        panic!("{diff_msg}");
    }

    res
}

fn resolution_check(module: &str, version: &str) -> Resolution {
    resolution_check_with_opts(
        mod_(module),
        version,
        Configuration::empty(),
        ResolveOpts::default(),
    )
}

fn with_detailed_artifacts(
    deps: Vec<Dependency>,
    opts: ResolveOpts,
    classifier_opt: Option<Vec<Classifier>>,
) -> Vec<(Type, Classifier, Artifact)> {
    let res = resolve_with_opts(deps, &opts);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, pub0, art) in res.dependency_artifacts(classifier_opt.as_deref(), true) {
        let item = (pub0.ty, pub0.classifier, art);
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

fn with_artifacts(
    module: &str,
    version: &str,
    ty: Type,
    classifier: Classifier,
    transitive: bool,
    extra_repos: Vec<Arc<dyn Repository>>,
    classifier_opt: Option<Vec<Classifier>>,
) -> Vec<Artifact> {
    let dep = Dependency::new(mod_(module), vc(version))
        .with_transitive(transitive)
        .with_attributes(ty, classifier);
    let opts = ResolveOpts {
        extra_repos,
        ..ResolveOpts::default()
    };
    with_detailed_artifacts(vec![dep], opts, classifier_opt)
        .into_iter()
        .map(|(_, _, a)| a)
        .collect()
}

fn ensure_has_artifact_with_extension(
    module: &str,
    version: &str,
    ext: &str,
    ty: Type,
    classifier: Classifier,
    extra_repos: Vec<Arc<dyn Repository>>,
) {
    let artifacts = with_artifacts(module, version, ty, classifier, false, extra_repos, None);
    let suffix = format!(".{ext}");
    assert!(
        artifacts.iter().any(|a| a.url.ends_with(&suffix)),
        "Expected artifact ending with {suffix}, got: {:#?}",
        artifacts.iter().map(|a| &a.url).collect::<Vec<_>>()
    );
}

fn mvn_repo(url: &str) -> Arc<dyn Repository> {
    Arc::new(MavenRepository::new(url))
}

#[test]
fn logback() {
    let dep = dep_("ch.qos.logback:logback-classic:1.1.3");
    let res = resolve_with_opts(vec![dep.clone()], &ResolveOpts::default())
        .clear_caches()
        .clear_dependency_overrides();

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("ch.qos.logback:logback-core:1.1.3").with_default_configuration(),
                dep_("org.slf4j:slf4j-api:1.7.7").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn asm() {
    let dep = dep_("org.ow2.asm:asm-commons:5.0.2");
    let res = resolve_with_opts(vec![dep.clone()], &ResolveOpts::default())
        .clear_caches()
        .clear_dependency_overrides();

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies(
            [
                dep.with_default_configuration(),
                dep_("org.ow2.asm:asm-tree:5.0.2").with_default_configuration(),
                dep_("org.ow2.asm:asm:5.0.2").with_default_configuration(),
            ]
            .into(),
        );
    assert_eq!(res, expected);
}

#[test]
fn joda_version_interval() {
    let dep = dep_("joda-time:joda-time:[2.2,2.8]");
    let res0 = resolve_with_opts(vec![dep.clone()], &ResolveOpts::default());
    let proj = &res0
        .project_cache()
        .get(&dep.module_version_constraint())
        .expect("project cached")
        .1;
    assert_eq!(proj.version.as_str(), "2.8");

    let expected = ResolutionInputs::new()
        .with_root_dependencies(vec![dep.clone()])
        .with_dependencies([dep.with_default_configuration()].into());
    assert_eq!(res0.clear_caches(), expected);
}

#[test]
fn spark() {
    resolution_check_with_opts(
        mod_("org.apache.spark:spark-core_2.11"),
        "1.3.1",
        Configuration::empty(),
        ResolveOpts {
            profiles: Some(
                ["hadoop-2.2", "!scala-2.10", "scala-2.11"]
                    .into_iter()
                    .map(ToOwned::to_owned)
                    .collect(),
            ),
            force_dep_mgmt_versions: true,
            ..ResolveOpts::default()
        },
    );

    resolution_check_with_opts(
        mod_("org.apache.spark:spark-core_2.10"),
        "2.1.1",
        Configuration::empty(),
        ResolveOpts {
            profiles: Some(
                ["hadoop-2.6", "scala-2.10", "!scala-2.11"]
                    .into_iter()
                    .map(ToOwned::to_owned)
                    .collect(),
            ),
            force_dep_mgmt_versions: true,
            ..ResolveOpts::default()
        },
    );
}

#[test]
fn argonaut_shapeless() {
    resolution_check(
        "com.github.alexarchambault:argonaut-shapeless_6.1_2.11",
        "0.2.0",
    );
}

#[test]
fn snapshot_metadata() {
    let sonatype = mvn_repo("https://oss.sonatype.org/content/repositories/public/");
    resolution_check_with_opts(
        mod_("com.github.fommil:java-logging"),
        "1.2-SNAPSHOT",
        Configuration::runtime(),
        ResolveOpts {
            extra_repos: vec![Arc::clone(&sonatype)],
            ..ResolveOpts::default()
        },
    );
    ensure_has_artifact_with_extension(
        "com.github.fommil:java-logging",
        "1.2-SNAPSHOT",
        "jar",
        Type::jar(),
        Classifier::empty(),
        vec![sonatype],
    );

    resolution_check_with_opts(
        mod_("org.jitsi:jitsi-videobridge"),
        "1.0-SNAPSHOT",
        Configuration::empty(),
        ResolveOpts {
            extra_repos: vec![
                mvn_repo("https://github.com/jitsi/jitsi-maven-repository/raw/master/releases"),
                mvn_repo("https://github.com/jitsi/jitsi-maven-repository/raw/master/snapshots"),
                mvn_repo("https://jitpack.io"),
            ],
            force_versions: [(mod_("commons-codec:commons-codec"), vc("1.6"))]
                .into_iter()
                .collect(),
            ..ResolveOpts::default()
        },
    );
}

#[test]
fn version_property() {
    resolution_check("org.bytedeco.javacpp-presets:opencv", "3.0.0-1.1");
}

#[test]
fn parent_project_properties() {
    resolution_check("com.github.fommil.netlib:all", "1.1.2");
}

#[test]
fn project_properties() {
    resolution_check("org.glassfish.jersey.core:jersey-client", "2.19");
}

#[test]
fn parent_dependency_management_properties() {
    resolution_check("com.nativelibs4java:jnaerator-runtime", "0.12");
}

#[test]
fn property_substitution() {
    resolution_check("org.drools:drools-compiler", "7.0.0.Final");
}

#[test]
fn artifact_id_properties() {
    resolution_check("cc.factorie:factorie_2.11", "1.2");
}

#[test]
fn version_interval() {
    resolution_check("org.webjars.bower:malihu-custom-scrollbar-plugin", "3.1.5");
}

#[test]
fn latest_revision() {
    resolution_check("com.chuusai:shapeless_2.11", "[2.2.0,2.3-a1)");
    resolution_check("com.chuusai:shapeless_2.11", "2.2.+");
    resolution_check("com.googlecode.libphonenumber:libphonenumber", "[7.0,7.1)");
    resolution_check("com.googlecode.libphonenumber:libphonenumber", "7.0.+");
}

#[test]
fn version_from_dependency() {
    let mod_s = "org.apache.ws.commons:XmlSchema";
    let version = "1.1";
    resolution_check(mod_s, version);
    let artifacts = with_artifacts(
        mod_s,
        version,
        Type::jar(),
        Classifier::empty(),
        false,
        Vec::new(),
        None,
    );
    let expected_url =
        format!("{MAVEN_CENTRAL_URL}/org/apache/ws/commons/XmlSchema/1.1/XmlSchema-1.1.jar");
    assert!(artifacts.iter().any(|a| a.url == expected_url));
}

#[test]
fn fixed_version_dependency() {
    resolution_check("io.grpc:grpc-netty", "0.14.1");
}

#[test]
fn maven_scopes() {
    resolution_check_with_opts(
        mod_("com.android.tools:sdklib"),
        "24.5.0",
        Configuration::compile(),
        ResolveOpts::default(),
    );
    resolution_check_with_opts(
        mod_("com.android.tools:sdklib"),
        "24.5.0",
        Configuration::runtime(),
        ResolveOpts::default(),
    );
}

#[test]
fn optional_scope() {
    let intransitive_compiler = |cfg: Configuration| {
        let mut d = dep_("org.scala-lang:scala-compiler:2.11.8")
            .with_configuration(cfg)
            .with_attributes(Type::jar(), Classifier::empty());
        d.transitive = false;
        d
    };
    let artifacts = with_detailed_artifacts(
        vec![
            intransitive_compiler(Configuration::default_conf()),
            intransitive_compiler(Configuration::optional()),
        ],
        ResolveOpts::default(),
        None,
    );
    assert_eq!(
        artifacts.len(),
        1,
        "Expected one JAR, got: {:?}",
        artifacts.iter().map(|(_, _, a)| &a.url).collect::<Vec<_>>()
    );
}

#[test]
fn packaging() {
    ensure_has_artifact_with_extension(
        "com.yandex.android:speechkit",
        "2.5.0",
        "aar",
        Type::aar(),
        Classifier::empty(),
        Vec::new(),
    );
    ensure_has_artifact_with_extension(
        "com.yandex.android:speechkit",
        "2.5.0",
        "aar",
        Type::empty(),
        Classifier::empty(),
        Vec::new(),
    );
    ensure_has_artifact_with_extension(
        "com.google.guava:guava",
        "17.0",
        "jar",
        Type::empty(),
        Classifier::empty(),
        Vec::new(),
    );
    ensure_has_artifact_with_extension(
        "com.google.guava:guava",
        "17.0",
        "jar",
        Type::jar(),
        Classifier::empty(),
        Vec::new(),
    );
    ensure_has_artifact_with_extension(
        "org.bytedeco:javacpp",
        "1.1",
        "jar",
        Type::maven_plugin(),
        Classifier::empty(),
        Vec::new(),
    );
    ensure_has_artifact_with_extension(
        "org.ferris:ferris-journal-ejb",
        "0.0.2",
        "jar",
        Type::new("ejb"),
        Classifier::empty(),
        Vec::new(),
    );
}

#[test]
fn classifier() {
    let filenames = |deps: Vec<Dependency>| -> HashSet<String> {
        let res = resolve_with_opts(deps, &ResolveOpts::default());
        res.artifacts_default()
            .into_iter()
            .map(|a| a.url.rsplit('/').next().unwrap_or("").to_owned())
            .collect()
    };

    let f_vanilla = filenames(vec![dep_("org.apache.avro:avro:1.8.1")]);
    assert!(f_vanilla.contains("avro-1.8.1.jar"));
    assert!(!f_vanilla.contains("avro-1.8.1-tests.jar"));

    let f_tests = filenames(vec![
        dep_("org.apache.avro:avro:1.8.1").with_attributes(Type::empty(), Classifier::tests()),
    ]);
    assert!(!f_tests.contains("avro-1.8.1.jar"));
    assert!(f_tests.contains("avro-1.8.1-tests.jar"));

    let f_mixed = filenames(vec![
        dep_("org.apache.avro:avro:1.8.1"),
        dep_("org.apache.avro:avro:1.8.1").with_attributes(Type::empty(), Classifier::tests()),
    ]);
    assert!(f_mixed.contains("avro-1.8.1.jar"));
    assert!(f_mixed.contains("avro-1.8.1-tests.jar"));
}

#[test]
fn artifacts_uniqueness_and_test_jar_type() {
    // uniqueness
    {
        let res = resolve_with_opts(
            vec![
                dep_("org.scala-lang:scala-compiler:2.11.8"),
                dep_("org.scala-js:scalajs-compiler_2.11.8:0.6.8"),
            ],
            &ResolveOpts::default(),
        );
        let artifacts = res.artifacts_default();
        let unique: HashSet<&Artifact> = artifacts.iter().collect();
        assert_eq!(artifacts.len(), unique.len());
    }

    // testJarType
    {
        let res = resolve_with_opts(
            vec![dep_(
                "org.apache.hadoop:hadoop-yarn-server-resourcemanager:2.7.1",
            )],
            &ResolveOpts::default(),
        );
        let zookeeper_tests: Vec<(Publication, Artifact)> = res
            .dependency_artifacts(None, true)
            .into_iter()
            .filter(|(dep, pub0, _)| {
                dep.module == mod_("org.apache.zookeeper:zookeeper") && pub0.ty == Type::test_jar()
            })
            .map(|(_, p, a)| (p, a))
            .collect();
        assert_eq!(zookeeper_tests.len(), 1);
        let (pub0, artifact) = &zookeeper_tests[0];
        assert_eq!(pub0.ty, Type::test_jar());
        assert_eq!(pub0.classifier, Classifier::tests());
        assert!(artifact.url.ends_with("-tests.jar"));
    }
}

#[test]
fn ignore_utf8_bom() {
    resolution_check("dk.brics.automaton:automaton", "1.11-8");
}

#[test]
fn ignore_whitespaces() {
    resolution_check("org.jboss.resteasy:resteasy-jaxrs", "3.0.9.Final");
}

#[test]
fn nd4j_native() {
    resolution_check("org.nd4j:nd4j-native", "0.5.0");
}

#[test]
fn scala_compiler_jline() {
    resolution_check("org.scala-lang:scala-compiler", "2.11.8");
    resolution_check_with_opts(
        mod_("org.scala-lang:scala-compiler"),
        "2.11.8",
        Configuration::optional(),
        ResolveOpts::default(),
    );
}

#[test]
fn deeplearning4j() {
    resolution_check("org.deeplearning4j:deeplearning4j-core", "0.8.0");
}

#[test]
fn tar_gz_zip_artifacts() {
    let mod_s = "org.apache.maven:apache-maven";
    let version = "3.3.9";
    resolution_check(mod_s, version);
    resolution_check_with_opts(
        mod_(mod_s),
        version,
        Configuration::empty(),
        ResolveOpts {
            ignore_optional_from_dep_mgmt: true,
            ..ResolveOpts::default()
        },
    );

    let main_tar_gz = format!(
        "{MAVEN_CENTRAL_URL}/org/apache/maven/apache-maven/3.3.9/apache-maven-3.3.9-bin.tar.gz"
    );
    let main_zip = format!(
        "{MAVEN_CENTRAL_URL}/org/apache/maven/apache-maven/3.3.9/apache-maven-3.3.9-bin.zip"
    );

    let tgz1 = with_artifacts(
        mod_s,
        version,
        Type::new("tar.gz"),
        Classifier::new("bin"),
        true,
        Vec::new(),
        None,
    );
    assert!(tgz1.iter().any(|a| a.url == main_tar_gz));

    let tgz2 = with_artifacts(
        mod_s,
        version,
        Type::new("tar.gz"),
        Classifier::new("bin"),
        true,
        Vec::new(),
        Some(vec![Classifier::new("bin")]),
    );
    assert!(tgz2.iter().any(|a| a.url == main_tar_gz));

    let zip1 = with_artifacts(
        mod_s,
        version,
        Type::new("zip"),
        Classifier::new("bin"),
        true,
        Vec::new(),
        None,
    );
    assert!(zip1.iter().any(|a| a.url == main_zip));

    let zip2 = with_artifacts(
        mod_s,
        version,
        Type::new("zip"),
        Classifier::new("bin"),
        true,
        Vec::new(),
        Some(vec![Classifier::new("bin")]),
    );
    assert!(zip2.iter().any(|a| a.url == main_zip));
}

#[test]
fn group_id_version_properties() {
    resolution_check("org.apache.directory.shared:shared-ldap", "0.9.19");
}

#[test]
fn relocation() {
    resolution_check("bouncycastle:bctsp-jdk14", "138");

    resolution_check("org.apache.commons:commons-io", "1.3.2");
    let expected_url =
        format!("{MAVEN_CENTRAL_URL}/commons-io/commons-io/1.3.2/commons-io-1.3.2.jar");
    let artifacts = with_artifacts(
        "org.apache.commons:commons-io",
        "1.3.2",
        Type::jar(),
        Classifier::empty(),
        true,
        Vec::new(),
        None,
    );
    assert!(artifacts.iter().any(|a| a.url == expected_url));
}

#[test]
fn entities_odash() {
    resolution_check("org.codehaus.plexus:plexus", "1.0.4");
}

#[test]
fn parent_version_in_pom() {
    resolution_check("io.swagger.parser.v3:swagger-parser-v3", "2.0.1");
}

#[test]
fn parent_before_imports() {
    resolution_check_with_opts(
        mod_("org.kie:kie-api"),
        "6.5.0.Final",
        Configuration::empty(),
        ResolveOpts {
            extra_repos: vec![mvn_repo(
                "https://repository.jboss.org/nexus/content/repositories/public",
            )],
            ..ResolveOpts::default()
        },
    );
}

#[test]
fn signatures_of_signatures() {
    let mod_s = "org.yaml:snakeyaml";
    let ver = "1.17";
    resolution_check(mod_s, ver);

    let bundle_arts = with_detailed_artifacts(
        vec![
            Dependency::new(mod_(mod_s), vc(ver))
                .with_attributes(Type::bundle(), Classifier::empty()),
        ],
        ResolveOpts::default(),
        None,
    );
    let jars: Vec<_> = bundle_arts
        .into_iter()
        .filter(|(ty, _, _)| *ty == Type::bundle() || *ty == Type::jar())
        .map(|(_, _, a)| a)
        .collect();
    assert!(!jars.is_empty());
    for a in &jars {
        assert!(a.checksum_urls.contains_key("SHA-1"));
        assert!(a.checksum_urls.contains_key("MD5"));
        assert!(a.extra.contains_key("sig"));
        assert!(a.extra["sig"].checksum_urls.contains_key("SHA-1"));
    }

    let pom_arts = with_detailed_artifacts(
        vec![
            Dependency::new(mod_(mod_s), vc(ver)).with_attributes(Type::pom(), Classifier::empty()),
        ],
        ResolveOpts::default(),
        None,
    );
    let poms: Vec<_> = pom_arts
        .into_iter()
        .filter(|(ty, _, _)| *ty == Type::pom())
        .map(|(_, _, a)| a)
        .collect();
    assert!(!poms.is_empty());
    for a in &poms {
        assert!(a.checksum_urls.contains_key("SHA-1"));
        assert!(a.checksum_urls.contains_key("MD5"));
        assert!(a.extra.contains_key("sig"));
    }
}

#[test]
fn multi_version_ranges() {
    resolution_check("org.webjars.bower:dgrid", "1.0.0");
}

#[test]
fn dependency_management_scope_overriding() {
    resolution_check("org.apache.tika:tika-app", "1.13");
}

#[test]
fn optional_artifacts() {
    let mod_s = "io.monix:monix_2.12";
    let ver = "2.3.0";
    resolution_check(mod_s, ver);

    let main_url = format!("{MAVEN_CENTRAL_URL}/io/monix/monix_2.12/2.3.0/monix_2.12-2.3.0.jar");
    let arts = with_artifacts(
        mod_s,
        ver,
        Type::empty(),
        Classifier::empty(),
        false,
        Vec::new(),
        None,
    );
    let main_art = arts
        .iter()
        .find(|a| a.url == main_url)
        .expect("main jar present");
    assert!(main_art.optional);

    let scalatags_arts = with_artifacts(
        "com.lihaoyi:scalatags_2.12",
        "0.6.2",
        Type::empty(),
        Classifier::empty(),
        true,
        Vec::new(),
        None,
    );
    let urls: HashSet<String> = scalatags_arts.into_iter().map(|a| a.url).collect();
    for expected in [
        format!("{MAVEN_CENTRAL_URL}/org/scala-lang/scala-library/2.12.0/scala-library-2.12.0.jar"),
        format!("{MAVEN_CENTRAL_URL}/com/lihaoyi/sourcecode_2.12/0.1.3/sourcecode_2.12-0.1.3.jar"),
        format!("{MAVEN_CENTRAL_URL}/com/lihaoyi/scalatags_2.12/0.6.2/scalatags_2.12-0.6.2.jar"),
    ] {
        assert!(urls.contains(&expected), "Missing {expected}");
    }
}

#[test]
fn packaging_tpe() {
    let google = mvn_repo("https://maven.google.com");
    resolution_check_with_opts(
        mod_("android.arch.lifecycle:extensions"),
        "1.0.0-alpha3",
        Configuration::empty(),
        ResolveOpts {
            extra_repos: vec![Arc::clone(&google)],
            ..ResolveOpts::default()
        },
    );

    let arts = with_artifacts(
        "android.arch.lifecycle:extensions",
        "1.0.0-alpha3",
        Type::aar(),
        Classifier::empty(),
        true,
        vec![google],
        None,
    );
    let urls: HashSet<String> = arts.into_iter().map(|a| a.url).collect();
    for expected in [
        "https://maven.google.com/com/android/support/support-fragment/25.3.1/support-fragment-25.3.1.aar",
        "https://maven.google.com/android/arch/core/core/1.0.0-alpha3/core-1.0.0-alpha3.aar",
        "https://maven.google.com/android/arch/lifecycle/runtime/1.0.0-alpha3/runtime-1.0.0-alpha3.aar",
        "https://maven.google.com/android/arch/lifecycle/extensions/1.0.0-alpha3/extensions-1.0.0-alpha3.aar",
        "https://maven.google.com/com/android/support/support-compat/25.3.1/support-compat-25.3.1.aar",
        "https://maven.google.com/com/android/support/support-media-compat/25.3.1/support-media-compat-25.3.1.aar",
        "https://maven.google.com/com/android/support/support-core-ui/25.3.1/support-core-ui-25.3.1.aar",
        "https://maven.google.com/com/android/support/support-core-utils/25.3.1/support-core-utils-25.3.1.aar",
        "https://maven.google.com/com/android/support/support-annotations/25.3.1/support-annotations-25.3.1.jar",
        "https://maven.google.com/android/arch/lifecycle/common/1.0.0-alpha3/common-1.0.0-alpha3.jar",
    ] {
        assert!(urls.contains(expected), "Missing {expected}");
    }
}

#[test]
fn no_artifact_id_exclusion() {
    resolution_check("org.datavec:datavec-api", "0.9.1");
}

#[test]
fn snapshot_versioning_bundle_packaging() {
    let extra_repos = vec![
        mvn_repo(
            "https://artifacts-oss.talend.com/nexus/content/repositories/TalendOpenSourceRelease",
        ),
        mvn_repo(
            "https://artifacts-oss.talend.com/nexus/content/repositories/TalendOpenSourceSnapshot",
        ),
    ];
    resolution_check_with_opts(
        mod_("org.talend.daikon:daikon"),
        "0.19.0-SNAPSHOT",
        Configuration::empty(),
        ResolveOpts {
            extra_repos: extra_repos.clone(),
            ..ResolveOpts::default()
        },
    );

    let arts = with_artifacts(
        "org.talend.daikon:daikon",
        "0.19.0-SNAPSHOT",
        Type::jar(),
        Classifier::empty(),
        true,
        extra_repos,
        None,
    );
    let urls: HashSet<String> = arts.into_iter().map(|a| a.url).collect();
    for expected in [
        "https://artifacts-oss.talend.com/nexus/content/repositories/TalendOpenSourceRelease/com/cedarsoftware/json-io/4.9.9-TALEND/json-io-4.9.9-TALEND.jar".to_owned(),
        "https://artifacts-oss.talend.com/nexus/content/repositories/TalendOpenSourceSnapshot/org/talend/daikon/daikon/0.19.0-SNAPSHOT/daikon-0.19.0-20171201.100416-43.jar".to_owned(),
        format!("{MAVEN_CENTRAL_URL}/com/fasterxml/jackson/core/jackson-annotations/2.5.3/jackson-annotations-2.5.3.jar"),
        format!("{MAVEN_CENTRAL_URL}/com/fasterxml/jackson/core/jackson-core/2.5.3/jackson-core-2.5.3.jar"),
        format!("{MAVEN_CENTRAL_URL}/com/fasterxml/jackson/core/jackson-databind/2.5.3/jackson-databind-2.5.3.jar"),
        format!("{MAVEN_CENTRAL_URL}/com/thoughtworks/paranamer/paranamer/2.7/paranamer-2.7.jar"),
        format!("{MAVEN_CENTRAL_URL}/commons-codec/commons-codec/1.6/commons-codec-1.6.jar"),
        format!("{MAVEN_CENTRAL_URL}/javax/inject/javax.inject/1/javax.inject-1.jar"),
        format!("{MAVEN_CENTRAL_URL}/javax/servlet/javax.servlet-api/3.1.0/javax.servlet-api-3.1.0.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/apache/avro/avro/1.8.1/avro-1.8.1.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/apache/commons/commons-compress/1.8.1/commons-compress-1.8.1.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/apache/commons/commons-lang3/3.4/commons-lang3-3.4.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/codehaus/jackson/jackson-core-asl/1.9.13/jackson-core-asl-1.9.13.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/codehaus/jackson/jackson-mapper-asl/1.9.13/jackson-mapper-asl-1.9.13.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/slf4j/slf4j-api/1.7.12/slf4j-api-1.7.12.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/tukaani/xz/1.5/xz-1.5.jar"),
        format!("{MAVEN_CENTRAL_URL}/org/xerial/snappy/snappy-java/1.1.1.3/snappy-java-1.1.1.3.jar"),
    ] {
        assert!(urls.contains(&expected), "Missing {expected}");
    }
}

#[test]
fn trees_conflicts() {
    let res = resolution_check("io.get-coursier:coursier-cli_2.12", "1.1.0-M10");
    let conflicts0 = Conflict::find(&res, false, false);
    let unique: HashSet<&Conflict> = conflicts0.iter().collect();
    assert_eq!(conflicts0.len(), unique.len(), "Duplicate conflicts found");

    let conflicts_set: HashSet<Conflict> = conflicts0.into_iter().collect();
    let expected: HashSet<Conflict> = [
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.4"),
            was_excluded: false,
            dependee_module: mod_("com.chuusai:shapeless_2.12"),
            dependee_version_constraint: vc("2.3.3"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.4"),
            was_excluded: false,
            dependee_module: mod_("com.github.alexarchambault:argonaut-shapeless_6.2_2.12"),
            dependee_version_constraint: vc("1.2.0-M8"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.7"),
            was_excluded: false,
            dependee_module: mod_("com.github.alexarchambault:case-app-annotations_2.12"),
            dependee_version_constraint: vc("2.0.0-M5"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.7"),
            was_excluded: false,
            dependee_module: mod_("com.github.alexarchambault:case-app-util_2.12"),
            dependee_version_constraint: vc("2.0.0-M5"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.7"),
            was_excluded: false,
            dependee_module: mod_("com.github.alexarchambault:case-app_2.12"),
            dependee_version_constraint: vc("2.0.0-M5"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.6"),
            was_excluded: false,
            dependee_module: mod_("org.scala-lang:scala-reflect"),
            dependee_version_constraint: vc("2.12.6"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.6"),
            was_excluded: false,
            dependee_module: mod_("org.scala-lang.modules:scala-xml_2.12"),
            dependee_version_constraint: vc("1.1.1"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.7"),
            was_excluded: false,
            dependee_module: mod_("org.typelevel:cats-core_2.12"),
            dependee_version_constraint: vc("1.5.0"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.7"),
            was_excluded: false,
            dependee_module: mod_("org.typelevel:cats-kernel_2.12"),
            dependee_version_constraint: vc("1.5.0"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.7"),
            was_excluded: false,
            dependee_module: mod_("org.typelevel:cats-macros_2.12"),
            dependee_version_constraint: vc("1.5.0"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.6"),
            was_excluded: false,
            dependee_module: mod_("org.typelevel:machinist_2.12"),
            dependee_version_constraint: vc("0.6.6"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-library"),
            version: Version::new("2.12.8"),
            wanted_version_constraint: vc("2.12.0"),
            was_excluded: false,
            dependee_module: mod_("org.typelevel:macro-compat_2.12"),
            dependee_version_constraint: vc("1.1.1"),
        },
        Conflict {
            module: mod_("org.scala-lang:scala-reflect"),
            version: Version::new("2.12.6"),
            wanted_version_constraint: vc("2.12.4"),
            was_excluded: false,
            dependee_module: mod_("io.argonaut:argonaut_2.12"),
            dependee_version_constraint: vc("6.2.1"),
        },
    ]
    .into();
    assert_eq!(conflicts_set, expected);
}

#[test]
fn override_scala_module_cases() {
    let shared_deps: HashSet<&str> = [
        "co.fs2:fs2-core_2.12:0.10.7",
        "com.chuusai:shapeless_2.12:2.3.3",
        "com.fasterxml.jackson.core:jackson-annotations:2.8.0",
        "com.fasterxml.jackson.core:jackson-core:2.8.4",
        "com.fasterxml.jackson.core:jackson-databind:2.8.4",
        "com.github.alexarchambault:argonaut-shapeless_6.2_2.12:1.2.0-M9",
        "com.github.alexarchambault:case-app-annotations_2.12:2.0.0-M5",
        "com.github.alexarchambault:case-app-util_2.12:2.0.0-M5",
        "com.github.alexarchambault:case-app_2.12:2.0.0-M5",
        "com.github.javaparser:javaparser-core:3.2.5",
        "com.github.jupyter:jvm-repr:0.4.0",
        "com.github.pathikrit:better-files_2.12:3.6.0",
        "com.github.scopt:scopt_2.12:3.5.0",
        "com.google.protobuf:protobuf-java:3.6.0",
        "com.lihaoyi:acyclic_2.12:0.1.5",
        "com.lihaoyi:ammonite-ops_2.12:1.5.0-4-6296f20",
        "com.lihaoyi:ammonite-runtime_2.12:1.5.0-4-6296f20",
        "com.lihaoyi:ammonite-terminal_2.12:1.5.0-4-6296f20",
        "com.lihaoyi:ammonite-util_2.12:1.5.0-4-6296f20",
        "com.lihaoyi:fastparse_2.12:2.0.5",
        "com.lihaoyi:geny_2.12:0.1.5",
        "com.lihaoyi:os-lib_2.12:0.2.6",
        "com.lihaoyi:scalaparse_2.12:2.0.5",
        "com.lihaoyi:scalatags_2.12:0.6.7",
        "com.lihaoyi:sourcecode_2.12:0.1.5",
        "com.lihaoyi:ujson_2.12:0.7.1",
        "com.lihaoyi:upack_2.12:0.7.1",
        "com.lihaoyi:upickle-core_2.12:0.7.1",
        "com.lihaoyi:upickle-implicits_2.12:0.7.1",
        "com.lihaoyi:upickle_2.12:0.7.1",
        "com.lihaoyi:utest_2.12:0.6.4",
        "com.thesamet.scalapb:lenses_2.12:0.8.0",
        "com.thesamet.scalapb:scalapb-json4s_2.12:0.7.1",
        "com.thesamet.scalapb:scalapb-runtime_2.12:0.8.0",
        "com.thoughtworks.paranamer:paranamer:2.8",
        "com.thoughtworks.qdox:qdox:2.0-M9",
        "io.argonaut:argonaut_2.12:6.2.2",
        "io.get-coursier:coursier-cache_2.12:1.1.0-M7",
        "io.get-coursier:coursier_2.12:1.1.0-M7",
        "io.github.soc:directories:11",
        "io.undertow:undertow-core:2.0.13.Final",
        "net.java.dev.jna:jna:4.2.2",
        "org.javassist:javassist:3.21.0-GA",
        "org.jboss.logging:jboss-logging:3.3.2.Final",
        "org.jboss.threads:jboss-threads:2.3.0.Beta2",
        "org.jboss.xnio:xnio-api:3.6.5.Final",
        "org.jboss.xnio:xnio-nio:3.6.5.Final",
        "org.jline:jline-reader:3.6.2",
        "org.jline:jline-terminal-jna:3.6.2",
        "org.jline:jline-terminal:3.6.2",
        "org.json4s:json4s-ast_2.12:3.5.1",
        "org.json4s:json4s-core_2.12:3.5.1",
        "org.json4s:json4s-jackson_2.12:3.5.1",
        "org.json4s:json4s-scalap_2.12:3.5.1",
        "org.scala-lang.modules:scala-xml_2.12:1.1.0",
        "org.scala-sbt:test-interface:1.0",
        "org.scalaj:scalaj-http_2.12:2.4.0",
        "org.scalameta:cli_2.12:4.1.4",
        "org.scalameta:common_2.12:4.1.4",
        "org.scalameta:dialects_2.12:4.1.4",
        "org.scalameta:fastparse-utils_2.12:1.0.0",
        "org.scalameta:fastparse_2.12:1.0.0",
        "org.scalameta:inputs_2.12:4.1.4",
        "org.scalameta:io_2.12:4.1.4",
        "org.scalameta:metabrowse-cli_2.12:0.2.1",
        "org.scalameta:metabrowse-core_2.12:0.2.1",
        "org.scalameta:metabrowse-server_2.12:0.2.1",
        "org.scalameta:metacp_2.12:4.1.4",
        "org.scalameta:mtags_2.12:0.2.0",
        "org.scalameta:parsers_2.12:4.1.4",
        "org.scalameta:quasiquotes_2.12:4.1.4",
        "org.scalameta:scalameta_2.12:4.1.4",
        "org.scalameta:semanticdb_2.12:4.1.4",
        "org.scalameta:tokenizers_2.12:4.1.4",
        "org.scalameta:tokens_2.12:4.1.4",
        "org.scalameta:transversers_2.12:4.1.4",
        "org.scalameta:trees_2.12:4.1.4",
        "org.slf4j:slf4j-api:1.8.0-beta2",
        "org.slf4j:slf4j-nop:1.7.25",
        "org.typelevel:cats-core_2.12:1.1.0",
        "org.typelevel:cats-effect_2.12:0.10",
        "org.typelevel:cats-kernel_2.12:1.1.0",
        "org.typelevel:cats-macros_2.12:1.1.0",
        "org.typelevel:machinist_2.12:0.6.2",
        "org.typelevel:macro-compat_2.12:1.1.1",
        "org.wildfly.client:wildfly-client-config:1.0.0.Final",
        "org.wildfly.common:wildfly-common:1.3.0.Final",
        "org.zeromq:jeromq:0.4.3",
        "org.zeromq:jnacl:0.1.0",
        "sh.almond:channels_2.12:0.2.2",
        "sh.almond:interpreter-api_2.12:0.2.2",
        "sh.almond:interpreter_2.12:0.2.2",
        "sh.almond:kernel_2.12:0.2.2",
        "sh.almond:logger_2.12:0.2.2",
        "sh.almond:protocol_2.12:0.2.2",
    ]
    .into_iter()
    .collect();

    let dep_set = |res: &Resolution| -> BTreeSet<String> {
        res.dependencies()
            .iter()
            .map(|d| format!("{}:{}", d.module.repr(), d.version_constraint.as_str()))
            .collect()
    };

    let jitpack = mvn_repo("https://jitpack.io");

    // force 2.12.7
    {
        let res = resolve_with_opts(
            vec![
                dep_("sh.almond:scala-kernel_2.12.7:0.2.2"),
                dep_("org.scalameta:interactive_2.12.7:4.1.4"),
            ],
            &ResolveOpts {
                extra_repos: vec![Arc::clone(&jitpack)],
                map_dependencies: Some(Arc::new(override_scala_module(
                    vc("2.12.7"),
                    Organization::new("org.scala-lang"),
                ))),
                ..ResolveOpts::default()
            },
        );
        let got = dep_set(&res);
        let mut expected: BTreeSet<String> = shared_deps.iter().map(|s| (*s).to_owned()).collect();
        for extra in [
            "com.lihaoyi:ammonite-interp_2.12.7:1.5.0-4-6296f20",
            "com.lihaoyi:ammonite-repl_2.12.7:1.5.0-4-6296f20",
            "com.lihaoyi:fansi_2.12:0.2.4",
            "com.lihaoyi:pprint_2.12:0.5.2",
            "org.scala-lang:scala-compiler:2.12.7",
            "org.scala-lang:scala-library:2.12.7",
            "org.scala-lang:scala-reflect:2.12.7",
            "org.scala-lang:scalap:2.12.7",
            "org.scalameta:interactive_2.12.7:4.1.4",
            "org.scalameta:semanticdb-scalac-core_2.12.7:4.1.4",
            "sh.almond:scala-interpreter_2.12.7:0.2.2",
            "sh.almond:scala-kernel-api_2.12.7:0.2.2",
            "sh.almond:scala-kernel_2.12.7:0.2.2",
        ] {
            expected.insert(extra.to_owned());
        }
        assert_eq!(got, expected);
    }

    // overrideFullSuffix 2.12.8
    {
        let res = resolve_with_opts(
            vec![
                dep_("sh.almond:scala-kernel_2.12.8:0.2.2"),
                dep_("org.scalameta:interactive_2.12.8:4.1.4"),
            ],
            &ResolveOpts {
                extra_repos: vec![Arc::clone(&jitpack)],
                map_dependencies: Some(Arc::new(override_full_suffix("2.12.8".to_owned()))),
                ..ResolveOpts::default()
            },
        );
        let got = dep_set(&res);
        let mut expected: BTreeSet<String> = shared_deps.iter().map(|s| (*s).to_owned()).collect();
        for extra in [
            "com.lihaoyi:ammonite-interp_2.12.8:1.5.0-4-6296f20",
            "com.lihaoyi:ammonite-repl_2.12.8:1.5.0-4-6296f20",
            "com.lihaoyi:fansi_2.12:0.2.4",
            "com.lihaoyi:pprint_2.12:0.5.2",
            "org.scala-lang:scala-compiler:2.12.8",
            "org.scala-lang:scala-library:2.12.8",
            "org.scala-lang:scala-reflect:2.12.8",
            "org.scala-lang:scalap:2.12.8",
            "org.scalameta:interactive_2.12.8:4.1.4",
            "org.scalameta:semanticdb-scalac-core_2.12.8:4.1.4",
            "sh.almond:scala-interpreter_2.12.8:0.2.2",
            "sh.almond:scala-kernel-api_2.12.8:0.2.2",
            "sh.almond:scala-kernel_2.12.8:0.2.2",
        ] {
            expected.insert(extra.to_owned());
        }
        assert_eq!(got, expected);
    }

    // dontForce 2.12.7
    {
        let res = resolve_with_opts(
            vec![
                dep_("sh.almond:scala-kernel_2.12.7:0.2.2"),
                dep_("org.scalameta:interactive_2.12.7:4.1.4"),
            ],
            &ResolveOpts {
                extra_repos: vec![Arc::clone(&jitpack)],
                ..ResolveOpts::default()
            },
        );
        let got = dep_set(&res);
        let mut expected: BTreeSet<String> = shared_deps.iter().map(|s| (*s).to_owned()).collect();
        for extra in [
            "com.lihaoyi:ammonite-interp_2.12.7:1.5.0-4-6296f20",
            "com.lihaoyi:ammonite-repl_2.12.7:1.5.0-4-6296f20",
            "com.lihaoyi:fansi_2.12:0.2.4",
            "com.lihaoyi:pprint_2.12:0.5.2",
            "org.scala-lang:scala-compiler:2.12.8",
            "org.scala-lang:scala-library:2.12.8",
            "org.scala-lang:scala-reflect:2.12.8",
            "org.scala-lang:scalap:2.12.8",
            "org.scalameta:interactive_2.12.7:4.1.4",
            "org.scalameta:semanticdb-scalac-core_2.12.7:4.1.4",
            "sh.almond:scala-interpreter_2.12.7:0.2.2",
            "sh.almond:scala-kernel-api_2.12.7:0.2.2",
            "sh.almond:scala-kernel_2.12.7:0.2.2",
        ] {
            expected.insert(extra.to_owned());
        }
        assert_eq!(got, expected);
    }

    // dontForce 2.12.8
    {
        let res = resolve_with_opts(
            vec![
                dep_("sh.almond:scala-kernel_2.12.8:0.2.2"),
                dep_("org.scalameta:interactive_2.12.8:4.1.4"),
            ],
            &ResolveOpts {
                extra_repos: vec![jitpack],
                ..ResolveOpts::default()
            },
        );
        let got = dep_set(&res);
        let mut expected: BTreeSet<String> = shared_deps.iter().map(|s| (*s).to_owned()).collect();
        for extra in [
            "com.lihaoyi:ammonite-interp_2.12.8:1.5.0-4-6296f20",
            "com.lihaoyi:ammonite-repl_2.12.8:1.5.0-4-6296f20",
            "com.lihaoyi:fansi_2.12:0.2.5",
            "com.lihaoyi:pprint_2.12:0.5.3",
            "org.scala-lang:scala-compiler:2.12.8",
            "org.scala-lang:scala-library:2.12.8",
            "org.scala-lang:scala-reflect:2.12.8",
            "org.scala-lang:scalap:2.12.8",
            "org.scalameta:interactive_2.12.7:4.0.0",
            "org.scalameta:semanticdb-scalac-core_2.12.7:4.0.0",
            "org.scalameta:interactive_2.12.8:4.1.4",
            "org.scalameta:semanticdb-scalac-core_2.12.8:4.1.4",
            "sh.almond:scala-interpreter_2.12.8:0.2.2",
            "sh.almond:scala-kernel-api_2.12.8:0.2.2",
            "sh.almond:scala-kernel_2.12.8:0.2.2",
        ] {
            expected.insert(extra.to_owned());
        }
        assert_eq!(got, expected);
    }
}
