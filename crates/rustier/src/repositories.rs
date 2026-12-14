use std::fmt;
use std::path::Path;
use std::sync::Arc;

use rustier_core::{MAVEN_CENTRAL_URL, MavenRepository, Repository};
use url::Url;

use crate::MirrorError;
use crate::mirror::{Mirror, MirrorConfFile};
use crate::routing::{Prepared, RepositoryRouting};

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

/// An owned Maven repository or a shared repository handle.
///
/// Use concrete repositories for a homogeneous list such as
/// `[repositories::central(), repositories::google()]`. Use
/// `Vec<Arc<dyn Repository>>` for a mixture of implementations.
/// An empty untyped list cannot determine the element type. Use
/// [`Resolver::no_repositories`](crate::Resolver::no_repositories) instead.
pub trait IntoRepository {
    /// Converts the input to a shared repository handle.
    fn into_repository(self) -> Arc<dyn Repository>;
}

impl IntoRepository for MavenRepository {
    fn into_repository(self) -> Arc<dyn Repository> {
        Arc::new(self)
    }
}

impl<R: Repository + 'static> IntoRepository for Arc<R> {
    fn into_repository(self) -> Arc<dyn Repository> {
        self
    }
}

impl IntoRepository for Arc<dyn Repository> {
    fn into_repository(self) -> Arc<dyn Repository> {
        self
    }
}

#[derive(Clone)]
pub(crate) struct RepositoryConfig {
    pub(crate) routing: Option<RepositoryRouting>,
    pub(crate) repositories: Vec<Arc<dyn Repository>>,
    pub(crate) mirrors: Vec<Mirror>,
    pub(crate) mirror_conf_files: Vec<MirrorConfFile>,
}

impl Default for RepositoryConfig {
    fn default() -> Self {
        Self {
            routing: None,
            repositories: hard_coded_default_repositories(),
            mirrors: Vec::new(),
            mirror_conf_files: Vec::new(),
        }
    }
}

impl fmt::Debug for RepositoryConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<_> = self.repositories.iter().map(|r| r.repr()).collect();
        f.debug_struct("RepositoryConfig")
            .field("routing", &self.routing)
            .field("repositories", &names)
            .field("mirrors", &self.mirrors)
            .field("mirror_conf_files", &self.mirror_conf_files)
            .finish()
    }
}

impl RepositoryConfig {
    pub(crate) fn all_mirrors(&self) -> Result<Vec<Mirror>, MirrorError> {
        let mut all = self.mirrors.clone();
        for file in &self.mirror_conf_files {
            all.extend(file.mirrors()?);
        }
        Ok(all)
    }

    pub(crate) fn prepared(&self) -> Result<Prepared, MirrorError> {
        Ok(Prepared::new(
            &self.repositories,
            &self.all_mirrors()?,
            self.routing.as_ref(),
        ))
    }

    pub(crate) fn final_repositories(&self) -> Result<Vec<Arc<dyn Repository>>, MirrorError> {
        Ok(self.prepared()?.candidates())
    }
}

