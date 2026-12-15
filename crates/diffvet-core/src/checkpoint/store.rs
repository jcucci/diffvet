//! Worktree-aware local checkpoint storage under `<git-dir>/diffvet/checkpoints/`.

use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::checkpoint::{
    CHECKPOINT_SCHEMA_VERSION, CHECKPOINTS_SUBDIR, Checkpoint, CheckpointInput,
};
use crate::diff::git::{
    resolve_current_branch, resolve_git_dir, resolve_head_sha, resolve_repo_root,
    snapshot_working_tree,
};
use crate::{Error, Result};

/// Local repository-scoped store for lightweight review checkpoints.
///
/// Checkpoints are persisted under `<git-dir>/diffvet/checkpoints/`, keeping all metadata outside
/// the tracked working tree while isolating checkpoints per git worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointStore {
    repo_root: PathBuf,
    dir: PathBuf,
}

impl CheckpointStore {
    /// Creates a [`CheckpointStore`] rooted at an explicit `repo_root` and checkpoint directory.
    #[must_use]
    pub fn new(repo_root: impl Into<PathBuf>, dir: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: repo_root.into(),
            dir: dir.into(),
        }
    }

    /// Resolves the default `<git-dir>/diffvet/checkpoints/` store for the git repository
    /// containing `start_dir` (supporting subdirectories and git worktrees).
    ///
    /// # Errors
    /// Returns [`Error::NotAGitRepository`] if `start_dir` is not inside a git work tree,
    /// or [`Error::GitCommandFailed`] / [`Error::Io`] if git metadata resolution fails.
    pub fn resolve(start_dir: &Path) -> Result<Self> {
        let repo_root = resolve_repo_root(start_dir)?;
        let git_dir = resolve_git_dir(start_dir)?;
        let dir = git_dir.join("diffvet").join(CHECKPOINTS_SUBDIR);
        Ok(Self::new(repo_root, dir))
    }

    /// Returns the canonical repository root associated with this checkpoint store.
    #[must_use]
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Returns the directory containing persisted checkpoint JSON files.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns the file path for a checkpoint with identifier `id`.
    #[must_use]
    pub fn checkpoint_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Snapshots the current working tree into a lightweight git tree object (without mutating
    /// `HEAD`, the staging index, or working-tree files) and persists a new [`Checkpoint`].
    ///
    /// # Errors
    /// Returns [`Error::GitCommandFailed`] or [`Error::Io`] if snapshotting the working tree fails,
    /// or [`Error::CheckpointStorage`] if writing the checkpoint metadata fails.
    pub fn save(&self, input: &CheckpointInput) -> Result<Checkpoint> {
        let tree_sha = snapshot_working_tree(&self.repo_root)?;
        let branch = resolve_current_branch(&self.repo_root)?;
        let head_sha = resolve_head_sha(&self.repo_root)?;

        let max_existing_ms = self.max_existing_timestamp_ms();

        let now_ms = current_unix_millis();
        let created_at_unix_ms = if now_ms <= max_existing_ms {
            max_existing_ms.saturating_add(1)
        } else {
            now_ms
        };
        let created_at_secs = created_at_unix_ms / 1_000;
        let created_at = format_utc_iso8601(created_at_secs);
        let id = self.allocate_checkpoint_id(created_at_secs, &tree_sha);

        let scope_label = {
            let trimmed = input.scope_label.trim();
            if trimmed.is_empty() {
                "working tree".to_owned()
            } else {
                trimmed.to_owned()
            }
        };

        let checkpoint = Checkpoint {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            id,
            created_at,
            created_at_unix_ms,
            tree_sha,
            branch,
            head_sha,
            scope_label,
            kept_findings: input.kept_findings.clone(),
            comments: input.comments.clone(),
        };

        fs::create_dir_all(&self.dir).map_err(|err| Error::CheckpointStorage {
            path: self.dir.clone(),
            message: err.to_string(),
        })?;

        let path = self.checkpoint_path(&checkpoint.id);
        let mut json =
            serde_json::to_string_pretty(&checkpoint).map_err(|err| Error::CheckpointStorage {
                path: path.clone(),
                message: err.to_string(),
            })?;
        json.push('\n');
        write_atomic(&path, json.as_bytes())?;

        Ok(checkpoint)
    }

    /// Lists all persisted checkpoints ordered newest-first.
    ///
    /// Returns an empty vector if the checkpoint directory does not exist yet.
    ///
    /// # Errors
    /// Returns [`Error::CheckpointStorage`] if the directory cannot be read or any checkpoint
    /// file is unreadable or malformed.
    pub fn list(&self) -> Result<Vec<Checkpoint>> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(Error::CheckpointStorage {
                    path: self.dir.clone(),
                    message: err.to_string(),
                });
            }
        };

        let mut checkpoints = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| Error::CheckpointStorage {
                path: self.dir.clone(),
                message: err.to_string(),
            })?;
            let path = entry.path();
            if !is_checkpoint_json_file(&path) {
                continue;
            }
            checkpoints.push(read_checkpoint_file(&path)?);
        }

        checkpoints.sort_by(|a, b| {
            Reverse(a.created_at_unix_ms)
                .cmp(&Reverse(b.created_at_unix_ms))
                .then_with(|| Reverse(&a.id).cmp(&Reverse(&b.id)))
        });

        Ok(checkpoints)
    }

    /// Loads the most recently saved [`Checkpoint`].
    ///
    /// # Errors
    /// Returns [`Error::NoSavedCheckpoint`] when no checkpoints have been saved yet,
    /// or [`Error::CheckpointStorage`] if reading or parsing fails.
    pub fn latest(&self) -> Result<Checkpoint> {
        let mut checkpoints = self.list()?;
        if checkpoints.is_empty() {
            return Err(Error::NoSavedCheckpoint {
                path: self.dir.clone(),
            });
        }
        Ok(checkpoints.swap_remove(0))
    }

    /// Loads a specific [`Checkpoint`] by its identifier.
    ///
    /// # Errors
    /// Returns [`Error::CheckpointNotFound`] if no checkpoint with `id` exists,
    /// or [`Error::CheckpointStorage`] if `id` is invalid or the file cannot be read/parsed.
    pub fn load(&self, id: &str) -> Result<Checkpoint> {
        if !is_safe_checkpoint_id(id) {
            return Err(Error::CheckpointNotFound {
                id: id.to_owned(),
                path: self.dir.clone(),
            });
        }
        let path = self.checkpoint_path(id);
        if !path.is_file() {
            return Err(Error::CheckpointNotFound {
                id: id.to_owned(),
                path: self.dir.clone(),
            });
        }
        read_checkpoint_file(&path)
    }

    /// Deletes all persisted checkpoint files in this store and returns the number removed.
    ///
    /// # Errors
    /// Returns [`Error::CheckpointStorage`] if the directory cannot be listed or a file
    /// cannot be removed.
    pub fn clear(&self) -> Result<usize> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => {
                return Err(Error::CheckpointStorage {
                    path: self.dir.clone(),
                    message: err.to_string(),
                });
            }
        };

        let mut removed = 0usize;
        for entry in entries {
            let entry = entry.map_err(|err| Error::CheckpointStorage {
                path: self.dir.clone(),
                message: err.to_string(),
            })?;
            let path = entry.path();
            if !is_checkpoint_json_file(&path) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(Error::CheckpointStorage {
                        path,
                        message: err.to_string(),
                    });
                }
            }
        }

        Ok(removed)
    }

    fn max_existing_timestamp_ms(&self) -> u64 {
        #[derive(Deserialize)]
        struct TimestampOnly {
            created_at_unix_ms: u64,
        }

        let Ok(entries) = fs::read_dir(&self.dir) else {
            return 0;
        };

        let mut max_ms = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_checkpoint_json_file(&path) {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path) {
                if let Ok(ts) = serde_json::from_str::<TimestampOnly>(&content) {
                    max_ms = max_ms.max(ts.created_at_unix_ms);
                }
            }
        }
        max_ms
    }

    fn allocate_checkpoint_id(&self, unix_secs: u64, tree_sha: &str) -> String {
        let compact = format_utc_compact(unix_secs);
        let short_tree = tree_sha.get(..7).unwrap_or(tree_sha);
        let base = format!("{compact}-{short_tree}");
        if !self.checkpoint_path(&base).exists() {
            return base;
        }
        for seq in 1u64.. {
            let candidate = format!("{base}-{seq}");
            if !self.checkpoint_path(&candidate).exists() {
                return candidate;
            }
        }
        base
    }
}

