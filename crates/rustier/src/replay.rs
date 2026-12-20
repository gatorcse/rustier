//! Restore external artifact lists without resolving Maven metadata.
//!
//! Use [`crate::Resolver::replay`] with a [`FileCache`]. All lists are
//! validated together, then each distinct key is restored once. Replay supports
//! plain HTTP(S) and local file Maven layouts. If any eligible source uses
//! an unsupported layout, both run and lookup reject the entire batch before
//! probing any files. Use publication routing to exclude such sources.
//!
//! A frozen selection can download missing files. [`Replay::offline`] forbids that,
//! and [`Replay::lookup`] is a cache-only probe that reports individual misses.
//! No graph, persistence format or lock support is required for ordinary fetches.
//!
//! ```no_run
//! use rustier::{Extension, Resolver, Version};
//! use rustier::cache::ExpectedArtifact;
//! use rustier::replay::{MavenKey, ReplayItem};
//!
//! # async fn restore(expected: ExpectedArtifact) -> Result<(),Box<dyn std::error::Error>> {
//! let key = MavenKey::new("org.example:lib".parse()?, Version::new("1"), Extension::jar());
//! let jar = ReplayItem::new(key.clone(), expected);
//! let request = Resolver::new().replay([vec![jar.clone()], vec![jar]]);
//! let report = request.run().await?;
//! assert_eq!(report.records().len(), 1);
//! assert_eq!(report.list(1).unwrap().next().unwrap().key, key);
//! assert!(request.lookup().await?.record(&key).unwrap().path().is_some());
//! # Ok(())
//! # }
//! ```

use std::num::NonZeroUsize;
use std::sync::Arc;

use futures_util::{StreamExt, stream};
use rustier_cache::{FileCache, HitPolicy, IntegritySource, VerifiedFile, VerifiedFileError};
use rustier_core::{Artifact, SourceMatch};

use crate::repositories::RepositoryConfig;
use crate::routing::{Lookup, Prepared};

mod key;
mod report;

pub use key::{MavenKey, ReplayItem};
pub use report::{
    Operation, ReplayAttempt, ReplayError, ReplayFailure, ReplayRecord, ReplayReport, ReplayStats,
    ReplayWarning, RestoredFile, Unavailable,
};

use key::{Entry, Plan};

#[cfg(feature = "lock")]
pub(crate) fn validate_items(lists: &[Vec<ReplayItem>]) -> Result<(), ReplayError> {
    Plan::build(lists).map(|_| ())
}

/// Trust applied to cache hits. Network bodies always require size and SHA-256.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Trust {
    /// Rehash every file, even if its metadata is unchanged.
    #[default]
    Strict,
    /// Trust the size of a primary file only when an unambiguous source hint
    /// still identifies that source. All other hits require a matching prior
    /// verification verdict or a fresh hash. Non-Unix platforms rehash
    /// fallbacks. Direct local files are always hashed.
    Fast,
}

/// When to try another eligible source. Access denial, transport failure and
/// fresh integrity failure are terminal under every policy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Fallback {
    Never,
    /// Try another source after HTTP 404 or 410 or a missing local file.
    #[default]
    Missing,
    /// Also skip sources that the lazy configuration hook cannot prepare.
    MissingOrUnavailable,
}

type Configure = dyn Fn(&SourceMatch, &FileCache) -> Result<FileCache, Unavailable> + Send + Sync;

/// An opt-in operation built by [`crate::Resolver::replay`].
#[derive(Clone)]
pub struct Replay {
    cache: FileCache,
    sources: RepositoryConfig,
    lists: Vec<Vec<ReplayItem>>,
    trust: Trust,
    fallback: Fallback,
    offline: bool,
    parallelism: NonZeroUsize,
    configure: Option<Arc<Configure>>,
}

impl Replay {
    pub(crate) fn new(
        cache: FileCache,
        sources: RepositoryConfig,
        lists: Vec<Vec<ReplayItem>>,
    ) -> Self {
        Self {
            cache,
            sources,
            lists,
            trust: Trust::default(),
            fallback: Fallback::default(),
            offline: false,
            parallelism: NonZeroUsize::new(8).unwrap(),
            configure: None,
        }
    }

    crate::repositories::repository_methods!(sources);

    /// Restore exclusively from eligible cached files. A missing key fails `run`.
    #[must_use]
    pub fn offline(mut self) -> Self {
        self.offline = true;
        self
    }

    #[must_use]
    pub fn with_trust(mut self, trust: Trust) -> Self {
        self.trust = trust;
        self
    }

    #[must_use]
    pub fn with_fallback(mut self, policy: Fallback) -> Self {
        self.fallback = policy;
        self
    }

