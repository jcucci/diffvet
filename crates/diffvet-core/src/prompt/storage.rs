//! Local persistence for the last compiled AIDLC review gate prompt.
//!
//! Stores prompts under `<git_dir>/diffvet/` when inside a git repository (including worktrees),
//! or `<start_dir>/.diffvet/` outside git repositories, so `diffvet prompt` can print or re-copy
//! the latest compiled prompt at any time.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::find_repo_root;
use crate::diff::git::resolve_git_dir;
use crate::prompt::{CompiledPrompt, GateVerdict};
use crate::{Error, Result};

/// Structured metadata + Markdown filename stored for the last compiled prompt.
pub const LAST_PROMPT_JSON_FILE: &str = "last-prompt.json";

/// Raw Markdown filename mirrored alongside [`LAST_PROMPT_JSON_FILE`] for easy inspection.
pub const LAST_PROMPT_MARKDOWN_FILE: &str = "last-prompt.md";

/// Local repository-scoped store for the most recently compiled gate prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptStore {
    dir: PathBuf,
}

impl PromptStore {
    /// Creates a [`PromptStore`] rooted at an explicit directory.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Resolves the default local storage directory for `start_dir`.
    ///
    /// Resolution order:
    /// 1. `<git_dir>/diffvet` via `git rev-parse --git-dir` (handles standard repos and worktrees),
    /// 2. `<repo_root>/.git/diffvet` when a real `.git` directory exists inside the repo root
    ///    (or a validated `gitdir:` target containing git metadata when `git` is not installed),
    /// 3. `<start_dir>/.diffvet` when not inside a valid git repository.
    #[must_use]
    pub fn resolve(start_dir: &Path) -> Self {
        let git_missing = match resolve_git_dir(start_dir) {
            Ok(git_dir) if git_dir.is_dir() => return Self::new(git_dir.join("diffvet")),
            Err(Error::Io(ref err)) if err.kind() == std::io::ErrorKind::NotFound => true,
            _ => false,
        };

        if let Some(repo_root) = find_repo_root(start_dir) {
            let dot_git = repo_root.join(".git");
            if fs::symlink_metadata(&dot_git).is_ok_and(|meta| meta.file_type().is_dir()) {
                return Self::new(dot_git.join("diffvet"));
            }
            if git_missing && dot_git.is_file() {
                if let Some(worktree_git_dir) = parse_gitdir_file(&repo_root, &dot_git) {
                    if worktree_git_dir.is_dir() && worktree_git_dir.join("HEAD").is_file() {
                        return Self::new(worktree_git_dir.join("diffvet"));
                    }
                }
            }
            return Self::new(repo_root.join(".diffvet"));
        }

        Self::new(start_dir.join(".diffvet"))
    }

    /// Returns the directory containing persisted prompt artifacts.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns the path to the structured JSON file (`last-prompt.json`).
    #[must_use]
    pub fn json_path(&self) -> PathBuf {
        self.dir.join(LAST_PROMPT_JSON_FILE)
    }

    /// Returns the path to the mirrored raw Markdown file (`last-prompt.md`).
    #[must_use]
    pub fn markdown_path(&self) -> PathBuf {
        self.dir.join(LAST_PROMPT_MARKDOWN_FILE)
    }

    /// Persists `prompt` locally (both `last-prompt.json` and `last-prompt.md`) and returns the
    /// path to the saved JSON metadata file.
    ///
    /// # Errors
    /// Returns [`Error::PromptStorage`] if the directory cannot be created, serialization fails,
    /// or atomic file writes fail.
    pub fn save(&self, prompt: &CompiledPrompt) -> Result<PathBuf> {
        fs::create_dir_all(&self.dir).map_err(|err| Error::PromptStorage {
            path: self.dir.clone(),
            message: err.to_string(),
        })?;

        let json_path = self.json_path();
        let mut json =
            serde_json::to_string_pretty(prompt).map_err(|err| Error::PromptStorage {
                path: json_path.clone(),
                message: err.to_string(),
            })?;
        json.push('\n');

        write_atomic(&json_path, json.as_bytes())?;
        write_atomic(&self.markdown_path(), prompt.markdown.as_bytes())?;

        Ok(json_path)
    }

    /// Loads the most recently persisted [`CompiledPrompt`].
    ///
    /// Prefers `last-prompt.json` and falls back to `last-prompt.md` if only a raw Markdown file
    /// is present.
    ///
    /// # Errors
    /// Returns [`Error::NoSavedPrompt`] if no saved prompt exists, or [`Error::PromptStorage`] if
    /// the stored file cannot be read or parsed.
    pub fn load(&self) -> Result<CompiledPrompt> {
        let json_path = self.json_path();
        if json_path.is_file() {
            let content = fs::read_to_string(&json_path).map_err(|err| Error::PromptStorage {
                path: json_path.clone(),
                message: err.to_string(),
            })?;
            return serde_json::from_str(&content).map_err(|err| Error::PromptStorage {
                path: json_path,
                message: err.to_string(),
            });
        }

        let md_path = self.markdown_path();
        if md_path.is_file() {
            let markdown = fs::read_to_string(&md_path).map_err(|err| Error::PromptStorage {
                path: md_path,
                message: err.to_string(),
            })?;
            return Ok(CompiledPrompt {
                verdict: GateVerdict::RequestChanges,
                scope_label: "saved".to_owned(),
                markdown,
                finding_count: 0,
                comment_count: 0,
            });
        }

        Err(Error::NoSavedPrompt { path: json_path })
    }

    /// Deletes persisted prompt files if present, returning `true` if any file was removed.
    ///
    /// # Errors
    /// Returns [`Error::PromptStorage`] if an existing file cannot be deleted.
    pub fn clear(&self) -> Result<bool> {
        let mut removed = false;
        for path in [self.json_path(), self.markdown_path()] {
            match fs::remove_file(&path) {
                Ok(()) => removed = true,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(Error::PromptStorage {
                        path,
                        message: err.to_string(),
                    });
                }
            }
        }
        Ok(removed)
    }
}

fn parse_gitdir_file(repo_root: &Path, dot_git: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(dot_git).ok()?;
    let raw = content.trim().strip_prefix("gitdir:")?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        Some(path)
    } else {
        Some(repo_root.join(path))
    }
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("prompt");
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".{file_name}.tmp-{}-{seq}", std::process::id()));

    if let Err(err) = fs::write(&temp_path, bytes) {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::PromptStorage {
            path: target.to_path_buf(),
            message: err.to_string(),
        });
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::PromptStorage {
            path: target.to_path_buf(),
            message: err.to_string(),
        });
    }

    Ok(())
}
