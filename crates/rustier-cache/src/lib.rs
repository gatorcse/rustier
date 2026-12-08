//! Async Coursier `v1`-compatible disk cache and HTTP/`file://` fetcher.
//!
//! Designed for strict read/write interoperability with Coursier's local `v1`
//! cache directory, including checksum verification, TTLs, and file locking.

pub use rustier_core as core;

#[cfg(test)]
mod tests {
    #[test]
    fn smoke() {
        // Placeholder smoke test for Phase 0 workspace verification.
    }
}
