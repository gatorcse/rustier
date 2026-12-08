use std::collections::{HashMap, HashSet};
#[cfg(not(unix))]
use std::fs::TryLockError;
use std::fs::{self, File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

use crate::error::ArtifactError;
use crate::paths::{canonicalize_best_effort, delete_if_symlink, lock_file, structure_lock_file};

static INTRA_PROCESS_CACHE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static INTRA_PROCESS_FILE_LOCKS: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

static SHARED_IN_FLIGHT: LazyLock<Mutex<HashMap<PathBuf, Arc<InFlightRegistry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_mutex_for(cache_dir: &Path) -> Arc<Mutex<()>> {
    let key = canonicalize_best_effort(cache_dir);
    let mut guard = INTRA_PROCESS_CACHE_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn same_file(file: &File, path: &Path) -> bool {
    #[cfg(unix)]
    {
        let Ok(file_meta) = file.metadata() else {
            return false;
        };
        let Ok(path_meta) = fs::metadata(path) else {
            return false;
        };
        file_meta.dev() == path_meta.dev() && file_meta.ino() == path_meta.ino()
    }
    #[cfg(not(unix))]
    {
        file.metadata().is_ok() && path.exists()
    }
}

#[cfg(unix)]
fn fcntl_lock_blocking(file: &File) -> io::Result<()> {
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK as libc::c_short;
    fl.l_whence = libc::SEEK_SET as libc::c_short;
    fl.l_start = 0;
    fl.l_len = 0;
    loop {
        // SAFETY: `file` owns a valid open fd and `fl` is initialized for `F_SETLKW`.
        let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLKW, &fl) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINTR) {
            return Err(err);
        }
    }
}

#[cfg(unix)]
fn fcntl_try_lock(file: &File) -> io::Result<bool> {
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK as libc::c_short;
    fl.l_whence = libc::SEEK_SET as libc::c_short;
    fl.l_start = 0;
    fl.l_len = 0;
    // SAFETY: `file` owns a valid open fd and `fl` is initialized for `F_SETLK`.
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EAGAIN)) {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(unix)]
fn fcntl_unlock(file: &File) -> io::Result<()> {
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_UNLCK as libc::c_short;
    fl.l_whence = libc::SEEK_SET as libc::c_short;
    fl.l_start = 0;
    fl.l_len = 0;
    // SAFETY: `file` owns a valid open fd and `fl` is initialized for `F_SETLK` / `F_UNLCK`.
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn lock_file_blocking(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        fcntl_lock_blocking(file)
    }
    #[cfg(not(unix))]
    {
        file.lock()
    }
}

fn try_lock_file(file: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        fcntl_try_lock(file)
    }
    #[cfg(not(unix))]
    {
        match file.try_lock() {
            Ok(()) => Ok(true),
            Err(TryLockError::WouldBlock) => Ok(false),
            Err(TryLockError::Error(err)) => Err(err),
        }
    }
}

fn unlock_file(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        fcntl_unlock(file)
    }
    #[cfg(not(unix))]
    {
        file.unlock()
    }
}

/// Acquires both the intra-process cache mutex and the cross-process `.structure.lock`
/// file lock around directory creation and lock-file setup.
pub fn with_structure_lock<T>(
    cache_dir: &Path,
    f: impl FnOnce() -> Result<T, ArtifactError>,
) -> Result<T, ArtifactError> {
    let intra = cache_mutex_for(cache_dir);
    let _intra_guard = intra.lock().unwrap_or_else(|e| e.into_inner());
    let lock_file = acquire_structure_lock_file(cache_dir)?;
    let res = f();
    let _ = unlock_file(&lock_file);
    drop(lock_file);
    res
}

/// Async wrapper around [`with_structure_lock`] that runs the blocking lock acquisition and
/// closure on Tokio's blocking thread pool.
pub async fn with_structure_lock_async<T, F>(cache_dir: PathBuf, f: F) -> Result<T, ArtifactError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ArtifactError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || with_structure_lock(&cache_dir, f))
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!(
                "structure lock task panicked or was cancelled: {err}"
            ))
        })?
}

