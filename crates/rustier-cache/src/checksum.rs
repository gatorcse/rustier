use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::str::FromStr;
use std::time::SystemTime;

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tempfile::NamedTempFile;

use crate::error::{ArtifactError, CacheParseError};
use crate::locks::with_structure_lock;
use crate::paths::{auxiliary_file, normalize_lexical};

/// Digest algorithm used for artifact checksum verification.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ChecksumAlgorithm {
    Md5,
    Sha1,
    Sha256,
    Sha512,
    Other(String),
}

impl ChecksumAlgorithm {
    /// Returns the canonical Coursier checksum algorithm identifier
    /// (`"MD5"`, `"SHA-1"`, `"SHA-256"`, `"SHA-512"`, or custom name).
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha512 => "SHA-512",
            Self::Other(s) => s,
        }
    }

    fn normalize(input: &str) -> Self {
        let trimmed = input.trim();
        let compact: String = trimmed
            .to_ascii_lowercase()
            .chars()
            .filter(|&c| c != '-')
            .collect();
        match compact.as_str() {
            "md5" => Self::Md5,
            "sha1" => Self::Sha1,
            "sha256" => Self::Sha256,
            "sha512" => Self::Sha512,
            _ => Self::Other(trimmed.to_owned()),
        }
    }
}

impl fmt::Display for ChecksumAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ChecksumAlgorithm {
    type Err = CacheParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(CacheParseError::InvalidChecksumAlgorithm {
                value: s.to_owned(),
            });
        }
        Ok(Self::normalize(trimmed))
    }
}

impl From<&str> for ChecksumAlgorithm {
    fn from(s: &str) -> Self {
        Self::normalize(s)
    }
}

impl From<String> for ChecksumAlgorithm {
    fn from(s: String) -> Self {
        Self::normalize(&s)
    }
}

/// Checksum a downloaded file is expected to satisfy (passed directly by the caller).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExpectedChecksum {
    pub algorithm: ChecksumAlgorithm,
    pub value: String,
}

impl ExpectedChecksum {
    #[must_use]
    pub fn new(algorithm: impl Into<ChecksumAlgorithm>, value: impl Into<String>) -> Self {
        Self {
            algorithm: algorithm.into(),
            value: value.into(),
        }
    }

    #[must_use]
    pub fn md5(value: impl Into<String>) -> Self {
        Self::new(ChecksumAlgorithm::Md5, value)
    }

    #[must_use]
    pub fn sha1(value: impl Into<String>) -> Self {
        Self::new(ChecksumAlgorithm::Sha1, value)
    }

    #[must_use]
    pub fn sha256(value: impl Into<String>) -> Self {
        Self::new(ChecksumAlgorithm::Sha256, value)
    }

    #[must_use]
    pub fn sha512(value: impl Into<String>) -> Self {
        Self::new(ChecksumAlgorithm::Sha512, value)
    }

    /// Lowercased, trimmed hex digest string.
    #[must_use]
    pub fn normalized_value(&self) -> String {
        self.value.trim().to_ascii_lowercase()
    }
}

/// Canonical checksum name matching `Artifact::checksum_urls` keys.
#[must_use]
pub fn normalize_checksum_name(sum_type: &str) -> String {
    ChecksumAlgorithm::normalize(sum_type).as_str().to_owned()
}

