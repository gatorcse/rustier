use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rustier_core::{Artifact, diagnostic_location};
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::FileCache;
use crate::ArtifactError;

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
    ReuseVerified,
    /// Only check the size of an already trusted local copy.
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

fn inspect(
    path: PathBuf,
    expected: ExpectedArtifact,
    policy: HitPolicy,
) -> Result<Option<VerifiedFile>, VerifiedFileError> {
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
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
        check_file(&path, expected, IntegritySource::Cached)?;
        Verification::Hashed
    };
    Ok(Some(VerifiedFile {
        path,
        verification,
        status: TransferStatus::Present,
        bytes_downloaded: 0,
    }))
}

impl FileCache {
    /// Inspect a Coursier cache path without credential resolution or network access.
    /// A missing file returns `None`. The caller supplies its explicit cache username.
    pub async fn cached_file(
        &self,
        url: &str,
        user: Option<&str>,
        expected: ExpectedArtifact,
        policy: HitPolicy,
    ) -> Result<Option<VerifiedFile>, VerifiedFileError> {
        let path = self.local_file(url, user)?;
        tokio::task::spawn_blocking(move || inspect(path, expected, policy))
            .await
            .map_err(|e| ArtifactError::download_error(format!("cache inspection failed: {e}")))?
    }

    /// Obtain the artifact under an externally supplied size and SHA-256 constraint.
    pub async fn verified_file(
        &self,
        artifact: &Artifact,
        expected: ExpectedArtifact,
        policy: HitPolicy,
    ) -> Result<VerifiedFile, VerifiedFileError> {
        let user = artifact
            .authentication
            .as_ref()
            .and_then(|a| a.user.as_deref());
        self.cached_file(&artifact.url, user, expected, policy)
            .await?
            .ok_or_else(|| {
                ArtifactError::OfflineMiss {
                    file: diagnostic_location(&artifact.url),
                }
                .into()
            })
    }
}
