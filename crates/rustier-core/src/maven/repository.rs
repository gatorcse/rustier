use std::collections::{BTreeMap, HashMap};

use rustier_versions::{Item, Version};

use crate::definitions::{
    Artifact, Authentication, Classifier, Configuration, Extension, Module, Project, Publication,
    SnapshotVersioning, Type,
};
use crate::dependency::Dependency;
use crate::error::{DependencyError, PomError, RepositoryError, diagnostic_location};
use crate::maven::attributes::{
    classifier_extension_default_type_opt, type_default_classifier, type_extension,
};
use crate::maven::pom::{
    is_snapshot, maven_versioning, parse_pom, parse_snapshot_versioning_node, parse_versions_node,
    to_base_version,
};
use crate::maven::xml::parse_xml;
use crate::repository::{
    ArtifactFetch, ArtifactSource, ArtifactSourceKey, ArtifactSourceRef, BoxFuture, Repository,
};
use crate::validation::validate_coordinate;
use crate::versions::{FetchedVersions, Versions};

fn validate_module_version(
    module: &Module,
    version: Option<&Version>,
) -> Result<(), RepositoryError> {
    validate_coordinate(module.organization.as_str(), "organization")
        .map_err(|e| RepositoryError::Graph(DependencyError::InvalidCoordinate(e.to_string())))?;
    validate_coordinate(module.name.as_str(), "module name")
        .map_err(|e| RepositoryError::Graph(DependencyError::InvalidCoordinate(e.to_string())))?;
    if let Some(v) = version {
        validate_coordinate(v.as_str(), "version").map_err(|e| {
            RepositoryError::Graph(DependencyError::InvalidCoordinate(e.to_string()))
        })?;
    }
    Ok(())
}

/// Canonical Maven Central repository URL.
pub const MAVEN_CENTRAL_URL: &str = "https://repo1.maven.org/maven2";

/// Maven 2 remote or local repository implementation (sans-IO).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MavenRepository {
    pub root: String,
    pub authentication: Option<Authentication>,
    pub changing: Option<bool>,
}

impl MavenRepository {
    /// Creates a [`MavenRepository`] rooted at `root`, stripping any trailing `'/'`.
    #[must_use]
    pub fn new(root: impl Into<String>) -> Self {
        let raw = root.into();
        let trimmed = raw.trim_end_matches('/').to_owned();
        Self {
            root: trimmed,
            authentication: None,
            changing: None,
        }
    }

    /// Creates a [`MavenRepository`] pointing at Maven Central.
    #[must_use]
    pub fn central() -> Self {
        Self::new(MAVEN_CENTRAL_URL)
    }

    #[must_use]
    pub fn with_root(mut self, root: impl Into<String>) -> Self {
        let raw = root.into();
        self.root = raw.trim_end_matches('/').to_owned();
        self
    }

    #[must_use]
    pub fn with_authentication(mut self, auth: Option<Authentication>) -> Self {
        self.authentication = auth;
        self
    }

    #[must_use]
    pub fn with_changing(mut self, changing: Option<bool>) -> Self {
        self.changing = changing;
        self
    }

    #[must_use]
    pub fn root_url(&self) -> &str {
        self.root.trim_end_matches('/')
    }

    fn module_path(&self, module: &Module) -> Vec<String> {
        let mut parts: Vec<String> = module
            .organization
            .as_str()
            .split('.')
            .map(ToOwned::to_owned)
            .collect();
        parts.push(module.name.as_str().to_owned());
        parts
    }

    fn module_version_path(&self, module: &Module, version: &Version) -> Vec<String> {
        let mut parts = self.module_path(module);
        parts.push(to_base_version(version));
        parts
    }

    /// Joins `path` onto `root_url`, optionally appending a trailing `'/'`.
    #[must_use]
    pub fn url_for(&self, path: &[String], is_dir: bool) -> String {
        let mut out = String::from(self.root_url());
        out.push('/');
        for (idx, seg) in path.iter().enumerate() {
            if !is_dir && idx > 0 {
                out.push('/');
            }
            out.push_str(seg);
            if is_dir {
                out.push('/');
            }
        }
        out
    }

