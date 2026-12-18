//! Non-mutating Cargo workspace snapshot overlay so staged, commit-range, and synthetic
//! `after_content` diffs compile accurately without ever touching working-tree files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::protocol::{AnalyzeFileRequest, AnalyzerOptions, FileStatus, sanitize_safe_rel_path};
use crate::workspace::DiscoveredWorkspace;

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory removed automatically on drop.
#[derive(Debug)]
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> io::Result<Self> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());

        for attempt in 0..128_u64 {
            let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("{prefix}{pid}-{nanos}-{seq}-{attempt}");
            let candidate = base.join(name);
            if let Err(err) = fs::create_dir(&candidate) {
                if err.kind() != io::ErrorKind::AlreadyExists {
                    return Err(err);
                }
            } else {
                return Ok(Self { path: candidate });
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique temporary overlay directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Prepared workspace directory for running `cargo clippy` / `cargo check`.
#[derive(Debug)]
pub struct PreparedWorkspace {
    /// Directory containing the workspace `Cargo.toml` to invoke Cargo on.
    pub exec_workspace_root: PathBuf,
    /// `CARGO_TARGET_DIR` to pass to Cargo so analysis never disturbs user build artifacts.
    pub target_dir: PathBuf,
    /// `true` when an isolated temporary overlay was created.
    pub is_overlay: bool,
    _temp_dir: Option<TempDirGuard>,
}

/// Prepares a Cargo workspace for compilation.
///
/// If every changed file in `ws_files` already matches the file on disk (typical working-tree
/// review), returns an in-place handle using an isolated target directory. Otherwise materializes
/// a temporary overlay copy of `workspace.workspace_root` with `after_content` and deletions
/// applied so working-tree files are never mutated.
///
/// # Errors
/// Returns an [`io::Error`] if creating or populating the temporary overlay fails.
pub fn prepare_workspace(
    workspace: &DiscoveredWorkspace,
    canonical_repo_root: &Path,
    ws_files: &[&AnalyzeFileRequest],
    options: &AnalyzerOptions,
) -> io::Result<PreparedWorkspace> {
    if !needs_overlay(canonical_repo_root, ws_files) {
        let target_dir = resolve_target_dir(workspace, options, None);
        return Ok(PreparedWorkspace {
            exec_workspace_root: workspace.workspace_root.clone(),
            target_dir,
            is_overlay: false,
            _temp_dir: None,
        });
    }

    let temp_dir = TempDirGuard::create("diffvet-rust-overlay-")?;
    let overlay_root = temp_dir
        .path()
        .canonicalize()
        .unwrap_or_else(|_| temp_dir.path().to_path_buf());

    copy_workspace_tree(&workspace.workspace_root, &overlay_root)?;

    for file in ws_files {
        apply_overlay_file(
            file,
            canonical_repo_root,
            &workspace.workspace_root,
            &overlay_root,
        )?;
    }

    let target_dir = resolve_target_dir(workspace, options, Some(&overlay_root));
    Ok(PreparedWorkspace {
        exec_workspace_root: overlay_root,
        target_dir,
        is_overlay: true,
        _temp_dir: Some(temp_dir),
    })
}

fn apply_overlay_file(
    file: &AnalyzeFileRequest,
    canonical_repo_root: &Path,
    workspace_root: &Path,
    overlay_root: &Path,
) -> io::Result<()> {
    let Some(safe_rel) = sanitize_safe_rel_path(&file.path) else {
        return Ok(());
    };
    let abs_in_repo = canonical_repo_root.join(&safe_rel);
    let Ok(rel_in_ws) = abs_in_repo.strip_prefix(workspace_root) else {
        return Ok(());
    };
    let target_path = overlay_root.join(rel_in_ws);
    if !target_path.starts_with(overlay_root) {
        return Ok(());
    }

    match file.status {
        FileStatus::Deleted => {
            if target_path.exists() {
                let _ = fs::remove_file(&target_path);
            }
        }
        FileStatus::Added | FileStatus::Modified | FileStatus::Renamed => {
            if let Some(after) = &file.after_content {
                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&target_path, after)?;
            }
            if file.status == FileStatus::Renamed {
                remove_renamed_old_file(
                    file.old_path.as_deref(),
                    canonical_repo_root,
                    workspace_root,
                    overlay_root,
                    &target_path,
                );
            }
        }
        FileStatus::Binary => {}
    }
    Ok(())
}

fn remove_renamed_old_file(
    old_path: Option<&str>,
    canonical_repo_root: &Path,
    workspace_root: &Path,
    overlay_root: &Path,
    target_path: &Path,
) {
    let Some(old_path) = old_path else {
        return;
    };
    let Some(safe_old_rel) = sanitize_safe_rel_path(old_path) else {
        return;
    };
    let old_abs = canonical_repo_root.join(&safe_old_rel);
    let Ok(old_ws_rel) = old_abs.strip_prefix(workspace_root) else {
        return;
    };
    let old_target = overlay_root.join(old_ws_rel);
    if old_target.starts_with(overlay_root) && old_target != target_path && old_target.exists() {
        let _ = fs::remove_file(&old_target);
    }
}

fn needs_overlay(canonical_repo_root: &Path, ws_files: &[&AnalyzeFileRequest]) -> bool {
    for file in ws_files {
        let Some(safe_rel) = sanitize_safe_rel_path(&file.path) else {
            continue;
        };
        let disk_path = canonical_repo_root.join(&safe_rel);

        match file.status {
            FileStatus::Deleted => {
                if disk_path.exists() {
                    return true;
                }
            }
            FileStatus::Added | FileStatus::Modified | FileStatus::Renamed => {
                if file.status == FileStatus::Renamed
                    && let Some(old_path) = &file.old_path
                    && let Some(safe_old_rel) = sanitize_safe_rel_path(old_path)
                    && safe_old_rel != safe_rel
                    && canonical_repo_root.join(&safe_old_rel).exists()
                {
                    return true;
                }
                if let Some(after) = &file.after_content {
                    match fs::read_to_string(&disk_path) {
                        Ok(on_disk) if on_disk == *after => {}
                        _ => return true,
                    }
                }
            }
            FileStatus::Binary => {}
        }
    }
    false
}

fn resolve_target_dir(
    workspace: &DiscoveredWorkspace,
    options: &AnalyzerOptions,
    overlay_root: Option<&Path>,
) -> PathBuf {
    if let Some(custom) = &options.target_dir {
        let custom_path = PathBuf::from(custom);
        if custom_path.is_absolute() {
            return custom_path;
        }
        return workspace.workspace_root.join(custom_path);
    }
    if let Some(overlay) = overlay_root {
        if workspace.target_directory.is_dir() {
            return workspace.target_directory.join("diffvet-rust-overlay");
        }
        return overlay.join("target");
    }
    workspace.target_directory.join("diffvet-rust")
}

fn should_skip_dir_name(name: &str) -> bool {
    matches!(
        name,
        "target" | ".git" | "node_modules" | ".hg" | ".svn" | "dist" | "bin" | "obj"
    )
}

fn copy_workspace_tree(src_root: &Path, dst_root: &Path) -> io::Result<()> {
    let mut stack = vec![src_root.to_path_buf()];
    while let Some(current_dir) = stack.pop() {
        for entry in fs::read_dir(&current_dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(src_root) else {
                continue;
            };
            if file_type.is_dir() {
                if entry.file_name().to_str().is_some_and(should_skip_dir_name) {
                    continue;
                }
                fs::create_dir_all(dst_root.join(rel))?;
                stack.push(path);
            } else if file_type.is_file() {
                let dst = dst_root.join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&path, &dst)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::fs;

    use super::{TempDirGuard, needs_overlay, prepare_workspace};
    use crate::protocol::{AnalyzeFileRequest, AnalyzerOptions, FileStatus};
    use crate::workspace::DiscoveredWorkspace;

    #[test]
    fn rejects_path_traversal_and_absolute_paths_in_overlay() {
        let sandbox = TempDirGuard::create("diffvet-rust-traversal-test-").expect("temp dir");
        let repo = sandbox.path().join("repo");
        fs::create_dir_all(repo.join("src")).expect("create repo/src");
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("write Cargo.toml");
        fs::write(repo.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");

        let outside_file = sandbox.path().join("outside_secret.rs");
        fs::write(&outside_file, "original").expect("write outside file");

        let canonical_repo = repo.canonicalize().expect("canonicalize repo");
        let ws = DiscoveredWorkspace {
            workspace_root: canonical_repo.clone(),
            target_directory: canonical_repo.join("target"),
            packages: BTreeMap::new(),
            reverse_deps: BTreeMap::new(),
            changed_packages: BTreeSet::new(),
            file_to_package: HashMap::new(),
        };

        let trigger = AnalyzeFileRequest {
            path: "src/lib.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![],
            before_content: Some("pub fn ok() {}\n".to_owned()),
            after_content: Some("pub fn changed() {}\n".to_owned()),
        };
        let traversal = AnalyzeFileRequest {
            path: "../outside_secret.rs".to_owned(),
            old_path: None,
            status: FileStatus::Modified,
            hunks: vec![],
            before_content: None,
            after_content: Some("pwned".to_owned()),
        };
        let abs_delete = AnalyzeFileRequest {
            path: outside_file.to_string_lossy().into_owned(),
            old_path: None,
            status: FileStatus::Deleted,
            hunks: vec![],
            before_content: None,
            after_content: None,
        };

        let prepared = prepare_workspace(
            &ws,
            &canonical_repo,
            &[&trigger, &traversal, &abs_delete],
            &AnalyzerOptions::default(),
        )
        .expect("prepare overlay");
        assert!(prepared.is_overlay);
        assert_eq!(
            fs::read_to_string(&outside_file).expect("outside still readable"),
            "original"
        );
    }

    #[test]
    fn needs_overlay_detects_stale_old_path_on_rename() {
        let sandbox = TempDirGuard::create("diffvet-rust-rename-test-").expect("temp dir");
        let repo = sandbox.path().join("repo");
        fs::create_dir_all(repo.join("src")).expect("create src");
        fs::write(repo.join("src/old_mod.rs"), "pub fn a() {}\n").expect("write old");
        fs::write(repo.join("src/new_mod.rs"), "pub fn a() {}\n").expect("write new");

        let renamed = AnalyzeFileRequest {
            path: "src/new_mod.rs".to_owned(),
            old_path: Some("src/old_mod.rs".to_owned()),
            status: FileStatus::Renamed,
            hunks: vec![],
            before_content: Some("pub fn a() {}\n".to_owned()),
            after_content: Some("pub fn a() {}\n".to_owned()),
        };

        assert!(needs_overlay(&repo, &[&renamed]));
    }
}