fn acquire_structure_lock_file(cache_dir: &Path) -> Result<File, ArtifactError> {
    let max_attempts = 5u32;
    let mut delay = Duration::from_millis(10);

    for attempt in 1..=max_attempts {
        match acquire_structure_lock_file_once(cache_dir) {
            Ok(file) => return Ok(file),
            Err(err) if attempt < max_attempts && is_transient_structure_err(&err) => {
                std::thread::sleep(delay);
                delay = delay.saturating_mul(2);
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("loop returns on final attempt")
}

fn is_transient_structure_err(err: &ArtifactError) -> bool {
    matches!(
        err,
        ArtifactError::DownloadError {
            retryable: true,
            ..
        }
    )
}

fn acquire_structure_lock_file_once(cache_dir: &Path) -> Result<File, ArtifactError> {
    let lock_path = structure_lock_file(cache_dir);
    for _ in 0..16 {
        fs::create_dir_all(cache_dir)?;
        delete_if_symlink(&lock_path)?;

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        lock_file_blocking(&file)?;

        // Keep `.structure.lock` on disk across releases so POSIX `fcntl` stays bound to the
        // same inode and intra-process `cache_mutex_for` prevents closing a duplicate fd prematurely.
        if same_file(&file, &lock_path) {
            return Ok(file);
        }
        let _ = unlock_file(&file);
    }

    Err(ArtifactError::transient_download_error(format!(
        "failed to acquire stable structure lock at {}",
        lock_path.display()
    )))
}

/// Exclusive cross-process OS lock guard over `<target>.lock`, unlinking the lock file under the
/// cache structure lock before releasing its OS lock.
#[derive(Debug)]
pub struct FileLockGuard {
    cache_dir: PathBuf,
    lock_key: PathBuf,
    file: Option<File>,
    path: PathBuf,
}

fn release_file_lock_sync(cache_dir: &Path, lock_key: &Path, file: File, path: &Path) {
    let _ = with_structure_lock(cache_dir, || {
        if same_file(&file, path) {
            let _ = fs::remove_file(path);
        }
        Ok(())
    });
    let _ = unlock_file(&file);
    drop(file);
    INTRA_PROCESS_FILE_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(lock_key);
}

struct FileLockCleanup {
    cache_dir: PathBuf,
    lock_key: PathBuf,
    file: Option<File>,
    path: PathBuf,
}

impl FileLockCleanup {
    fn run(mut self) {
        if let Some(file) = self.file.take() {
            release_file_lock_sync(&self.cache_dir, &self.lock_key, file, &self.path);
        }
    }
}

impl Drop for FileLockCleanup {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            // Runtime shutdown dropped the queued blocking task without executing `run()`.
            // Close the fd first to release the OS lock before clearing the intra-process key.
            drop(file);
            INTRA_PROCESS_FILE_LOCKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.lock_key);
        }
    }
}

impl FileLockGuard {
    fn take_cleanup(&mut self) -> Option<FileLockCleanup> {
        let file = self.file.take()?;
        Some(FileLockCleanup {
            cache_dir: std::mem::take(&mut self.cache_dir),
            lock_key: std::mem::take(&mut self.lock_key),
            file: Some(file),
            path: std::mem::take(&mut self.path),
        })
    }

    /// Releases `<target>.lock` on Tokio's blocking thread pool.
    pub async fn release(mut self) {
        let Some(cleanup) = self.take_cleanup() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || cleanup.run()).await;
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let Some(cleanup) = self.take_cleanup() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || cleanup.run());
        } else {
            cleanup.run();
        }
    }
}

struct IntraProcessLockReservation {
    key: Option<PathBuf>,
}

impl IntraProcessLockReservation {
    fn take(&mut self) -> PathBuf {
        self.key.take().expect("reservation still held")
    }
}

impl Drop for IntraProcessLockReservation {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            INTRA_PROCESS_FILE_LOCKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
    }
}

/// Attempts a non-blocking cross-process lock for `target_file` under `cache_dir`.
///
/// Returns `Ok(None)` when another process/handle already holds `<target>.lock`.
pub fn try_acquire_file_lock(
    cache_dir: &Path,
    target_file: &Path,
) -> Result<Option<FileLockGuard>, ArtifactError> {
    let lock_path = lock_file(target_file);
    let lock_key = canonicalize_best_effort(&lock_path);
    with_structure_lock(cache_dir, || {
        {
            let mut active = INTRA_PROCESS_FILE_LOCKS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !active.insert(lock_key.clone()) {
                return Ok(None);
            }
        }
        let mut reservation = IntraProcessLockReservation {
            key: Some(lock_key.clone()),
        };

        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        delete_if_symlink(&lock_path)?;
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        if try_lock_file(&file)? {
            if same_file(&file, &lock_path) {
                Ok(Some(FileLockGuard {
                    cache_dir: cache_dir.to_path_buf(),
                    lock_key: reservation.take(),
                    file: Some(file),
                    path: lock_path.clone(),
                }))
            } else {
                let _ = unlock_file(&file);
                Ok(None)
            }
        } else {
            Ok(None)
        }
    })
}

