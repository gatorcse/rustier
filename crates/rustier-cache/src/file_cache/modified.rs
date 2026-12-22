//! Evidence from the origin, independent of the local file's mtime and
//! Coursier's freshness marker. HEAD never marks the POM itself as current.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustier_core::Artifact;

use super::{FileCache, HeadPurpose};
use crate::clock::Ttl;
use crate::error::ArtifactError;
use crate::locks::{InFlightOutcome, with_structure_lock_async};
use crate::paths::{auxiliary_file, write_no_follow};
use crate::policy::CachePolicy;

const KEY: &str = "rustier.lastmodified";

/// Called under the cache structure lock. Persistence is best effort, including
/// on a normal POM download where a failed timestamp write must not fail the GET.
pub(crate) fn store(file: &Path, observed: u64, modified: u64) {
    let bytes = format!("{observed} {modified}\n");
    let _ = write_no_follow(&auxiliary_file(file, KEY), bytes.as_bytes());
}

async fn cached(file: &Path, now: u64, ttl: Ttl) -> Option<u64> {
    let path = auxiliary_file(file, KEY);
    let meta = tokio::fs::symlink_metadata(&path).await.ok()?;
    if !meta.is_file() || meta.len() > 42 {
        return None;
    }
    let raw = tokio::fs::read_to_string(path).await.ok()?;
    let (observed, modified) = raw.strip_suffix('\n')?.split_once(' ')?;
    let observed = observed.parse().ok()?;
    if let Some(limit) = ttl.finite_millis()
        && now.checked_sub(observed)? >= limit
    {
        return None;
    }
    let modified: u64 = modified.parse().ok()?;
    (modified > 0 && modified <= 253_402_300_799_000).then_some(modified)
}

impl FileCache {
    /// Return the server's HTTP Last-Modified time. Successful POM downloads
    /// populate this evidence. A miss can issue a HEAD but never a GET.
    /// Local files, offline misses and absent or unsupported headers return
    /// `Ok(None)`. A missing remote resource is an explicit not-found error.
    pub async fn http_last_modified(
        &self,
        artifact: &Artifact,
    ) -> Result<Option<SystemTime>, ArtifactError> {
        let url = &artifact.url;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Ok(None);
        }
        let creds = self.resolve_direct_credentials().await?;
        let artifact = self.with_resolved_artifact_auth(artifact, &creds);
        let auth = artifact.authentication.as_ref();
        let file = self.local_file(url, auth.and_then(|a| a.user.as_deref()))?;
        let online = self.allows_download_for(&artifact);
        let ttl = if !online {
            Ttl::Infinite
        } else if self
            .cache_policies
            .iter()
            .any(|p| p.accept_changing() == CachePolicy::ForceDownload)
        {
            Ttl::Finite(Duration::ZERO)
        } else {
            self.ttl.unwrap_or(Ttl::Finite(Duration::ZERO))
        };
        let time = |millis| UNIX_EPOCH.checked_add(Duration::from_millis(millis));
        if !online {
            return Ok(cached(&file, self.clock.now_millis(), ttl)
                .await
                .and_then(time));
        }

        // Separate from downloads. A cancelled owner releases its guard and
        // one waiter takes over, just as for a normal transfer.
        let key = format!("HEAD:{ttl:?}:{}", self.in_flight_key(&file, auth));
        let mut guard = loop {
            match self.in_flight.acquire(&key) {
                Ok(guard) => break guard,
                Err(waiter) => match waiter.wait_for_outcome().await {
                    InFlightOutcome::LastModified(value) => return Ok(value.and_then(time)),
                    InFlightOutcome::Failed(Some(err)) => return Err(err),
                    InFlightOutcome::Failed(None) | InFlightOutcome::Succeeded => continue,
                },
            }
        };
        if let Some(value) = cached(&file, self.clock.now_millis(), ttl).await {
            guard.mark_last_modified(Some(value));
            return Ok(time(value));
        }
        let result = self
            .head_last_modified(&artifact, url, HeadPurpose::Evidence, &creds)
            .await;
        // A server that cannot answer HEAD says nothing about the POM.
        // Preserve the earlier GET evidence for offline callers.
        if matches!(&result, Err(e) if matches!(e.http_status(), Some(405 | 501))) {
            guard.mark_last_modified(None);
            return Ok(None);
        }
        if result.is_ok() || result.as_ref().is_err_and(ArtifactError::is_not_found) {
            let observed = self.clock.now_millis();
            let value = result.as_ref().ok().copied().flatten();
            let _ = with_structure_lock_async(self.location.clone(), move || {
                if let Some(modified) = value {
                    store(&file, observed, modified);
                } else {
                    let _ = std::fs::remove_file(auxiliary_file(&file, KEY));
                }
                Ok(())
            })
            .await;
        }
        match &result {
            Ok(value) => guard.mark_last_modified(*value),
            Err(error) => guard.mark_failed(error.clone()),
        }
        result.map(|value| value.and_then(time))
    }
}