fn is_checkpoint_json_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    !name.starts_with('.')
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

fn is_safe_checkpoint_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn read_checkpoint_file(path: &Path) -> Result<Checkpoint> {
    let content = fs::read_to_string(path).map_err(|err| Error::CheckpointStorage {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    serde_json::from_str(&content).map_err(|err| Error::CheckpointStorage {
        path: path.to_path_buf(),
        message: err.to_string(),
    })
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("checkpoint");
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".{file_name}.tmp-{}-{seq}", std::process::id()));

    if let Err(err) = fs::write(&temp_path, bytes) {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::CheckpointStorage {
            path: target.to_path_buf(),
            message: err.to_string(),
        });
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(Error::CheckpointStorage {
            path: target.to_path_buf(),
            message: err.to_string(),
        });
    }

    Ok(())
}

fn current_unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| u64::try_from(dur.as_millis()).unwrap_or(u64::MAX))
}

/// Converts a Unix timestamp in seconds into UTC `(year, month, day, hour, minute, second)`
/// using Howard Hinnant's proleptic Gregorian civil-from-days algorithm (zero external deps).
pub(crate) fn unix_secs_to_utc_parts(unix_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(i64::MAX);
    let secs_of_day = u32::try_from(unix_secs % 86_400).unwrap_or(0);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u32::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    (year, month, day, hour, minute, second)
}

