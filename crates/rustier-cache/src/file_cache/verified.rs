use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustier_core::{Artifact, diagnostic_location};
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::{FileCache, RetryState};
use crate::ArtifactError;
use crate::credentials::DirectCredentials;
use crate::http::{
    download_response, extract_last_modified, file_mtime_millis, is_gzip_encoded, set_mtime_millis,
    write_checked_file,
};
use crate::locks::{FileLockGuard, try_acquire_file_lock_async, with_structure_lock};
use crate::paths::{auxiliary_file, clear_auxiliary_files, error_file, file_url_to_path};
use tempfile::NamedTempFile;

/// External integrity evidence for one complete artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExpectedArtifact {
    pub size: u64,
    pub sha256: [u8; 32],
}

/// How much to trust an existing local copy. All downloads are hashed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HitPolicy {
    /// Read and hash the file on every hit.
    #[default]
    Strict,
    /// Reuse a previous hash when the file metadata and expectation are unchanged.
    /// This trusts the local cache and a Rustier-specific auxiliary verdict.
    /// Falls back to hashing on non-Unix platforms without stable inode metadata.
    /// Use [`Self::Strict`] if metadata or verdicts might have been forged.
    ReuseVerified,
    /// Only check the size of an already trusted local copy. This cannot
    /// detect same-size corruption. It never creates a digest verdict.
    TrustSize,
}

/// Evidence actually obtained for the returned file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verification {
    /// The bytes were hashed during this operation.
    Hashed,
    /// A matching earlier hash was reused.
    Reused,
    /// Only the file length was checked.
    SizeOnly,
}

/// Whether this call had to publish new content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferStatus {
    Present,
    Downloaded,
    Repaired,
}

/// A local file and its actual verification and transfer outcomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedFile {
    pub path: PathBuf,
    pub verification: Verification,
    pub status: TransferStatus,
    /// Accepted artifact bytes downloaded by this operation, zero on hits.
    pub bytes_downloaded: u64,
}

/// Where the nonmatching bytes were observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegritySource {
    Cached,
    Downloaded,
}

/// Evidence for a size or SHA-256 mismatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrityMismatch {
    pub source: IntegritySource,
    pub expected: ExpectedArtifact,
    /// For an oversize stream, the first observed length exceeding the bound.
    pub observed_size: u64,
    /// Present when the entire byte sequence was hashed.
    pub observed_sha256: Option<[u8; 32]>,
}

impl std::fmt::Display for IntegrityMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?} artifact mismatch: expected {} bytes (SHA-256 {}), observed {} bytes",
            self.source,
            self.expected.size,
            hex::encode(self.expected.sha256),
            self.observed_size
        )?;
        if let Some(hash) = self.observed_sha256 {
            write!(f, " (SHA-256 {})", hex::encode(hash))?;
        }
        Ok(())
    }
}

impl std::error::Error for IntegrityMismatch {}

/// A transport, filesystem or integrity failure during a verified operation.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum VerifiedFileError {
    #[error(transparent)]
    Artifact(#[from] ArtifactError),
    #[error(transparent)]
    Mismatch(#[from] IntegrityMismatch),
}

impl From<io::Error> for VerifiedFileError {
    fn from(error: io::Error) -> Self {
        Self::Artifact(error.into())
    }
}

fn check_file(
    file: &Path,
    expected: ExpectedArtifact,
    source: IntegritySource,
) -> Result<(), VerifiedFileError> {
    let mut reader = fs::File::open(file)?.take(expected.size.saturating_add(1));
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        size += n as u64;
    }
    let sha256 = (size == expected.size).then(|| hash.finalize().into());
    if sha256 != Some(expected.sha256) {
        return Err(IntegrityMismatch {
            source,
            expected,
            observed_size: size,
            observed_sha256: sha256,
        }
        .into());
    }
    Ok(())
}

fn fingerprint(metadata: &fs::Metadata, expected: ExpectedArtifact) -> Option<String> {
    let mtime = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    };
    #[cfg(not(unix))]
    let identity = metadata
        .created()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!(
        "v1:{}:{mtime}:{identity}:{}",
        metadata.len(),
        hex::encode(expected.sha256)
    ))
}

// A same-size replacement can retain both mtime and creation time on Windows.
// Only persist and reuse hashes when the fingerprint includes an inode and ctime.
const CAN_REUSE_VERDICTS: bool = cfg!(unix);