    /// Bound distinct keys in flight, including cache verification. Defaults to eight.
    #[must_use]
    pub fn with_parallelism(mut self, limit: NonZeroUsize) -> Self {
        self.parallelism = limit;
        self
    }

    /// Prepare credentials or proxy settings only when a transfer is needed.
    /// Keep the same cache directory. Explicit cache usernames belong on
    /// the Maven repository so cache-only probes can use them too. Explicit
    /// repository authentication and direct credentials are matched without
    /// reading credential files. Supply a username explicitly to locate a
    /// path chosen by a credential file or this hook in another process.
    #[must_use]
    pub fn with_download_cache(
        mut self,
        configure: impl Fn(&SourceMatch, &FileCache) -> Result<FileCache, Unavailable>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.configure = Some(Arc::new(configure));
        self
    }

    /// Restore every distinct key. Inspect [`ReplayError::partial`] on failure.
    pub async fn run(&self) -> Result<ReplayReport, ReplayError> {
        let online = !self.offline
            && self
                .cache
                .cache_policies()
                .iter()
                .any(|p| p.allows_download());
        let report = self.execute(online).await?;
        if report.records().iter().any(|record| record.result.is_err()) {
            Err(ReplayError::Incomplete(Box::new(report)))
        } else {
            Ok(report)
        }
    }

    /// Locate cached files without network I/O or download configuration.
    /// Misses and corrupt files are reported per key instead of failing the batch.
    pub async fn lookup(&self) -> Result<ReplayReport, ReplayError> {
        self.execute(false).await
    }

    /// Synchronous wrapper around [`Self::run`].
    #[cfg(feature = "blocking")]
    pub fn run_blocking(&self) -> Result<ReplayReport, ReplayError> {
        crate::blocking::block_on(self.run())
    }

    /// Synchronous wrapper around [`Self::lookup`].
    #[cfg(feature = "blocking")]
    pub fn lookup_blocking(&self) -> Result<ReplayReport, ReplayError> {
        crate::blocking::block_on(self.lookup())
    }

    async fn execute(&self, online: bool) -> Result<ReplayReport, ReplayError> {
        let Plan {
            entries,
            lists,
            indices,
        } = Plan::build(&self.lists)?;
        let repos = self.sources.prepared()?;
        let jobs = entries
            .into_iter()
            .map(|e| self.prepare(&repos, e))
            .collect::<Result<Vec<_>, _>>()?;
        let records = stream::iter(jobs)
            .map(|mut job| async move {
                job.record.result = self.restore(&mut job, online).await;
                job.record
            })
            .buffered(self.parallelism.get())
            .collect()
            .await;
        Ok(ReplayReport {
            records,
            lists,
            indices,
        })
    }