/// Formats `unix_secs` as an RFC-3339 / ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
#[must_use]
pub(crate) fn format_utc_iso8601(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = unix_secs_to_utc_parts(unix_secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Formats `unix_secs` as a compact filesystem-safe UTC timestamp (`YYYYMMDDTHHMMSSZ`).
#[must_use]
pub(crate) fn format_utc_compact(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = unix_secs_to_utc_parts(unix_secs);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::{format_utc_compact, format_utc_iso8601, is_safe_checkpoint_id};

    #[test]
    fn formats_utc_timestamps_accurately_across_epoch_and_leap_years() {
        assert_eq!(format_utc_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_compact(0), "19700101T000000Z");

        // 2000-02-29T12:34:56Z (century leap year)
        assert_eq!(format_utc_iso8601(951_827_696), "2000-02-29T12:34:56Z");
        // 2024-02-29T23:59:59Z (leap day)
        assert_eq!(format_utc_iso8601(1_709_251_199), "2024-02-29T23:59:59Z");
        // 2026-12-14T21:43:27Z
        assert_eq!(format_utc_iso8601(1_797_284_607), "2026-12-14T21:43:27Z");
    }

    #[test]
    fn validates_safe_checkpoint_ids() {
        assert!(is_safe_checkpoint_id("20261214T214327Z-a1b2c3d"));
        assert!(is_safe_checkpoint_id("20261214T214327Z-a1b2c3d-1"));
        assert!(!is_safe_checkpoint_id(""));
        assert!(!is_safe_checkpoint_id("../secret"));
        assert!(!is_safe_checkpoint_id("a/b"));
        assert!(!is_safe_checkpoint_id(".hidden"));
    }
}
