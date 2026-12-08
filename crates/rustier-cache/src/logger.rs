use std::time::Duration;

use rustier_core::Artifact;

/// Progress and event callback interface for [`crate::FileCache`].
#[allow(unused_variables)]
pub trait CacheLogger: Send + Sync {
    fn found_locally(&self, url: &str) {}

    fn checking_artifact(&self, url: &str, artifact: &Artifact) {}

    fn downloading_artifact(&self, url: &str, artifact: &Artifact) {}

    fn download_progress(&self, url: &str, downloaded: u64) {}

    fn downloaded_artifact(&self, url: &str, success: bool) {}

    fn checking_updates(&self, url: &str, current_time_millis: Option<u64>) {}

    fn checking_updates_result(
        &self,
        url: &str,
        current_time_millis: Option<u64>,
        remote_time_millis: Option<u64>,
    ) {
    }

    fn download_length(
        &self,
        url: &str,
        total_length: u64,
        already_downloaded: u64,
        watching: bool,
    ) {
    }

    fn getting_length(&self, url: &str) {}

    fn getting_length_result(&self, url: &str, length: Option<u64>) {}

    fn removed_corrupt_file(&self, url: &str, reason: Option<&str>) {}

    fn rate_limited(&self, url: &str, duration: Duration) {}

    fn init(&self, size_hint: Option<usize>) {}

    fn stop(&self) {}

    fn check_initialized(&self) {}
}

/// Default no-op [`CacheLogger`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NopLogger;

impl CacheLogger for NopLogger {}
