//! High-level async Maven dependency resolution and artifact fetching library
//! ported from Coursier (`Versions`, `Resolve`, `Fetch`).

pub use rustier_cache as cache;
pub use rustier_core as core;
pub use rustier_versions as versions;

#[cfg(test)]
mod tests {
    #[test]
    fn smoke() {
        // Placeholder smoke test for Phase 0 workspace verification.
    }
}