// Keep the fluent API inherent on each builder. Callers need no extension trait.
macro_rules! repository_methods {
    ($($field:ident).+) => {
        fn sources(&self) -> &$crate::repositories::RepositoryConfig {
            &self.$($field).+
        }

        fn sources_mut(&mut self) -> &mut $crate::repositories::RepositoryConfig {
            &mut self.$($field).+
        }

        /// Use a named repository catalog. Its policy takes precedence over
        /// the ordinary repository list regardless of setter order. Configured
        /// mirrors still apply. See [`crate::routing`] for an example.
        #[must_use]
        pub fn with_routing(mut self, routing: $crate::routing::RepositoryRouting) -> Self {
            self.sources_mut().routing = Some(routing);
            self
        }

        /// Returns the active named catalog, if supplied.
        #[must_use]
        pub fn routing(&self) -> Option<&$crate::routing::RepositoryRouting> {
            self.sources().routing.as_ref()
        }

        /// Resume use of the ordinary repository list.
        #[must_use]
        pub fn without_routing(mut self) -> Self {
            self.sources_mut().routing = None;
            self
        }

        /// The ordinary repositories before mirror replacement, inactive during routing.
        #[must_use]
        pub fn repositories(&self) -> &[std::sync::Arc<dyn $crate::Repository>] {
            &self.sources().repositories
        }

        /// Replaces the repository list in declaration order.
        /// Accepts Maven repositories or shared handles. See [`Self::no_repositories`]
        /// for an empty list.
        #[must_use]
        pub fn with_repositories(
            mut self,
            repos: impl IntoIterator<Item = impl $crate::repositories::IntoRepository>,
        ) -> Self {
            self.sources_mut().repositories.clear();
            self.add_repositories(repos)
        }

        /// Clears the repository list without changing any mirrors.
        #[must_use]
        pub fn no_repositories(mut self) -> Self {
            self.sources_mut().repositories.clear();
            self
        }

        /// Appends one concrete repository.
        #[must_use]
        pub fn add_repository(mut self, repo: impl $crate::Repository + 'static) -> Self {
            self.sources_mut().repositories.push(std::sync::Arc::new(repo));
            self
        }

        /// Appends repositories in declaration order.
        #[must_use]
        pub fn add_repositories(
            mut self,
            repos: impl IntoIterator<Item = impl $crate::repositories::IntoRepository>,
        ) -> Self {
            self.sources_mut().repositories.extend(
                repos
                    .into_iter()
                    .map($crate::repositories::IntoRepository::into_repository),
            );
            self
        }

        /// Direct mirrors, before loading any configuration files.
        #[must_use]
        pub fn mirrors(&self) -> &[$crate::Mirror] {
            &self.sources().mirrors
        }

        /// Clears both direct mirrors and mirror files.
        #[must_use]
        pub fn no_mirrors(self) -> Self {
            self.with_mirrors([])
        }

        /// Replaces direct mirrors and clears mirror files.
        #[must_use]
        pub fn with_mirrors(mut self, mirrors: impl IntoIterator<Item = $crate::Mirror>) -> Self {
            self.sources_mut().mirrors = mirrors.into_iter().collect();
            self.sources_mut().mirror_conf_files.clear();
            self
        }

        /// Appends a direct mirror.
        #[must_use]
        pub fn add_mirror(self, mirror: $crate::Mirror) -> Self {
            self.add_mirrors([mirror])
        }

        /// Appends direct mirrors in declaration order.
        #[must_use]
        pub fn add_mirrors(mut self, mirrors: impl IntoIterator<Item = $crate::Mirror>) -> Self {
            self.sources_mut().mirrors.extend(mirrors);
            self
        }

        /// Mirror files loaded after direct mirrors.
        #[must_use]
        pub fn mirror_conf_files(&self) -> &[$crate::MirrorConfFile] {
            &self.sources().mirror_conf_files
        }

        /// Replaces mirror files, retaining direct mirrors.
        #[must_use]
        pub fn with_mirror_conf_files(
            mut self,
            files: impl IntoIterator<Item = $crate::MirrorConfFile>,
        ) -> Self {
            self.sources_mut().mirror_conf_files = files.into_iter().collect();
            self
        }

        /// Appends mirror files in declaration order.
        #[must_use]
        pub fn add_mirror_conf_files(
            mut self,
            files: impl IntoIterator<Item = $crate::MirrorConfFile>,
        ) -> Self {
            self.sources_mut().mirror_conf_files.extend(files);
            self
        }

        /// Loads direct mirrors followed by the configured files.
        pub fn all_mirrors(&self) -> Result<Vec<$crate::Mirror>, $crate::MirrorError> {
            self.sources().all_mirrors()
        }

        /// Returns candidates after applying the first matching mirror, before policy filtering.
        pub fn final_repositories(
            &self,
        ) -> Result<Vec<std::sync::Arc<dyn $crate::Repository>>, $crate::MirrorError> {
            self.sources().final_repositories()
        }
    };
}

pub(crate) use repository_methods;