    fn artifact_for(&self, url: String, changing: bool) -> Artifact {
        Artifact {
            url,
            checksum_urls: BTreeMap::new(),
            extra: BTreeMap::new(),
            changing,
            optional: false,
            authentication: self.authentication.clone(),
        }
    }

    fn project_artifact(&self, path: &[String], version: &Version) -> Artifact {
        let changing = self.changing.unwrap_or_else(|| is_snapshot(version));
        self.artifact_for(self.url_for(path, false), changing)
            .with_default_checksums()
            .with_default_signature()
    }

    fn versions_artifact(&self, module: &Module) -> Artifact {
        let mut path = self.module_path(module);
        path.push("maven-metadata.xml".to_owned());
        let mut artifact = self
            .artifact_for(self.url_for(&path, false), true)
            .with_default_checksums()
            .with_default_signature();
        artifact
            .extra
            .insert("cache-errors".to_owned(), Artifact::new(""));
        artifact
    }

    fn actual_snapshot_versioning_artifact(&self, module: &Module, version: &Version) -> Artifact {
        let mut path = self.module_version_path(module, version);
        path.push("maven-metadata.xml".to_owned());
        self.artifact_for(self.url_for(&path, false), true)
            .with_default_checksums()
            .with_default_signature()
    }

    fn try_list_versions(&self) -> bool {
        self.changing.is_none_or(|c| !c)
    }

    /// Derive the same POM request used by project lookup. Pass the selected
    /// project's snapshot metadata only when it used a timestamped POM.
    pub fn pom_artifact(
        &self,
        module: &Module,
        version: &Version,
        snapshot: Option<&SnapshotVersioning>,
    ) -> Result<Artifact, RepositoryError> {
        validate_module_version(module, Some(version))?;
        let mut path = self.module_version_path(module, version);
        let concrete;
        let file_version = if let Some(sv) = snapshot {
            concrete = maven_versioning(sv, &Classifier::empty(), &Extension::jar())
                .or_else(|| maven_versioning(sv, &Classifier::empty(), &Extension::pom()))
                .or_else(|| maven_versioning(sv, &Classifier::empty(), &Extension::empty()))
                .ok_or_else(|| {
                    RepositoryError::NotFound("No snapshot versioning value found".to_owned())
                })?;
            validate_module_version(module, Some(&concrete))?;
            &concrete
        } else {
            version
        };
        path.push(format!(
            "{}-{}.pom",
            module.name.as_str(),
            file_version.as_str()
        ));
        Ok(self.project_artifact(&path, version))
    }

    async fn fetch_pom_project(
        &self,
        module: &Module,
        version: &Version,
        snapshot: Option<&SnapshotVersioning>,
        fetch: &dyn ArtifactFetch,
    ) -> Result<Project, RepositoryError> {
        let pom_artifact = self.pom_artifact(module, version, snapshot)?;
        let url = pom_artifact.url.clone();
        let content = fetch.fetch(pom_artifact).await?;
        let mut proj = parse_pom(&content).map_err(|err| RepositoryError::Parse {
            location: diagnostic_location(&url),
            source: err,
        })?;
        if proj.version != *version {
            proj.actual_version = Some(version.clone());
        }
        Ok(proj)
    }

    async fn fetch_snapshot_versioning(
        &self,
        module: &Module,
        version: &Version,
        fetch: &dyn ArtifactFetch,
    ) -> Result<SnapshotVersioning, RepositoryError> {
        let artifact = self.actual_snapshot_versioning_artifact(module, version);
        let url = artifact.url.clone();
        let content = fetch.fetch(artifact).await?;
        parse_metadata(&content, &url, parse_snapshot_versioning_node)
    }

    async fn versions_via_metadata(
        &self,
        module: &Module,
        fetch: &dyn ArtifactFetch,
    ) -> Result<FetchedVersions, RepositoryError> {
        let artifact = self.versions_artifact(module);
        let url = artifact.url.clone();
        let content = fetch.fetch(artifact).await?;
        let versions = parse_metadata(&content, &url, parse_versions_node)?;
        Ok(FetchedVersions { versions, url })
    }

