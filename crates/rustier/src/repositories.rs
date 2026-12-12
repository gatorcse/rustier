use std::path::Path;
use std::sync::Arc;

use rustier_core::{MAVEN_CENTRAL_URL, MavenRepository, Repository};
use url::Url;

/// Maven Central (`https://repo1.maven.org/maven2`).
#[must_use]
pub fn central() -> MavenRepository {
    MavenRepository::new(MAVEN_CENTRAL_URL)
}

/// Central Portal snapshots repository (`https://central.sonatype.com/repository/maven-snapshots`).
#[must_use]
pub fn central_maven_snapshots() -> MavenRepository {
    central_repository("maven-snapshots")
}

/// Named Central Portal repository (`https://central.sonatype.com/repository/<name>`).
#[must_use]
pub fn central_repository(name: &str) -> MavenRepository {
    MavenRepository::new(format!("https://central.sonatype.com/repository/{name}"))
}

/// Sonatype OSSRH repository (`https://oss.sonatype.org/content/repositories/<name>`).
#[must_use]
pub fn sonatype(name: &str) -> MavenRepository {
    MavenRepository::new(format!(
        "https://oss.sonatype.org/content/repositories/{name}"
    ))
}

/// Sonatype S01 OSSRH repository (`https://s01.oss.sonatype.org/content/repositories/<name>`).
#[must_use]
pub fn sonatype_s01(name: &str) -> MavenRepository {
    MavenRepository::new(format!(
        "https://s01.oss.sonatype.org/content/repositories/{name}"
    ))
}

/// Bintray Maven repository (`https://dl.bintray.com/<id>`).
#[must_use]
pub fn bintray(id: &str) -> MavenRepository {
    MavenRepository::new(format!("https://dl.bintray.com/{id}"))
}

/// Bintray Maven repository for `(owner, repo)`.
#[must_use]
pub fn bintray_owner_repo(owner: &str, repo: &str) -> MavenRepository {
    bintray(&format!("{owner}/{repo}"))
}

/// Typesafe repository (`https://repo.typesafe.com/typesafe/<id>`).
#[must_use]
pub fn typesafe(id: &str) -> MavenRepository {
    MavenRepository::new(format!("https://repo.typesafe.com/typesafe/{id}"))
}

/// sbt Maven repository (`https://repo.scala-sbt.org/scalasbt/maven-<id>`).
#[must_use]
pub fn sbt_maven(id: &str) -> MavenRepository {
    MavenRepository::new(format!("https://repo.scala-sbt.org/scalasbt/maven-{id}"))
}

/// Scala integration snapshots Artifactory repository.
#[must_use]
pub fn scala_integration() -> MavenRepository {
    MavenRepository::new("https://scala-ci.typesafe.com/artifactory/scala-integration")
}

/// JitPack repository (`https://jitpack.io`).
#[must_use]
pub fn jitpack() -> MavenRepository {
    MavenRepository::new("https://jitpack.io")
}

/// Clojars repository (`https://repo.clojars.org`).
#[must_use]
pub fn clojars() -> MavenRepository {
    MavenRepository::new("https://repo.clojars.org")
}

/// Legacy JCenter repository (`https://jcenter.bintray.com`).
#[must_use]
pub fn jcenter() -> MavenRepository {
    MavenRepository::new("https://jcenter.bintray.com")
}

/// Google Maven repository (`https://maven.google.com`).
#[must_use]
pub fn google() -> MavenRepository {
    MavenRepository::new("https://maven.google.com")
}

/// Google Cloud Storage mirror of Maven Central (`us`).
#[must_use]
pub fn central_gcs() -> MavenRepository {
    MavenRepository::new("https://maven-central.storage-download.googleapis.com/maven2")
}

/// Google Cloud Storage mirror of Maven Central (`eu`).
#[must_use]
pub fn central_gcs_eu() -> MavenRepository {
    MavenRepository::new("https://maven-central-eu.storage-download.googleapis.com/maven2")
}

/// Google Cloud Storage mirror of Maven Central (`asia`).
#[must_use]
pub fn central_gcs_asia() -> MavenRepository {
    MavenRepository::new("https://maven-central-asia.storage-download.googleapis.com/maven2")
}

/// Apache Maven repository (`https://repository.apache.org/content/repositories/<id>`).
#[must_use]
pub fn apache(id: &str) -> MavenRepository {
    MavenRepository::new(format!(
        "https://repository.apache.org/content/repositories/{id}"
    ))
}

/// Hard-coded fallback repository list (`[central()]`).
#[must_use]
pub fn hard_coded_default_repositories() -> Vec<Arc<dyn Repository>> {
    vec![Arc::new(central())]
}

/// Local Maven `~/.m2/repository` repository rooted at `home`.
#[must_use]
pub fn maven2_local_at(home: impl AsRef<Path>) -> MavenRepository {
    let m2_repo = home.as_ref().join(".m2").join("repository");
    let uri = Url::from_directory_path(&m2_repo)
        .map(|u| u.to_string())
        .unwrap_or_else(|()| format!("file://{}", m2_repo.to_string_lossy().trim_end_matches('/')));
    MavenRepository::new(uri)
}

/// Local Maven `~/.m2/repository` repository using the current user's home directory.
#[must_use]
pub fn maven2_local() -> MavenRepository {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| Path::new(".").to_path_buf(), std::path::PathBuf::from);
    maven2_local_at(&home)
}
