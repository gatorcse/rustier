//! Pure, zero-I/O port of `coursier/versions` (`v0.7.0`).
//!
//! Provides version parsing, total ordering, semantic comparison, version
//! intervals, constraints, `latest.*` selectors, compatibility/reconciliation
//! strategies, module glob matchers, and previous-version helpers.
//!
//! # Examples
//!
//! Parse and compare versions using Coursier's ordering rules:
//!
//! ```
//! use rustier_versions::{Version, VersionConstraint};
//!
//! let rc = Version::new("1.2.0-RC1");
//! let final_ver = Version::new("1.2.0");
//! assert!(rc < final_ver);
//!
//! let constraint = VersionConstraint::parse("[1.0,2.0)");
//! assert!(constraint.interval().contains(&final_ver));
//! assert!(!constraint.interval().contains(&Version::new("2.0.0")));
//! ```
//!
//! Match Maven coordinates with glob patterns:
//!
//! ```
//! use rustier_versions::ModuleMatcher;
//!
//! let matcher = ModuleMatcher::new("org.scala-lang", "*");
//! assert!(matcher.matches("org.scala-lang", "scala-library"));
//! assert!(!matcher.matches("com.example", "demo"));
//! ```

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
pub use compatibility::{AmbiguousSemVerError, ParseCompatibilityError, VersionCompatibility};
pub use constraint::VersionConstraint;
pub use interval::VersionInterval;
pub use latest::Latest;
pub use matcher::{ModuleMatcher, ModuleMatchers};
pub use parse::{ParseVersionError, parse_multi, parse_sub_revision};
pub use previous::previous_stable_version;
pub use reconciliation::ConstraintReconciliation;
pub use version::{Item, Separator, Tag, Version};