    async fn versions_from_listing(
        &self,
        module: &Module,
        fetch: &dyn ArtifactFetch,
    ) -> Result<FetchedVersions, RepositoryError> {
        let listing_url = format!("{}/", self.url_for(&self.module_path(module), false));
        let listing_artifact = self.artifact_for(listing_url.clone(), true);
        let listing = fetch.fetch(listing_artifact).await?;

        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for elem in list_web_page_elements(&listing_url, &listing) {
            if let Some(dir) = elem.strip_suffix('/') {
                dirs.push(dir.to_owned());
            } else {
                files.push(elem);
            }
        }

        if files.iter().any(|f| f == "maven-metadata.xml") {
            return Err(RepositoryError::Other(
                "maven-metadata.xml found, not listing version from directory listing".to_owned(),
            ));
        }
        if dirs.is_empty() {
            return Err(RepositoryError::NotFound(format!(
                "No versions found at {}",
                diagnostic_location(&listing_url)
            )));
        }

        let parsed_versions: Vec<Version> = dirs.into_iter().map(Version::new).collect();
        let latest = parsed_versions
            .iter()
            .max()
            .expect("non-empty versions")
            .clone();
        let non_pre_max = parsed_versions
            .iter()
            .filter(|v| {
                v.items()
                    .iter()
                    .all(|item| !matches!(item, Item::Tag(t) if t.is_pre_release()))
            })
            .max()
            .cloned();
        let release = non_pre_max.unwrap_or_else(|| latest.clone());
        Ok(FetchedVersions {
            versions: Versions {
                latest,
                release,
                available: parsed_versions,
                last_updated: None,
            },
            url: listing_url,
        })
    }
}

fn parse_metadata<T>(
    content: &str,
    url: &str,
    parse: impl FnOnce(&crate::maven::xml::XmlNode) -> Result<T, PomError>,
) -> Result<T, RepositoryError> {
    let parse_error = |source| RepositoryError::Parse {
        location: diagnostic_location(url),
        source,
    };
    let node = parse_xml(content).map_err(parse_error)?;
    if node.label() != "metadata" {
        return Err(parse_error(PomError::Xml(
            "Expected a metadata element".into(),
        )));
    }
    parse(&node).map_err(parse_error)
}

