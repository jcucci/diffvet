//! Core library for `diffvet`.
//!
//! Houses the pure, presentation-independent domain model and analysis engine:
//! diff ingestion abstractions, normalized diff types, deterministic smell rules,
//! mechanical churn classifiers, risk-lane ordering, checkpoints, layered TOML
//! configuration, and the AIDLC prompt compiler.

/// Package version of `diffvet-core`.
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Structured error type for `diffvet-core` operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Placeholder error returned by scaffolded components not yet implemented.
    #[error("{0} is not yet implemented")]
    NotImplemented(&'static str),
}

/// Convenience result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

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
