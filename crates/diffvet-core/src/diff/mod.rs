//! Normalized diff data model, unified diff parser, and [`DiffSource`] implementations.

pub(crate) mod git;
pub mod model;
pub mod parser;
pub mod source;

pub use crate::checkpoint::CheckpointDelta;
pub use model::{DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId};
pub use parser::parse_unified_diff;
pub use source::{CommitRange, DiffSource, Staged, StdinPatch, WorkingTree};