    fn prepare(&self, repos: &Prepared, entry: Entry) -> Result<Job, ReplayError> {
        let ReplayItem {
            key,
            expected,
            hint,
        } = entry.item;
        let publication = key.publication();
        let lookup = Lookup::Publication {
            version: &key.version,
            publication: &publication,
        };
        let mut warnings = Vec::new();
        if entry.conflicting_hints {
            warnings.push(ReplayWarning::ConflictingHints);
        }
        let mut candidates = Vec::new();
        for repo in repos.select(&key.module, lookup).unwrap_or_default() {
            let source = repo.source_match();
            let Some(maven) = repo.as_maven().filter(|m| supported_root(m)) else {
                return Err(ReplayError::UnsupportedSource(source.id));
            };
            let policy = match self.trust {
                Trust::Strict => HitPolicy::Strict,
                Trust::Fast => HitPolicy::ReuseVerified,
            };
            let mut artifact = Artifact::new(maven.url_for(&entry.path, false));
            artifact.authentication = maven.authentication.clone();
            candidates.push(Candidate {
                source,
                artifact,
                policy,
            });
        }
        if let Some(id) = hint {
            let mut matches = candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| c.source.aliases.contains(&id));
            match (matches.next(), matches.next()) {
                (None, _) => warnings.push(ReplayWarning::IneligibleHint(id)),
                (_, Some(_)) => warnings.push(ReplayWarning::AmbiguousHint(id)),
                (Some((index, _)), None) => {
                    // Promote only a still eligible, unique hint.
                    candidates[..=index].rotate_right(1);
                    let primary = &mut candidates[0];
                    primary.source.id = id;
                    if self.trust == Trust::Fast
                        && entry.all_hinted
                        && !primary.artifact.url.starts_with("file:")
                    {
                        primary.policy = HitPolicy::TrustSize;
                    }
                }
            }
        }
        if self.fallback == Fallback::Never {
            candidates.truncate(1);
        }
        let record = ReplayRecord {
            key,
            expected,
            attempts: Vec::new(),
            warnings,
            result: Err(ReplayFailure::Missing),
        };
        Ok(Job { record, candidates })
    }

    async fn restore(&self, job: &mut Job, online: bool) -> Result<RestoredFile, ReplayFailure> {
        let Job { record, candidates } = job;
        if candidates.is_empty() {
            return Err(ReplayFailure::NoEligibleSource);
        }
        let mut missing = ReplayFailure::Missing;
        // Probe every eligible cache path before trying the network. A new
        // process can therefore discover a verified fallback without hints.
        for candidate in candidates.iter() {
            let user = self.cache.cache_user(&candidate.artifact);
            let found = self
                .cache
                .cached_file(
                    &candidate.artifact.url,
                    user,
                    record.expected,
                    candidate.policy,
                )
                .await
                .map_err(ReplayFailure::from);
            let attempt = record.attempts.len();
            candidate.record(record, Operation::Cache, found.as_ref().map(Option::as_ref));
            match found {
                Ok(Some(file)) => return Ok(candidate.restored(file)),
                Ok(None) => {}
                Err(ReplayFailure::Transfer(VerifiedFileError::Mismatch(evidence)))
                    if evidence.source == IntegritySource::Cached =>
                {
                    missing = ReplayFailure::Transfer(VerifiedFileError::Mismatch(evidence));
                    record.warnings.push(ReplayWarning::CorruptCopy { attempt });
                }
                Err(err) => {
                    if matches!(missing, ReplayFailure::Missing) {
                        missing = err;
                    }
                    record
                        .warnings
                        .push(ReplayWarning::CacheProbeFailed { attempt });
                }
            }
        }
        if !online {
            return Err(missing);
        }
        for (i, candidate) in candidates.iter().enumerate() {
            let result = self.download(candidate, record.expected).await;
            let attempt = record.attempts.len();
            candidate.record(record, Operation::Download, result.as_ref().map(Some));
            match result {
                Ok(file) => return Ok(candidate.restored(file)),
                Err(err) => {
                    let next = match &err {
                        ReplayFailure::Unavailable(_) => {
                            self.fallback == Fallback::MissingOrUnavailable
                        }
                        ReplayFailure::Transfer(VerifiedFileError::Artifact(cause)) => {
                            matches!(cause.http_status(), Some(404 | 410))
                                || (candidate.artifact.url.starts_with("file:")
                                    && cause.is_not_found())
                        }
                        _ => false,
                    };
                    if !next || i + 1 == candidates.len() {
                        return Err(err);
                    }
                    record.warnings.push(ReplayWarning::Fallback { attempt });
                }
            }
        }
        Err(missing)
    }

    async fn download(
        &self,
        candidate: &Candidate,
        expected: rustier_cache::ExpectedArtifact,
    ) -> Result<VerifiedFile, ReplayFailure> {
        let configured;
        let cache = if candidate.artifact.url.starts_with("file:") {
            configured = self.cache.clone().no_credentials();
            &configured
        } else if let Some(configure) = &self.configure {
            configured = configure(&candidate.source, &self.cache)?;
            if configured.location() != self.cache.location() {
                return Err(ReplayFailure::ChangedCacheRoot);
            }
            &configured
        } else {
            &self.cache
        };
        Ok(cache
            .verified_file(&candidate.artifact, expected, candidate.policy)
            .await?)
    }
}

struct Job {
    record: ReplayRecord,
    candidates: Vec<Candidate>,
}

struct Candidate {
    source: SourceMatch,
    artifact: Artifact,
    policy: HitPolicy,
}

impl Candidate {
    fn restored(&self, file: VerifiedFile) -> RestoredFile {
        RestoredFile {
            source: self.source.clone(),
            file,
        }
    }

    fn record(
        &self,
        record: &mut ReplayRecord,
        operation: Operation,
        result: Result<Option<&VerifiedFile>, &ReplayFailure>,
    ) {
        record.attempts.push(ReplayAttempt {
            source: self.source.clone(),
            operation,
            result: result
                .map(|file| file.map(|f| f.status))
                .map_err(Clone::clone),
        });
    }
}

fn supported_root(maven: &rustier_core::MavenRepository) -> bool {
    let Ok(url) = url::Url::parse(maven.root_url()) else {
        return false;
    };
    let root = maven.root_url();
    let supported = match url.scheme() {
        "file" => root.starts_with("file:///") && !url.has_host() && url.to_file_path().is_ok(),
        "http" | "https" => root.starts_with(&format!("{}://", url.scheme())) && url.has_host(),
        _ => false,
    };
    supported
        && !root.split('/').any(|part| matches!(part, "." | ".."))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && !maven
            .root_url()
            .contains(['%', '\\', '\r', '\n', '\t', ' '])
        && !maven
            .authentication
            .as_ref()
            .and_then(|a| a.user.as_deref())
            .is_some_and(|user| user.contains(['/', '\\']))
}