impl ArtifactSource for MavenRepository {
    fn source_key(&self) -> Option<ArtifactSourceKey<'_>> {
        Some(ArtifactSourceKey::new(self))
    }

    fn repr(&self) -> String {
        format!("MavenRepository({})", self.root)
    }

    fn artifacts(
        &self,
        dependency: &Dependency,
        project: &Project,
        override_classifiers: Option<&[Classifier]>,
    ) -> Vec<(Publication, Artifact)> {
        if project.relocated {
            return Vec::new();
        }
        let actual_version = project.actual_version_or_version();
        if validate_module_version(&dependency.module, Some(actual_version)).is_err()
            || validate_module_version(&project.module, None).is_err()
        {
            return Vec::new();
        }

        let is_test = dependency.configuration == Configuration::test();
        let mut packaging_tpe_map: HashMap<(Classifier, Extension), Type> = HashMap::new();
        if let Some(packaging) = &project.packaging {
            let tpe = type_default_classifier(packaging);
            let ext = type_extension(packaging);
            packaging_tpe_map.insert((tpe, ext), packaging.clone());
        }

        let changing = self.changing.unwrap_or_else(|| is_snapshot(actual_version));
        let base_dir_path = self.module_version_path(&dependency.module, actual_version);

        let artifact_of = |publication: &Publication| -> Artifact {
            let versioning = project.snapshot_versioning.as_ref().and_then(|sv| {
                // A caller can explicitly select an extension different from
                // the packaging type's default (for example a native archive).
                maven_versioning(sv, &publication.classifier, &publication.ext)
            });
            let ver_str = versioning.as_ref().unwrap_or(actual_version).as_str();
            let classifier_part = if publication.classifier.is_empty() {
                String::new()
            } else {
                format!("-{}", publication.classifier.as_str())
            };
            let filename = format!(
                "{}-{}{}.{}",
                project.module.name.as_str(),
                ver_str,
                classifier_part,
                publication.ext.as_str()
            );
            let mut full_path = base_dir_path.clone();
            full_path.push(filename);

            let mut artifact = self
                .artifact_for(self.url_for(&full_path, false), changing)
                .with_default_checksums()
                .with_default_signature();
            artifact.optional = true;
            artifact
        };

        let metadata_artifact = artifact_of(&Publication::new(
            dependency.module.name.as_str(),
            Type::pom(),
            Extension::pom(),
            Classifier::empty(),
        ));

        let artifact_with_extra = |publication: &Publication| -> Artifact {
            let mut artifact = artifact_of(publication);
            artifact
                .extra
                .insert("metadata".to_owned(), metadata_artifact.clone());
            artifact
        };

        let default_publications = || -> Vec<(Publication, bool)> {
            let name = if dependency.publication.name.is_empty() {
                dependency.module.name.as_str()
            } else {
                dependency.publication.name.as_str()
            };

            let packaging_pub_opt = if dependency.publication.attributes().is_empty() {
                project.packaging.as_ref().map(|packaging| {
                    (
                        Publication::new(
                            name,
                            packaging.clone(),
                            type_extension(packaging),
                            type_default_classifier(packaging),
                        ),
                        false,
                    )
                })
            } else {
                None
            };

            let types: Vec<(Type, Extension)> = if dependency.publication.ty.is_empty() {
                if is_test {
                    vec![
                        (Type::jar(), Extension::empty()),
                        (Type::test_jar(), Extension::empty()),
                    ]
                } else {
                    vec![(Type::jar(), Extension::empty())]
                }
            } else {
                vec![(
                    dependency.publication.ty.clone(),
                    dependency.publication.ext.clone(),
                )]
            };

            let extra_pubs = types.into_iter().map(|(type0, ext0)| {
                let ext = if ext0.is_empty() {
                    type_extension(&type0)
                } else {
                    ext0
                };
                let classifier = if dependency.publication.classifier.is_empty() {
                    type_default_classifier(&type0)
                } else {
                    dependency.publication.classifier.clone()
                };
                let tpe = if dependency.publication.ty.is_empty() {
                    packaging_tpe_map
                        .get(&(classifier.clone(), ext.clone()))
                        .cloned()
                        .or_else(|| classifier_extension_default_type_opt(&classifier, &ext))
                        .unwrap_or_else(|| ext.to_type())
                } else {
                    type0
                };
                let optional = dependency.publication.is_empty();
                (Publication::new(name, tpe, ext, classifier), optional)
            });

            let mut order: Vec<Publication> = Vec::new();
            let mut optional_by_pub: HashMap<Publication, bool> = HashMap::new();
            for (pub0, opt) in packaging_pub_opt.into_iter().chain(extra_pubs) {
                match optional_by_pub.get_mut(&pub0) {
                    Some(prev) => *prev = *prev && opt,
                    None => {
                        optional_by_pub.insert(pub0.clone(), opt);
                        order.push(pub0);
                    }
                }
            }

            order
                .into_iter()
                .map(|pub0| {
                    let opt = optional_by_pub[&pub0];
                    (pub0, opt)
                })
                .collect()
        };

        let pubs: Vec<(Publication, bool)> = match override_classifiers {
            None => default_publications(),
            Some(classifiers) => {
                let mut defaults_cache: Option<Vec<(Publication, bool)>> = None;
                let mut out = Vec::new();
                for classifier in classifiers {
                    if *classifier == dependency.publication.classifier {
                        let defs = defaults_cache.get_or_insert_with(default_publications);
                        out.extend(defs.iter().cloned());
                    } else {
                        let ext = Extension::jar();
                        let tpe = packaging_tpe_map
                            .get(&(classifier.clone(), ext.clone()))
                            .cloned()
                            .or_else(|| classifier_extension_default_type_opt(classifier, &ext))
                            .unwrap_or_else(|| ext.to_type());
                        out.push((
                            Publication::new(
                                dependency.module.name.as_str(),
                                tpe,
                                ext,
                                classifier.clone(),
                            ),
                            true,
                        ));
                    }
                }
                out
            }
        };

        pubs.into_iter()
            .map(|(pub0, opt)| {
                let mut artifact = artifact_with_extra(&pub0);
                artifact.optional = opt;
                (pub0, artifact)
            })
            .collect()
    }
}

impl Repository for MavenRepository {
    fn as_maven(&self) -> Option<&MavenRepository> {
        Some(self)
    }

