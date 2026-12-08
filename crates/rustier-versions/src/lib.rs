//! Pure, zero-I/O port of `coursier/versions` (`v0.7.0`).
//!
//! Provides version parsing, total ordering, semantic comparison, version
//! intervals, constraints, `latest.*` selectors, compatibility/reconciliation
//! strategies, module glob matchers, and previous-version helpers.

pub mod big_uint;
pub mod compatibility;
pub mod constraint;
pub mod interval;
pub mod latest;
pub mod matcher;
pub mod parse;
pub mod previous;
pub mod reconciliation;
pub mod version;

pub use big_uint::BigUint;
pub use compatibility::{AmbiguousSemVerError, VersionCompatibility};
pub use constraint::VersionConstraint;
pub use interval::VersionInterval;
pub use latest::Latest;
pub use matcher::{ModuleMatcher, ModuleMatchers};
pub use parse::VersionParse;
pub use previous::previous_stable_version;
pub use reconciliation::ConstraintReconciliation;
pub use version::{Item, Separator, Tag, Tokenizer, Version};