fn verdict_path(path: &Path) -> PathBuf {
    auxiliary_file(path, "rustier-verified-sha256")
}

// A private, atomic optimization. Never rely on Coursier's persisted digest or
// write sidecars alongside direct file:// sources.
fn save_verdict(path: &Path, verdict: &str) -> io::Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().expect("cache file has parent"))?;
    tmp.write_all(verdict.as_bytes())?;
    tmp.persist(verdict_path(path))?;
    Ok(())
}

fn inspect(
    path: PathBuf,
    expected: ExpectedArtifact,
    policy: HitPolicy,
    use_verdict: bool,
) -> Result<Option<VerifiedFile>, VerifiedFileError> {
    for _ in 0..3 {
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !metadata.is_file() {
            return Err(ArtifactError::download_error("Expected a regular cached file").into());
        }
        if metadata.len() != expected.size {
            return Err(IntegrityMismatch {
                source: IntegritySource::Cached,
                expected,
                observed_size: metadata.len(),
                observed_sha256: None,
            }
            .into());
        }
        let verification = if policy == HitPolicy::TrustSize {
            Verification::SizeOnly
        } else {
            let before = fingerprint(&metadata, expected);
            let mut stored = String::new();
            let reusable = use_verdict
                && policy == HitPolicy::ReuseVerified
                && before.is_some()
                && fs::File::open(verdict_path(&path))
                    .and_then(|f| f.take(512).read_to_string(&mut stored))
                    .is_ok()
                && Some(&stored) == before.as_ref();
            let result = if reusable {
                Ok(())
            } else {
                check_file(&path, expected, IntegritySource::Cached)
            };
            // A concurrent Coursier writer may have replaced the path while
            // we were reading. Retry without assigning a hash to another file.
            match fs::metadata(&path) {
                Ok(after) if fingerprint(&after, expected) != before => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(_) => (),
            }
            if let Err(e) = result {
                if use_verdict {
                    let _ = fs::remove_file(verdict_path(&path));
                }
                return Err(e);
            }
            if reusable {
                Verification::Reused
            } else {
                if use_verdict && let Some(verdict) = before {
                    let _ = save_verdict(&path, &verdict);
                }
                Verification::Hashed
            }
        };
        return Ok(Some(VerifiedFile {
            path,
            verification,
            status: TransferStatus::Present,
            bytes_downloaded: 0,
        }));
    }
    Err(ArtifactError::transient_download_error(
        "Cached file changed repeatedly during verification",
    )
    .into())
}

fn blocking_error(err: tokio::task::JoinError) -> ArtifactError {
    ArtifactError::download_error(format!("verified artifact task failed: {err}"))
}

// One queued network chunk at a time, with backpressure on the async producer.
// The blocking reader also lets us bound decoded gzip data and local copies
// with precisely the same operation.
struct Chunks {
    source: tokio::sync::mpsc::Receiver<Vec<u8>>,
    current: io::Cursor<Vec<u8>>,
}
impl Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.current.position() == self.current.get_ref().len() as u64 {
            let Some(chunk) = self.source.blocking_recv() else {
                return Ok(0);
            };
            self.current = io::Cursor::new(chunk);
        }
        self.current.read(buf)
    }
}

fn bounded_copy(
    mut source: impl Read,
    dest: &mut NamedTempFile,
    expected: ExpectedArtifact,
) -> Result<(), VerifiedFileError> {
    let size = io::copy(&mut source.by_ref().take(expected.size), dest)?;
    // Probe for overflow without ever writing an excess byte to disk.
    let excess = source.read(&mut [0])?;
    if size != expected.size || excess != 0 {
        return Err(IntegrityMismatch {
            source: IntegritySource::Downloaded,
            expected,
            observed_size: size.saturating_add(excess as u64),
            observed_sha256: None,
        }
        .into());
    }
    dest.flush()?;
    Ok(())
}

impl FileCache {
    /// Inspect a Coursier cache path without credential resolution or network access.
    /// A missing file returns `None`. The caller supplies its explicit cache username.
    /// A mismatched cache entry is left in place and reported as [`IntegritySource::Cached`].
    pub async fn cached_file(
        &self,
        url: &str,
        user: Option<&str>,
        expected: ExpectedArtifact,
        policy: HitPolicy,
    ) -> Result<Option<VerifiedFile>, VerifiedFileError> {
        let path = self.local_file(url, user)?;
        let use_verdict = CAN_REUSE_VERDICTS
            && (!url.starts_with("file:/") || self.local_artifacts_should_be_cached);
        tokio::task::spawn_blocking(move || inspect(path, expected, policy, use_verdict))
            .await
            .map_err(blocking_error)?
    }

