//! Core library for `diffvet`.
//!
//! Houses the pure, presentation-independent domain model and analysis engine:
//! diff ingestion abstractions, normalized diff types, deterministic smell rules,
//! mechanical churn classifiers, risk-lane ordering, checkpoints, layered TOML
//! configuration, and the AIDLC prompt compiler.

pub mod diff;
pub mod error;

pub use diff::{
    CommitRange, DiffLine, DiffLineKind, DiffSet, DiffSource, FileDiff, FileStatus, Hunk, HunkId,
    Staged, StdinPatch, WorkingTree, parse_unified_diff,
};
pub use error::{Error, Result};

/// Package version of `diffvet-core`.
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::{CRATE_VERSION, Error};

    #[test]
    fn exposes_non_empty_crate_version() {
        assert_ne!(CRATE_VERSION, "");
    }

    #[test]
    fn formats_not_implemented_error() {
        let err = Error::NotImplemented("rule engine");
        assert_eq!(err.to_string(), "rule engine is not yet implemented");
    }
}
