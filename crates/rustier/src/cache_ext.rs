use std::future::Future;
use std::path::{Path, PathBuf};

use rustier_cache::{ArtifactError, CacheLogger, FileCache};
use rustier_core::{Artifact, ArtifactFetch, BoxFuture};

/// Text metadata and optional progress reporting for [`Resolve`](crate::Resolve)
/// and [`Versions`](crate::Versions).
///
/// Implement [`ArtifactFetch`] and this trait to serve POMs, version listings
/// and other metadata from memory. No file download or storage path is needed.
/// Existing [`Cache`] implementations already implement this trait through a
/// blanket implementation that forwards [`Cache::logger`].
///
/// This trait is dyn-compatible. The builders take a concrete provider by
/// value. Version queries can borrow data through that provider. Resolution
/// runs need a `Clone + 'static` provider because the batch fetcher owns copies.
/// Use shared state inside the provider to keep clones inexpensive.
///
/// ```
/// use std::collections::HashMap;
/// use std::sync::Arc;
/// use rustier::{Artifact, MetadataCache, RepositoryError, Resolve, Versions};
/// use rustier::core::{ArtifactFetch, BoxFuture};
///
/// #[derive(Clone)]
/// struct Memory(Arc<HashMap<String, String>>);
///
/// impl ArtifactFetch for Memory {
///     fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
///         Box::pin(async move {
///             self.0.get(&artifact.url).cloned()
///                 .ok_or(RepositoryError::NotFound(artifact.url))
///         })
///     }
/// }
///
/// impl MetadataCache for Memory {}
///
/// let metadata = Memory(Arc::default());
/// let resolve = Resolve::with_cache(metadata.clone());
/// let versions = Versions::with_cache(metadata);
/// ```
///
/// To download files with a separate cache, pass the resolver and an
/// [`Artifacts`](crate::Artifacts) builder to [`Fetch::from_parts`](crate::Fetch::from_parts).
pub trait MetadataCache: ArtifactFetch {
    /// Optional logger bracketed by `init` and `stop` during metadata operations.
    fn metadata_logger(&self) -> Option<&dyn CacheLogger> {
        None
    }
}

impl<C: Cache + ?Sized> MetadataCache for C {
    fn metadata_logger(&self) -> Option<&dyn CacheLogger> {
        self.logger()
    }
}

/// High-level cache combining metadata fetching with binary artifact downloads.
///
/// Implement this trait for a full cache. For a metadata-only provider, implement
/// [`MetadataCache`] instead. Existing full caches can keep their [`Self::logger`]
/// implementation unchanged.
pub trait Cache: ArtifactFetch + Send + Sync {
    /// Ensures `artifact` is available on disk and returns its local path.
    fn file<'a>(&'a self, artifact: &'a Artifact) -> BoxFuture<'a, Result<PathBuf, ArtifactError>>;

    /// Optional progress/event logger associated with this cache.
    fn logger(&self) -> Option<&dyn CacheLogger> {
        None
    }

    /// Optional root directory on disk for caches backed by the filesystem.
    fn location(&self) -> Option<&Path> {
        None
    }
}

impl Cache for FileCache {
    fn file<'a>(&'a self, artifact: &'a Artifact) -> BoxFuture<'a, Result<PathBuf, ArtifactError>> {
        Box::pin(async move { FileCache::file(self, artifact).await })
    }

    fn logger(&self) -> Option<&dyn CacheLogger> {
        Some(&**FileCache::logger(self))
    }

    fn location(&self) -> Option<&Path> {
        Some(FileCache::location(self))
    }
}

struct StopLoggerOnDrop<'a>(Option<&'a dyn CacheLogger>);

impl Drop for StopLoggerOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(logger) = self.0 {
            logger.stop();
        }
    }
}

/// Brackets an async operation with `logger.init(size_hint)` and `logger.stop()`.
pub(crate) async fn with_logger<T, Fut: Future<Output = T>>(
    logger: Option<&dyn CacheLogger>,
    size_hint: Option<usize>,
    fut: Fut,
) -> T {
    if let Some(l) = logger {
        l.init(size_hint);
    }
    let _guard = StopLoggerOnDrop(logger);
    fut.await
}