    /// Obtain an artifact by externally supplied size and SHA-256. No POM,
    /// listing, HEAD or checksum requests are required.
    ///
    /// Matching content is immutable for this operation. Cache policies control
    /// whether a missing or corrupt file can be downloaded, without a refresh
    /// check for valid hits. The hit policy never weakens download verification.
    /// Gzip responses must fit the same decoded bound. Their encoded length
    /// can exceed it by up to 12.5% plus 1 KiB for framing and compression overhead.
    /// A failed download leaves the old file untouched. A direct `file:` URL
    /// outside the cache is inspected in place and never repaired.
    ///
    /// ```no_run
    /// use rustier_cache::{ExpectedArtifact, FileCache, HitPolicy, Verification, VerifiedFileError};
    /// use rustier_core::Artifact;
    ///
    /// # async fn restore(cache: &FileCache, artifact: &Artifact, size: u64, sha256: [u8; 32]) -> Result<(), VerifiedFileError> {
    /// let expected = ExpectedArtifact { size, sha256 };
    /// let file = cache.verified_file(artifact, expected, HitPolicy::Strict).await?;
    /// assert_eq!(file.verification, Verification::Hashed);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn verified_file(
        &self,
        artifact: &Artifact,
        expected: ExpectedArtifact,
        policy: HitPolicy,
    ) -> Result<VerifiedFile, VerifiedFileError> {
        self.logger.check_initialized();
        let creds = self.resolve_direct_credentials().await?;
        let artifact = self.with_resolved_artifact_auth(artifact, &creds);
        let url = &artifact.url;
        let user = artifact
            .authentication
            .as_ref()
            .and_then(|a| a.user.as_deref());
        self.logger.checking_artifact(url, &artifact);
        let direct = url.starts_with("file:/") && !self.local_artifacts_should_be_cached;
        let online = !direct && self.allows_download_for(&artifact);
        match self.cached_file(url, user, expected, policy).await {
            Ok(Some(hit)) => {
                self.logger.found_locally(url);
                return Ok(hit);
            }
            // Recheck an unstable file under the writer lock as well as a corrupt one.
            Err(
                VerifiedFileError::Mismatch(_)
                | VerifiedFileError::Artifact(ArtifactError::DownloadError {
                    retryable: true, ..
                }),
            ) if online => (),
            Err(err) => return Err(err),
            Ok(None) if direct => {
                return Err(ArtifactError::NotFound {
                    file: diagnostic_location(url),
                    permanent: None,
                    http_status: None,
                }
                .into());
            }
            Ok(None) if !online => {
                return Err(ArtifactError::OfflineMiss {
                    file: diagnostic_location(url),
                }
                .into());
            }
            Ok(None) => (),
        }
        let path = self.local_file(url, user)?;
        let mut retries = RetryState::new(&self.retry);
        loop {
            let mut delay = Duration::from_millis(10);
            let guard = loop {
                if let Some(lock) =
                    try_acquire_file_lock_async(self.location.clone(), path.clone()).await?
                {
                    break lock;
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_millis(200));
            };
            // Do not accept a peer's success without checking this request's
            // own expectations. Writers can come from other processes.
            let status = match self.cached_file(url, user, expected, policy).await {
                Ok(Some(hit)) => {
                    guard.release().await;
                    self.logger.found_locally(url);
                    return Ok(hit);
                }
                Ok(None) => TransferStatus::Downloaded,
                Err(VerifiedFileError::Mismatch(_)) => TransferStatus::Repaired,
                Err(err) => return Err(err),
            };
            self.logger.downloading_artifact(url, &artifact);
            let guard = Arc::new(guard);
            let result = self
                .transfer_verified(&artifact, &path, expected, &creds, Arc::clone(&guard))
                .await;
            if let Some(lock) = Arc::into_inner(guard) {
                lock.release().await;
            }
            self.logger.downloaded_artifact(url, result.is_ok());
            match result {
                Ok(()) => {
                    return Ok(VerifiedFile {
                        path,
                        verification: Verification::Hashed,
                        status,
                        bytes_downloaded: expected.size,
                    });
                }
                Err(VerifiedFileError::Artifact(error)) => {
                    self.retry_or_fail(url, error, &mut retries).await?
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn transfer_verified(
        &self,
        artifact: &Artifact,
        path: &Path,
        expected: ExpectedArtifact,
        creds: &[DirectCredentials],
        guard: Arc<FileLockGuard>,
    ) -> Result<(), VerifiedFileError> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| ArtifactError::download_error("Cache semaphore closed"))?;
        let url = &artifact.url;
        let parent = path.parent().expect("cache file has parent").to_owned();
        let (temp, mtime) = if url.starts_with("file:/") {
            let src = file_url_to_path(url)?;
            let source = diagnostic_location(url);
            tokio::task::spawn_blocking(move || {
                let mut tmp = NamedTempFile::new_in(parent)?;
                let file = fs::File::open(&src).map_err(|error| match error.kind() {
                    io::ErrorKind::NotFound => ArtifactError::NotFound {
                        file: source,
                        permanent: Some(true),
                        http_status: None,
                    },
                    _ => ArtifactError::from(error),
                })?;
                bounded_copy(file, &mut tmp, expected)?;
                Ok::<_, VerifiedFileError>((tmp, file_mtime_millis(&src)))
            })
            .await
            .map_err(blocking_error)??
        } else {
            let client = self.http_client().await?;
            let params = self.download_params(&client, artifact, path, url, false, creds);
            let (prep, _) = download_response(&params, 0).await?;
            let mut response = prep.response;
            let gzip = is_gzip_encoded(response.headers());
            let mtime = extract_last_modified(response.headers());
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let writer = tokio::task::spawn_blocking(move || {
                let mut tmp = NamedTempFile::new_in(parent)?;
                let chunks = Chunks {
                    source: rx,
                    current: io::Cursor::default(),
                };
                if gzip {
                    bounded_copy(
                        flate2::read::MultiGzDecoder::new(chunks),
                        &mut tmp,
                        expected,
                    )?;
                } else {
                    bounded_copy(chunks, &mut tmp, expected)?;
                }
                Ok::<_, VerifiedFileError>(tmp)
            });
            self.logger.download_length(url, expected.size, 0, false);
            // The decoded bound alone won't stop a stream of empty gzip members.
            let gzip_limit = expected
                .size
                .saturating_add(expected.size / 8)
                .saturating_add(1024);
            let mut count = 0u64;
            loop {
                let chunk = match tokio::select! {
                    () = tx.closed() => break,
                    chunk = response.chunk() => chunk,
                } {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => break,
                    Err(e) => {
                        drop(tx);
                        let _ = writer.await;
                        return Err(ArtifactError::transient_download_error(format!(
                            "Stream error for {}: {}",
                            diagnostic_location(url),
                            e.without_url()
                        ))
                        .into());
                    }
                };
                count = count.saturating_add(chunk.len() as u64);
                if gzip && count > gzip_limit {
                    drop(tx);
                    let _ = writer.await;
                    return Err(ArtifactError::download_error(format!(
                        "Gzip response for {} exceeded {gzip_limit} encoded bytes",
                        diagnostic_location(url)
                    ))
                    .into());
                }
                if tx.send(chunk.to_vec()).await.is_err() {
                    break;
                }
                self.logger.download_progress(url, count);
            }
            drop(tx);
            (writer.await.map_err(blocking_error)??, mtime)
        };

        let file = path.to_owned();
        let location = self.location.clone();
        let url = url.clone();
        let now = self.clock.now_millis();
        // Move the writer lock into the task. Cancellation cannot leave a
        // detached publication racing a new owner of the same destination.
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            check_file(temp.path(), expected, IntegritySource::Downloaded)?;
            if let Some(lm) = mtime {
                set_mtime_millis(temp.path(), lm);
            }
            with_structure_lock(&location, || {
                temp.persist(&file).map_err(|e| e.error)?;
                let _ = clear_auxiliary_files(&file);
                let _ = fs::remove_file(error_file(&file));
                write_checked_file(&file, &url, now, true)?;
                Ok(())
            })?;
            if CAN_REUSE_VERDICTS
                && let Ok(meta) = fs::metadata(&file)
                && let Some(verdict) = fingerprint(&meta, expected)
            {
                let _ = save_verdict(&file, &verdict);
            }
            Ok::<_, VerifiedFileError>(())
        })
        .await
        .map_err(blocking_error)?
    }
}