    fn find<'a>(
        &'a self,
        module: &'a Module,
        version: &'a Version,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<(ArtifactSourceRef, Project), RepositoryError>> {
        Box::pin(async move {
            validate_module_version(module, Some(version))?;
            let direct = self.fetch_pom_project(module, version, None, fetch).await;
            let project_res = match direct {
                Ok(proj) => Ok(proj),
                Err(direct_err) if is_snapshot(version) => {
                    let snapshot_attempt = async {
                        let sv = self
                            .fetch_snapshot_versioning(module, version, fetch)
                            .await?;
                        let mut proj = self
                            .fetch_pom_project(module, version, Some(&sv), fetch)
                            .await?;
                        proj.snapshot_versioning = Some(sv);
                        Ok::<Project, RepositoryError>(proj)
                    }
                    .await;
                    match snapshot_attempt {
                        Ok(proj) => Ok(proj),
                        Err(_) => Err(direct_err),
                    }
                }
                Err(err) => Err(err),
            };

            project_res.map(|mut proj| {
                if proj.version != *version {
                    proj.actual_version = Some(version.clone());
                }
                (ArtifactSourceRef::new(self.clone()), proj)
            })
        })
    }

    fn fetch_versions<'a>(
        &'a self,
        module: &'a Module,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<FetchedVersions, RepositoryError>> {
        Box::pin(async move {
            validate_module_version(module, None)?;
            match self.versions_via_metadata(module, fetch).await {
                Ok(res) => Ok(res),
                Err(err) if self.try_list_versions() => {
                    match self.versions_from_listing(module, fetch).await {
                        Ok(res) => Ok(res),
                        Err(_) => Err(err),
                    }
                }
                Err(err) => Err(err),
            }
        })
    }
}

/// Extracts relative links from an HTML directory index page (`coursier.util.WebPage`).
#[must_use]
pub fn list_web_page_elements(url: &str, page: &str) -> Vec<String> {
    extract_anchor_hrefs(page)
        .into_iter()
        .filter(|elem| !elem.is_empty())
        .map(|elem| {
            let stripped = elem.strip_prefix(url).unwrap_or(&elem);
            stripped.strip_prefix(':').unwrap_or(stripped).to_owned()
        })
        .filter(|n| {
            n != "./"
                && n != "../"
                && n != "."
                && n != ".."
                && n != "/"
                && match n.find('/') {
                    None => true,
                    Some(idx) => idx == n.len() - 1,
                }
        })
        .collect()
}

fn extract_anchor_hrefs(html: &str) -> Vec<String> {
    let mut hrefs = Vec::new();
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;

    while i + 2 < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'a'
            && (bytes[i + 2].is_ascii_whitespace() || bytes[i + 2] == b'>')
        {
            let Some(tag_end_rel) = lower[i..].find('>') else {
                break;
            };
            let tag_end = i + tag_end_rel;
            let tag_lower = &lower[i..tag_end];
            let tag_orig = &html[i..tag_end];

            if let Some(href_pos) = find_href_attr(tag_lower) {
                let rest = &tag_orig[href_pos..];
                let rest_trimmed = rest.trim_start();
                if let Some(val) = parse_attr_value(rest_trimmed) {
                    hrefs.push(val.to_owned());
                }
            }
            i = tag_end + 1;
        } else {
            i += 1;
        }
    }

    hrefs
}

fn find_href_attr(tag_lower: &str) -> Option<usize> {
    let mut search_start = 0;
    while let Some(rel) = tag_lower[search_start..].find("href") {
        let pos = search_start + rel;
        let before_ok = pos > 0 && tag_lower.as_bytes()[pos - 1].is_ascii_whitespace();
        let after = &tag_lower[pos + 4..];
        let trimmed_after = after.trim_start();
        if before_ok && trimmed_after.starts_with('=') {
            let eq_offset = pos + 4 + (after.len() - trimmed_after.len()) + 1;
            return Some(eq_offset);
        }
        search_start = pos + 4;
    }
    None
}

fn parse_attr_value(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        Some(&rest[..end])
    } else if let Some(rest) = s.strip_prefix('\'') {
        let end = rest.find('\'')?;
        Some(&rest[..end])
    } else {
        let end = s
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(s.len());
        Some(&s[..end])
    }
}
