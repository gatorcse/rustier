//! Opt-in metadata for a single Maven POM. Routing and HTTP policy stay
//! with the resolver. Interpreting the timestamp belongs to the caller.

use std::time::SystemTime;

use rustier_cache::{ArtifactError, FileCache};
use thiserror::Error;

use crate::repositories::RepositoryConfig;
use crate::routing::{Lookup, SourceId, supplied_project};
use crate::{
    MirrorError, Module, Repository, RepositoryError, Resolution, Version, VersionConstraint,
};

/// Failure to identify or contact the intended POM source.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PomLastModifiedError {
    #[error(transparent)]
    Mirror(#[from] MirrorError),
    #[error(transparent)]
    Repository(#[from] RepositoryError),
    #[error("expected an exact Maven version")]
    InvalidVersion,
    #[error("module is not selected in this resolution")]
    NotSelected,
    #[error("the requested POM source is unavailable or ineligible")]
    UnavailableSource,
    #[error("POM timestamp lookup at {} failed: {source}", repository.as_str())]
    Transfer {
        repository: SourceId,
        #[source]
        source: Box<ArtifactError>,
    },
}

/// A lazy lookup of the HTTP Last-Modified time of an exact Maven POM.
/// No metadata listing, POM body or checksum sidecar is requested.
///
/// ```no_run
/// use rustier::{Module, Resolver, Version};
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let resolver = Resolver::new();
/// let module: Module = "org.slf4j:slf4j-api".parse()?;
/// let candidate = resolver.pom_last_modified(module.clone(), Version::new("2.0.16"))
///     .run().await?;
/// let result = resolver.resolve(["org.slf4j:slf4j-api:2.0.16".parse()?]).run().await?;
/// let selected = resolver.selected_pom_last_modified(result.resolution(), &module).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct PomLastModified {
    cache: FileCache,
    sources: RepositoryConfig,
    module: Module,
    version: Version,
    source: Option<SourceId>,
}

impl PomLastModified {
    pub(crate) fn new(
        cache: FileCache,
        sources: RepositoryConfig,
        module: Module,
        version: Version,
    ) -> Self {
        Self {
            cache,
            sources,
            module,
            version,
            source: None,
        }
    }

    /// Restrict the lookup to this eligible repository or mirror alias.
    /// This is a requirement, not a fallback hint.
    #[must_use]
    pub fn with_source(mut self, source: SourceId) -> Self {
        self.source = Some(source);
        self
    }

    /// Query in project routing order. Only HTTP 404 or 410 permits trying
    /// another repository. Unknown evidence, including missing/invalid headers,
    /// unsupported HEAD and offline misses, returns `Ok(None)`.
    pub async fn run(&self) -> Result<Option<SystemTime>, PomLastModifiedError> {
        let constraint = VersionConstraint::new(self.version.as_str());
        let literal = self.version.as_str();
        if constraint.preferred().map(Version::as_str) != Some(literal)
            || literal.starts_with("latest.")
            || literal.ends_with('+')
            || matches!(literal, "LATEST" | "RELEASE" | "." | "..")
            || literal.contains(['?', '#', '%', '/', '\\'])
        {
            return Err(PomLastModifiedError::InvalidVersion);
        }
        let repos = self
            .sources
            .prepared()?
            .select(&self.module, Lookup::Project(&constraint))?;
        let mut eligible = false;
        for repo in repos {
            if let Some(id) = &self.source
                && !repo.source_match().aliases.contains(id)
            {
                continue;
            }
            eligible = true;
            match probe(
                &self.cache,
                repo.as_ref(),
                &self.module,
                &self.version,
                None,
            )
            .await
            {
                Err(PomLastModifiedError::Transfer { source, .. }) if source.is_not_found() => {
                    if self.source.is_some() {
                        return Ok(None);
                    }
                }
                result => return result,
            }
        }
        if !eligible {
            return Err(PomLastModifiedError::UnavailableSource);
        }
        Ok(None)
    }
}

pub(crate) async fn selected(
    cache: &FileCache,
    sources: &RepositoryConfig,
    resolution: &Resolution,
    module: &Module,
) -> Result<Option<SystemTime>, PomLastModifiedError> {
    // Fixed-point dependencies carry the reconciled constraint. A scan of
    // all projects by version could pick an evicted or unrelated request.
    let dep = resolution
        .dependencies()
        .iter()
        .find(|dep| &dep.module == module)
        .ok_or(PomLastModifiedError::NotSelected)?;
    let (source, project) = resolution
        .project_cache()
        .get(&dep.module_version_constraint())
        .ok_or(PomLastModifiedError::NotSelected)?;
    let repo = sources
        .prepared()?
        .select(module, Lookup::Project(&dep.version_constraint))?
        .into_iter()
        .find(|repo| supplied_project(source, repo))
        .ok_or(PomLastModifiedError::UnavailableSource)?;
    match probe(
        cache,
        repo.as_ref(),
        module,
        project.actual_version_or_version(),
        project.snapshot_versioning.as_ref(),
    )
    .await
    {
        Err(PomLastModifiedError::Transfer { source, .. }) if source.is_not_found() => Ok(None),
        result => result,
    }
}

async fn probe(
    cache: &FileCache,
    repo: &dyn Repository,
    module: &Module,
    version: &Version,
    snapshot: Option<&rustier_core::SnapshotVersioning>,
) -> Result<Option<SystemTime>, PomLastModifiedError> {
    let Some(maven) = repo.as_maven() else {
        return Ok(None);
    };
    let pom = maven.pom_artifact(module, version, snapshot)?;
    cache
        .http_last_modified(&pom)
        .await
        .map_err(|source| PomLastModifiedError::Transfer {
            repository: repo.source_match().id,
            source: Box::new(source),
        })
}