/// Parses `COURSIER_CHECKSUMS` comma-separated value (e.g. `"SHA-256,SHA-1,none"`),
/// preserving order and deduplicating.
#[must_use]
pub fn parse_checksums_env(input: &str) -> Vec<Option<ChecksumAlgorithm>> {
    let mut out = Vec::new();
    for raw in input.split(',') {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let compact: String = trimmed
            .to_ascii_lowercase()
            .chars()
            .filter(|&c| c != '-')
            .collect();
        let entry = match compact.as_str() {
            "none" => None,
            _ => Some(ChecksumAlgorithm::normalize(trimmed)),
        };
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    out
}

/// Default Coursier checksum list (`[Some(ChecksumAlgorithm::Sha1), None]`).
#[must_use]
pub fn default_checksums() -> Vec<Option<ChecksumAlgorithm>> {
    vec![Some(ChecksumAlgorithm::Sha1), None]
}

const VALID_HEX_LENGTHS: [usize; 4] = [32, 40, 64, 128];

fn is_hex_lower(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn find_hex_checksum(candidates: impl Iterator<Item = String>) -> Option<Vec<u8>> {
    for raw in candidates {
        if VALID_HEX_LENGTHS.contains(&raw.len())
            && is_hex_lower(&raw)
            && let Some(bytes) = decode_hex(&raw)
        {
            return Some(bytes);
        }
    }
    None
}

/// Decodes an even-length lowercase/uppercase hex string into raw digest bytes.
#[must_use]
pub fn decode_hex(hex_str: &str) -> Option<Vec<u8>> {
    hex::decode(hex_str).ok()
}

/// Formats raw digest bytes as lowercase hexadecimal.
#[must_use]
pub fn digest_hex(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

/// Parses textual checksum file content (plain hex, `<hex>  <file>`, `SHA1(file)= <hex>`, etc.).
#[must_use]
pub fn parse_checksum(content: &str) -> Option<Vec<u8>> {
    let lines: Vec<&str> = content.lines().collect();

    // First try stripping all whitespace on each line (covers plain hex and space-grouped hex).
    let line_stripped = lines.iter().map(|line| {
        line.to_ascii_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    });
    if let Some(found) = find_hex_checksum(line_stripped) {
        return Some(found);
    }

    // Then try whitespace-separated tokens per line (`<hex>  filename` or `SHA1(f)= <hex>`).
    let tokens = lines.iter().flat_map(|line| {
        line.split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>()
    });
    if let Some(found) = find_hex_checksum(tokens) {
        return Some(found);
    }

    // Finally concatenate hex-only tokens per line (`AA BB CC ...` alongside filename? No, just hex tokens).
    let joined_hex_tokens = lines.iter().map(|line| {
        line.split_whitespace()
            .map(str::to_ascii_lowercase)
            .filter(|tok| !tok.is_empty() && is_hex_lower(tok))
            .collect::<String>()
    });
    find_hex_checksum(joined_hex_tokens)
}

/// Parses either a raw binary digest (16/20/32/64 bytes) or a UTF-8 checksum text file.
#[must_use]
pub fn parse_raw_checksum(content: &[u8]) -> Option<Vec<u8>> {
    if matches!(content.len(), 16 | 20 | 32 | 64) {
        // Guard against 32/64-byte ASCII hex files mistakenly treated as raw binary:
        // if every byte is ASCII hex (or trailing newline/space around hex), parse as text first!
        if let Ok(as_str) = std::str::from_utf8(content)
            && let Some(parsed) = parse_checksum(as_str)
        {
            return Some(parsed);
        }
        return Some(content.to_vec());
    }

    let s = std::str::from_utf8(content).ok()?;
    parse_checksum(s)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl FileStamp {
    fn from_metadata(meta: &Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            dev: meta.dev(),
            #[cfg(unix)]
            ino: meta.ino(),
        }
    }
}

/// Computes the cryptographic digest of `file` using `sum_type` (`MD5`, `SHA-1`, `SHA-256`, `SHA-512`).
pub fn compute_digest(sum_type: &str, file: &Path) -> Result<Vec<u8>, ArtifactError> {
    let mut f = File::open(file)?;
    compute_digest_from_file(sum_type, &mut f)
}

fn compute_digest_from_file(sum_type: &str, f: &mut File) -> Result<Vec<u8>, ArtifactError> {
    let norm = normalize_checksum_name(sum_type);
    let mut buf = vec![0u8; 64 * 1024];

    enum Hasher {
        Md5(Md5),
        Sha1(Sha1),
        Sha256(Sha256),
        Sha512(Sha512),
    }

    let mut hasher = match norm.as_str() {
        "MD5" => Hasher::Md5(Md5::new()),
        "SHA-1" => Hasher::Sha1(Sha1::new()),
        "SHA-256" => Hasher::Sha256(Sha256::new()),
        "SHA-512" => Hasher::Sha512(Sha512::new()),
        other => {
            return Err(ArtifactError::download_error(format!(
                "Unsupported checksum algorithm: {other}"
            )));
        }
    };

    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        match &mut hasher {
            Hasher::Md5(h) => h.update(&buf[..n]),
            Hasher::Sha1(h) => h.update(&buf[..n]),
            Hasher::Sha256(h) => h.update(&buf[..n]),
            Hasher::Sha512(h) => h.update(&buf[..n]),
        }
    }

    Ok(match hasher {
        Hasher::Md5(h) => h.finalize().to_vec(),
        Hasher::Sha1(h) => h.finalize().to_vec(),
        Hasher::Sha256(h) => h.finalize().to_vec(),
        Hasher::Sha512(h) => h.finalize().to_vec(),
    })
}

/// Computes or reads cached raw digest bytes stored in `.<name>__<sum>.computed` inside `cache_dir`.
pub fn persisted_digest(
    cache_dir: &Path,
    sum_type: &str,
    local_file: &Path,
) -> Result<Vec<u8>, ArtifactError> {
    let cache_canon = fs::canonicalize(cache_dir).unwrap_or_else(|_| normalize_lexical(cache_dir));
    let file_canon = fs::canonicalize(local_file).unwrap_or_else(|_| normalize_lexical(local_file));
    let is_in_cache = file_canon.starts_with(&cache_canon);

    if !is_in_cache {
        return compute_digest(sum_type, local_file);
    }

    let cache_file = auxiliary_file(local_file, &format!("{sum_type}.computed"));
    let cached = with_structure_lock(cache_dir, || {
        let Ok(bytes) = fs::read(&cache_file) else {
            return Ok(None);
        };
        if bytes.is_empty() {
            let _ = fs::remove_file(&cache_file);
            return Ok(None);
        }
        let cache_mtime = fs::metadata(&cache_file)
            .ok()
            .and_then(|m| m.modified().ok());
        let file_mtime = fs::metadata(local_file)
            .ok()
            .and_then(|m| m.modified().ok());
        if let (Some(cm), Some(fm)) = (cache_mtime, file_mtime)
            && cm < fm
        {
            let _ = fs::remove_file(&cache_file);
            return Ok(None);
        }
        Ok(Some(bytes))
    })?;
    if let Some(bytes) = cached {
        return Ok(bytes);
    }

    let mut f = File::open(local_file)?;
    let opened_stamp = FileStamp::from_metadata(&f.metadata()?);
    let bytes = compute_digest_from_file(sum_type, &mut f)?;
    drop(f);

    let _ = with_structure_lock(cache_dir, || {
        let Ok(cur_meta) = fs::metadata(local_file) else {
            return Ok(());
        };
        if FileStamp::from_metadata(&cur_meta) != opened_stamp {
            return Ok(());
        }
        if let Some(parent) = cache_file.parent() {
            let _ = fs::create_dir_all(parent);
            if let Ok(mut tmp) = NamedTempFile::new_in(parent)
                && std::io::Write::write_all(&mut tmp, &bytes).is_ok()
            {
                match tmp.persist_noclobber(&cache_file) {
                    Ok(_) => {}
                    Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(_) => {}
                }
            }
        }
        Ok(())
    });
    Ok(bytes)
}