/// Async variant of [`try_acquire_file_lock`] executed on Tokio's blocking thread pool.
pub async fn try_acquire_file_lock_async(
    cache_dir: PathBuf,
    target_file: PathBuf,
) -> Result<Option<FileLockGuard>, ArtifactError> {
    tokio::task::spawn_blocking(move || try_acquire_file_lock(&cache_dir, &target_file))
        .await
        .map_err(|err| {
            ArtifactError::download_error(format!(
                "file lock task panicked or was cancelled: {err}"
            ))
        })?
}

/// Terminal outcome of an active in-process download shared with waiters.
#[derive(Clone, Debug)]
pub enum InFlightOutcome {
    Succeeded,
    Failed(Option<ArtifactError>),
}

/// Notification and completion state shared with tasks waiting on an active in-process download.
#[derive(Debug, Default)]
pub struct InFlightWaiter {
    notify: Notify,
    state: Mutex<Option<InFlightOutcome>>,
}

impl InFlightWaiter {
    /// Returns `Some(outcome)` if the owner finished, or `None` if still running.
    #[must_use]
    pub fn outcome(&self) -> Option<InFlightOutcome> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Waits until the in-flight owner finishes and returns its [`InFlightOutcome`].
    pub async fn wait_for_outcome(&self) -> InFlightOutcome {
        loop {
            let notified = self.notify.notified();
            if let Some(outcome) = self.outcome() {
                return outcome;
            }
            notified.await;
        }
    }
}

/// Coordinates concurrent in-process async downloads of the same URL.
#[derive(Debug, Default)]
pub struct InFlightRegistry {
    active: Mutex<HashMap<String, Arc<InFlightWaiter>>>,
}

impl InFlightRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the process-wide shared registry for `cache_dir` so separate `FileCache` instances
    /// targeting the same directory coalesce in-flight downloads.
    #[must_use]
    pub fn for_cache(cache_dir: &Path) -> Arc<Self> {
        let key = canonicalize_best_effort(cache_dir);
        let mut guard = SHARED_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(guard.entry(key).or_insert_with(|| Arc::new(Self::new())))
    }

    /// Registers `url` as in-flight if idle, or returns the active [`InFlightWaiter`] to await.
    pub fn acquire(self: &Arc<Self>, url: &str) -> Result<InFlightGuard, Arc<InFlightWaiter>> {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(url) {
            return Err(Arc::clone(existing));
        }
        let waiter = Arc::new(InFlightWaiter::default());
        guard.insert(url.to_owned(), Arc::clone(&waiter));
        Ok(InFlightGuard {
            registry: Arc::clone(self),
            url: url.to_owned(),
            waiter,
            outcome: None,
        })
    }
}

/// RAII guard removing the URL from [`InFlightRegistry`] and waking all waiters on drop.
#[derive(Debug)]
pub struct InFlightGuard {
    registry: Arc<InFlightRegistry>,
    url: String,
    waiter: Arc<InFlightWaiter>,
    outcome: Option<InFlightOutcome>,
}

impl InFlightGuard {
    /// Marks this in-flight download as completed successfully before dropping the guard.
    pub fn mark_succeeded(&mut self) {
        self.outcome = Some(InFlightOutcome::Succeeded);
    }

    /// Records a non-retryable terminal error to propagate to concurrent in-process waiters.
    pub fn mark_failed(&mut self, err: ArtifactError) {
        self.outcome = Some(InFlightOutcome::Failed(Some(err)));
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self
            .registry
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.remove(&self.url);
        drop(guard);
        let final_outcome = self.outcome.take().unwrap_or(InFlightOutcome::Failed(None));
        *self.waiter.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(final_outcome);
        self.waiter.notify.notify_waiters();
    }
}
