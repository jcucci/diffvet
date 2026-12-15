//! Structured error types for `diffvet-core`.

use std::path::PathBuf;

use crate::config::ConfigError;

/// Structured error type for `diffvet-core` operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Placeholder error returned by scaffolded components not yet implemented.
    #[error("{0} is not yet implemented")]
    NotImplemented(&'static str),

    /// Filesystem or stream I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Target directory is not inside a git work tree.
    #[error("not a git repository: {path}")]
    NotAGitRepository {
        /// Directory inspected for a git repository.
        path: PathBuf,
    },

    /// A `git` subprocess exited with a non-zero status.
    #[error("git command failed (`{command}`): {stderr}")]
    GitCommandFailed {
        /// Human-readable command summary.
        command: String,
        /// Process exit code if available.
        exit_code: Option<i32>,
        /// Captured stderr output (trimmed).
        stderr: String,
    },

    /// A caller-supplied git commit range was empty, malformed, or unresolvable.
    #[error("invalid commit range `{range}`: {reason}")]
    InvalidCommitRange {
        /// Raw commit range string.
        range: String,
        /// Reason the range could not be resolved.
        reason: String,
    },

    /// Failed to parse a unified diff patch.
    #[error("patch parse error at line {line}: {message}")]
    PatchParse {
        /// 1-based line number where the parse error occurred.
        line: usize,
        /// Explanation of the parse failure.
        message: String,
    },

    /// Failed to discover, parse, validate, or scaffold configuration.
    #[error("{0}")]
    Config(#[from] ConfigError),

    /// Failed to initialize a Tree-sitter language pack or query.
    #[error("{0}")]
    Lang(#[from] diffvet_langs::LangError),

    /// No previously compiled gate prompt was found in local storage.
    #[error("no saved gate prompt found at {path}; run a review gate first to compile one")]
    NoSavedPrompt {
        /// Path checked for the last compiled prompt.
        path: PathBuf,
    },

    /// Failed to persist or load a compiled gate prompt from local storage.
    #[error("prompt storage error at {path}: {message}")]
    PromptStorage {
        /// File path involved in the storage failure.
        path: PathBuf,
        /// Explanation of why reading or writing failed.
        message: String,
    },

    /// Failed to deliver a compiled gate prompt to the requested target.
    #[error("failed to deliver prompt to `{target}`: {message}")]
    DeliveryFailed {
        /// Target description (e.g. `clipboard`, `stdout`, `file:<path>`).
        target: String,
        /// Explanation of why delivery failed.
        message: String,
    },

    /// A configured `[aidlc].command_hook` failed to spawn or exited non-zero.
    #[error("prompt command hook failed (`{command}`): {stderr}")]
    CommandHookFailed {
        /// Human-readable command summary.
        command: String,
        /// Process exit code if available.
        exit_code: Option<i32>,
        /// Captured stderr output (trimmed).
        stderr: String,
    },

    /// No local review checkpoint has been saved yet for the repository.
    #[error(
        "no saved review checkpoint found in {path}; save a checkpoint during review before using `--since-last`"
    )]
    NoSavedCheckpoint {
        /// Checkpoint storage directory that was inspected.
        path: PathBuf,
    },

    /// A specifically requested checkpoint ID does not exist in local storage.
    #[error("checkpoint `{id}` not found in {path}")]
    CheckpointNotFound {
        /// Requested checkpoint identifier.
        id: String,
        /// Checkpoint storage directory that was inspected.
        path: PathBuf,
    },

    /// Failed to persist, enumerate, load, or clear local review checkpoints.
    #[error("checkpoint storage error at {path}: {message}")]
    CheckpointStorage {
        /// File or directory path involved in the storage failure.
        path: PathBuf,
        /// Explanation of why reading, writing, or removing failed.
        message: String,
    },

    /// The git tree object recorded by a saved checkpoint is no longer present in the repository.
    #[error(
        "checkpoint `{id}` references missing git tree `{tree_sha}` (it may have been garbage-collected); clear old checkpoints and create a new one"
    )]
    CheckpointTreeMissing {
        /// Identifier of the checkpoint whose tree object could not be resolved.
        id: String,
        /// Git tree SHA recorded in the checkpoint metadata.
        tree_sha: String,
    },
}

/// Convenience result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
