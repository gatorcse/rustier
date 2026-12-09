use std::future::Future;
use std::path::{Path, PathBuf};

use rustier_cache::{ArtifactError, CacheLogger, FileCache};
use rustier_core::{Artifact, ArtifactFetch, BoxFuture};

/// High-level cache abstraction combining metadata fetching (`ArtifactFetch`) with
/// binary artifact caching (`file`).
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
