//! Thin, deterministic `git` subprocess helpers for diff ingestion and blob loading.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::DiffAlgorithm;
use crate::diff::parser::{BINARY_CHECK_BYTES, is_binary_bytes};
use crate::{Error, Result};

/// Computes the empty tree object hash for `repo_root` (works for both SHA-1 and SHA-256 repos)
/// without writing to the git object database.
pub(crate) fn empty_tree_hash(repo_root: &Path) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["hash-object", "-t", "tree", "--stdin"])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(Error::GitCommandFailed {
            command: "git hash-object -t tree --stdin".to_owned(),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Common `git` configuration flags that guarantee uniform, parseable diff output
/// regardless of the user's global `~/.gitconfig`.
const GIT_DIFF_CONFIG_ARGS: &[&str] = &[
    "-c",
    "color.ui=never",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "diff.renames=true",
];

/// Common `git diff` flags used across all git-backed [`DiffSource`](super::DiffSource)s.
const GIT_DIFF_FLAGS: &[&str] = &[
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--indent-heuristic",
    "-M",
];

/// Builds the complete `git` argument list for deterministic diff ingestion.
fn build_git_diff_args<'a>(algorithm: DiffAlgorithm, extra_args: &[&'a str]) -> Vec<&'a str> {
    let mut args = Vec::with_capacity(
        GIT_DIFF_CONFIG_ARGS.len() + 1 + GIT_DIFF_FLAGS.len() + 1 + extra_args.len(),
    );
    args.extend_from_slice(GIT_DIFF_CONFIG_ARGS);
    args.push("diff");
    args.extend_from_slice(GIT_DIFF_FLAGS);
    args.push(algorithm.as_git_flag());
    args.extend_from_slice(extra_args);
    args
}

/// Resolves the canonical repository root containing `dir`.
pub(crate) fn resolve_repo_root(dir: &Path) -> Result<PathBuf> {
    let output = run_git_raw(dir, &["rev-parse", "--show-toplevel"])?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.contains("not a git repository") || stderr.contains("not in a git directory") {
            return Err(Error::NotAGitRepository {
                path: dir.to_path_buf(),
            });
        }
        return Err(Error::GitCommandFailed {
            command: "git rev-parse --show-toplevel".to_owned(),
            exit_code: output.status.code(),
            stderr,
        });
    }

    let raw = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    Ok(bytes_to_path(raw.to_vec()))
}

/// Resolves the git metadata directory (`.git` or the worktree-specific gitdir) for `dir`.
pub(crate) fn resolve_git_dir(dir: &Path) -> Result<PathBuf> {
    let output = run_git_raw(dir, &["rev-parse", "--git-dir"])?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.contains("not a git repository") || stderr.contains("not in a git directory") {
            return Err(Error::NotAGitRepository {
                path: dir.to_path_buf(),
            });
        }
        return Err(Error::GitCommandFailed {
            command: "git rev-parse --git-dir".to_owned(),
            exit_code: output.status.code(),
            stderr,
        });
    }

    let raw = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let git_dir = bytes_to_path(raw.to_vec());
    if git_dir.is_absolute() {
        Ok(git_dir)
    } else {
        Ok(dir.join(git_dir))
    }
}

/// Returns `true` if `HEAD` resolves to a valid commit in `repo_root`.
pub(crate) fn has_head_commit(repo_root: &Path) -> Result<bool> {
    let output = run_git_raw(repo_root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    Ok(output.status.success())
}

/// Resolves the current `HEAD` commit SHA, or `None` when the repository has no commits yet.
pub(crate) fn resolve_head_sha(repo_root: &Path) -> Result<Option<String>> {
    let output = run_git_raw(repo_root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    if !output.status.success() {
        return Ok(None);
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((!sha.is_empty()).then_some(sha))
}

/// Resolves the current branch name (`HEAD` symbolic ref), or `None` when `HEAD` is detached.
pub(crate) fn resolve_current_branch(repo_root: &Path) -> Result<Option<String>> {
    let output = run_git_raw(repo_root, &["symbolic-ref", "--short", "HEAD"])?;
    if !output.status.success() {
        return Ok(None);
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((!branch.is_empty()).then_some(branch))
}

/// Resolves the path to the active git index file for `repo_root` (worktree-aware).
pub(crate) fn resolve_git_index_path(repo_root: &Path) -> Result<PathBuf> {
    let output = run_git_raw(repo_root, &["rev-parse", "--git-path", "index"])?;
    if !output.status.success() {
        return Err(Error::GitCommandFailed {
            command: "git rev-parse --git-path index".to_owned(),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    let raw = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let path = bytes_to_path(raw.to_vec());
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(repo_root.join(path))
    }
}

/// RAII guard for a disposable temporary `GIT_INDEX_FILE` stored inside a private (`0700`)
/// directory outside the working tree.
struct TempIndexGuard {
    dir: PathBuf,
    index_path: PathBuf,
}

impl TempIndexGuard {
    fn new(label: &str) -> Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let base = std::env::temp_dir();

        for _ in 0..128 {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |dur| dur.as_nanos());
            let dir = base.join(format!("diffvet-{label}-{pid}-{nanos:x}-{seq}"));
            match create_private_dir(&dir) {
                Ok(()) => {
                    let index_path = dir.join("index");
                    return Ok(Self { dir, index_path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(Error::Io(err)),
            }
        }

        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to allocate unique temporary index directory",
        )))
    }

    fn path(&self) -> &Path {
        &self.index_path
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

/// Captures a lightweight git tree object representing the current working tree
/// (tracked, staged, and untracked non-ignored files) via a temporary `GIT_INDEX_FILE`
/// without mutating `HEAD`, the real staging index, or any working-tree files.
pub(crate) fn snapshot_working_tree(repo_root: &Path) -> Result<String> {
    let temp_index = TempIndexGuard::new("snapshot")?;
    let real_index = resolve_git_index_path(repo_root)?;
    if real_index.is_file() {
        std::fs::copy(&real_index, temp_index.path())?;
    }

    let add_output = run_git_with_index(repo_root, temp_index.path(), &["add", "-A"])?;
    if !add_output.status.success() {
        return Err(Error::GitCommandFailed {
            command: "git add -A (temporary checkpoint index)".to_owned(),
            exit_code: add_output.status.code(),
            stderr: String::from_utf8_lossy(&add_output.stderr)
                .trim()
                .to_owned(),
        });
    }

    let tree_output = run_git_with_index(repo_root, temp_index.path(), &["write-tree"])?;
    if !tree_output.status.success() {
        return Err(Error::GitCommandFailed {
            command: "git write-tree (temporary checkpoint index)".to_owned(),
            exit_code: tree_output.status.code(),
            stderr: String::from_utf8_lossy(&tree_output.stderr)
                .trim()
                .to_owned(),
        });
    }

    let tree_sha = String::from_utf8_lossy(&tree_output.stdout)
        .trim()
        .to_owned();
    if tree_sha.is_empty() {
        return Err(Error::GitCommandFailed {
            command: "git write-tree (temporary checkpoint index)".to_owned(),
            exit_code: tree_output.status.code(),
            stderr: "git write-tree returned an empty tree hash".to_owned(),
        });
    }
    Ok(tree_sha)
}

/// Returns `true` when `tree_sha` exists in `repo_root`'s object database and is a tree object.
pub(crate) fn verify_tree_object(repo_root: &Path, tree_sha: &str) -> Result<bool> {
    if tree_sha.is_empty() || tree_sha.starts_with('-') {
        return Ok(false);
    }
    let output = run_git_raw(repo_root, &["cat-file", "-t", tree_sha])?;
    if !output.status.success() {
        return Ok(false);
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "tree")
}

/// Raw delta output computed between a saved checkpoint tree object and the current working tree.
pub(crate) struct TreeDeltaRaw {
    /// Unified diff bytes for all paths present in `tree_sha` (modified or deleted in working tree).
    pub patch_bytes: Vec<u8>,
    /// Repository-relative paths present in the current working tree that did not exist in `tree_sha`,
    /// paired with whether each path is currently untracked in the real git index.
    pub added_paths: Vec<(PathBuf, bool)>,
}

/// Computes the diff between a saved git tree (`tree_sha`) and the current working tree
/// using a disposable temporary index seeded with `git read-tree <tree_sha>`, without
/// mutating the real index or writing any objects to `.git/objects`.
pub(crate) fn diff_tree_against_working_tree(
    repo_root: &Path,
    tree_sha: &str,
    algorithm: DiffAlgorithm,
) -> Result<TreeDeltaRaw> {
    let temp_index = TempIndexGuard::new("delta")?;

    let read_output = run_git_with_index(repo_root, temp_index.path(), &["read-tree", tree_sha])?;
    if !read_output.status.success() {
        return Err(Error::GitCommandFailed {
            command: format!("git read-tree {tree_sha}"),
            exit_code: read_output.status.code(),
            stderr: String::from_utf8_lossy(&read_output.stderr)
                .trim()
                .to_owned(),
        });
    }

    let diff_args = build_git_diff_args(algorithm, &[tree_sha, "--"]);

    let diff_output = run_git_with_index(repo_root, temp_index.path(), &diff_args)?;
    if !diff_output.status.success() {
        return Err(Error::GitCommandFailed {
            command: format!("git {}", diff_args.join(" ")),
            exit_code: diff_output.status.code(),
            stderr: String::from_utf8_lossy(&diff_output.stderr)
                .trim()
                .to_owned(),
        });
    }

    let others_args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let others_output = run_git_with_index(repo_root, temp_index.path(), &others_args)?;
    if !others_output.status.success() {
        return Err(Error::GitCommandFailed {
            command: format!("git {}", others_args.join(" ")),
            exit_code: others_output.status.code(),
            stderr: String::from_utf8_lossy(&others_output.stderr)
                .trim()
                .to_owned(),
        });
    }

    let real_untracked: HashSet<PathBuf> = list_untracked_files(repo_root)?.into_iter().collect();
    let mut added_set: HashSet<PathBuf> = HashSet::new();
    let mut added_paths: Vec<(PathBuf, bool)> = Vec::new();

    for entry in parse_nul_paths(&others_output.stdout) {
        if added_set.insert(entry.clone()) {
            let is_untracked = real_untracked.contains(&entry);
            added_paths.push((entry, is_untracked));
        }
    }

    // Also include any newly force-staged (tracked-but-ignored) files present in the real index
    // that were not in `tree_sha`, in O(changed files) time.
    for staged_added in list_cached_added_since_tree(repo_root, tree_sha)? {
        if added_set.insert(staged_added.clone()) {
            added_paths.push((staged_added, false));
        }
    }

    Ok(TreeDeltaRaw {
        patch_bytes: diff_output.stdout,
        added_paths,
    })
}

fn list_cached_added_since_tree(repo_root: &Path, tree_sha: &str) -> Result<Vec<PathBuf>> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--diff-filter=A",
        "-z",
        tree_sha,
        "--",
    ];
    let output = run_git_raw(repo_root, &args)?;
    if !output.status.success() {
        return Err(Error::GitCommandFailed {
            command: format!("git {}", args.join(" ")),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(parse_nul_paths(&output.stdout))
}

fn parse_nul_paths(bytes: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in bytes.split(|&b| b == 0) {
        if !entry.is_empty() {
            paths.push(bytes_to_path(entry.to_vec()));
        }
    }
    paths
}

/// Runs `git diff` with deterministic formatting flags and extra caller arguments.
pub(crate) fn run_git_diff(
    repo_root: &Path,
    algorithm: DiffAlgorithm,
    extra_args: &[&str],
) -> Result<Vec<u8>> {
    let args = build_git_diff_args(algorithm, extra_args);

    let output = run_git_raw(repo_root, &args)?;
    if !output.status.success() {
        return Err(Error::GitCommandFailed {
            command: format!("git {}", args.join(" ")),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    Ok(output.stdout)
}

/// Lists untracked, non-ignored files in `repo_root` relative to the repository root.
pub(crate) fn list_untracked_files(repo_root: &Path) -> Result<Vec<PathBuf>> {
    let args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let output = run_git_raw(repo_root, &args)?;
    if !output.status.success() {
        return Err(Error::GitCommandFailed {
            command: format!("git {}", args.join(" ")),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    let mut paths = Vec::new();
    for entry in output.stdout.split(|&b| b == 0) {
        if !entry.is_empty() {
            paths.push(bytes_to_path(entry.to_vec()));
        }
    }
    Ok(paths)
}

/// Resolves a commit range string into `(before_rev, after_rev)`, where `after_rev == None`
/// indicates a single-ref diff against the working tree.
pub(crate) fn resolve_commit_range(
    repo_root: &Path,
    range: &str,
) -> Result<(String, Option<String>)> {
    if range.trim().is_empty() {
        return Err(Error::InvalidCommitRange {
            range: range.to_owned(),
            reason: "commit range cannot be empty".to_owned(),
        });
    }
    if range != range.trim() || range.contains(char::is_whitespace) {
        return Err(Error::InvalidCommitRange {
            range: range.to_owned(),
            reason: "commit range cannot contain whitespace".to_owned(),
        });
    }
    if range.starts_with('-') {
        return Err(Error::InvalidCommitRange {
            range: range.to_owned(),
            reason: "commit range cannot start with `-`".to_owned(),
        });
    }

    if let Some((left, right)) = range.split_once("...") {
        if right.contains("..") {
            return Err(Error::InvalidCommitRange {
                range: range.to_owned(),
                reason: "range contains multiple range operators".to_owned(),
            });
        }
        let left_ref = if left.is_empty() { "HEAD" } else { left };
        let right_ref = if right.is_empty() { "HEAD" } else { right };
        validate_ref_endpoint(range, left_ref)?;
        validate_ref_endpoint(range, right_ref)?;
        let before_rev = git_merge_base(repo_root, range, left_ref, right_ref)?;
        let after_rev = git_rev_parse_verify(repo_root, range, right_ref)?;
        return Ok((before_rev, Some(after_rev)));
    }

    if let Some((left, right)) = range.split_once("..") {
        if right.contains("..") {
            return Err(Error::InvalidCommitRange {
                range: range.to_owned(),
                reason: "range contains multiple range operators".to_owned(),
            });
        }
        let left_ref = if left.is_empty() { "HEAD" } else { left };
        let right_ref = if right.is_empty() { "HEAD" } else { right };
        validate_ref_endpoint(range, left_ref)?;
        validate_ref_endpoint(range, right_ref)?;
        let before_rev = git_rev_parse_verify(repo_root, range, left_ref)?;
        let after_rev = git_rev_parse_verify(repo_root, range, right_ref)?;
        return Ok((before_rev, Some(after_rev)));
    }

    validate_ref_endpoint(range, range)?;
    let before_rev = git_rev_parse_verify(repo_root, range, range)?;
    Ok((before_rev, None))
}

fn validate_ref_endpoint(raw_range: &str, endpoint: &str) -> Result<()> {
    if endpoint.starts_with('-') {
        return Err(Error::InvalidCommitRange {
            range: raw_range.to_owned(),
            reason: format!("revision `{endpoint}` cannot start with `-`"),
        });
    }
    Ok(())
}

fn git_rev_parse_verify(repo_root: &Path, raw_range: &str, rev: &str) -> Result<String> {
    let output = run_git_raw(repo_root, &["rev-parse", "--verify", rev])?;
    if !output.status.success() {
        return Err(Error::InvalidCommitRange {
            range: raw_range.to_owned(),
            reason: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn git_merge_base(repo_root: &Path, raw_range: &str, left: &str, right: &str) -> Result<String> {
    let output = run_git_raw(repo_root, &["merge-base", left, right])?;
    if !output.status.success() {
        return Err(Error::InvalidCommitRange {
            range: raw_range.to_owned(),
            reason: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Batch-fetches git blobs for `<rev>:<path>` object specifications in a single
/// `git cat-file --batch` invocation (falling back to `git cat-file blob` only for paths
/// containing literal `\n` or `\r` bytes).
///
/// Missing or non-blob objects (such as submodules/gitlinks) resolve to `None`.
pub(crate) fn load_git_blobs(
    repo_root: &Path,
    specs: &[Vec<u8>],
) -> Result<HashMap<Vec<u8>, Option<Vec<u8>>>> {
    let mut results = HashMap::with_capacity(specs.len());
    if specs.is_empty() {
        return Ok(results);
    }

    let mut batch_specs: Vec<&[u8]> = Vec::with_capacity(specs.len());
    let mut fallback_specs: Vec<&[u8]> = Vec::new();

    for spec in specs {
        if results.contains_key(spec) {
            continue;
        }
        results.insert(spec.clone(), None);
        if spec.contains(&b'\n') || spec.contains(&b'\r') {
            fallback_specs.push(spec.as_slice());
        } else {
            batch_specs.push(spec.as_slice());
        }
    }

    if !batch_specs.is_empty() {
        run_cat_file_batch(repo_root, &batch_specs, &mut results)?;
    }

    for spec in fallback_specs {
        let blob = load_single_git_blob(repo_root, spec)?;
        results.insert(spec.to_vec(), blob);
    }

    Ok(results)
}

fn run_cat_file_batch(
    repo_root: &Path,
    specs: &[&[u8]],
    results: &mut HashMap<Vec<u8>, Option<Vec<u8>>>,
) -> Result<()> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin_bytes = Vec::new();
    for spec in specs {
        stdin_bytes.extend_from_slice(spec);
        stdin_bytes.push(b'\n');
    }

    let maybe_stdin = child.stdin.take();
    let output = std::thread::scope(|scope| -> std::io::Result<Output> {
        let writer_handle = maybe_stdin.map(|mut stdin| {
            scope.spawn(move || -> std::io::Result<()> {
                stdin.write_all(&stdin_bytes)?;
                stdin.flush()
            })
        });

        let output = child.wait_with_output()?;
        if let Some(handle) = writer_handle {
            // Ignore BrokenPipe if git exited early; surface git's own exit error below.
            if let Ok(Err(err)) = handle.join() {
                if err.kind() != std::io::ErrorKind::BrokenPipe {
                    return Err(err);
                }
            }
        }
        Ok(output)
    })?;

    if !output.status.success() {
        return Err(Error::GitCommandFailed {
            command: "git cat-file --batch".to_owned(),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    parse_cat_file_batch_output(specs, &output.stdout, results)
}

fn parse_cat_file_batch_output(
    specs: &[&[u8]],
    stdout: &[u8],
    results: &mut HashMap<Vec<u8>, Option<Vec<u8>>>,
) -> Result<()> {
    let mut cursor = 0;

    for &spec in specs {
        let Some(rel_nl) = stdout[cursor..].iter().position(|&b| b == b'\n') else {
            return Err(Error::GitCommandFailed {
                command: "git cat-file --batch".to_owned(),
                exit_code: Some(0),
                stderr: "unexpected EOF while reading `git cat-file --batch` header".to_owned(),
            });
        };
        let header_line = &stdout[cursor..cursor + rel_nl];
        cursor += rel_nl + 1;

        if header_line.ends_with(b" missing") || header_line.ends_with(b" ambiguous") {
            results.insert(spec.to_vec(), None);
            continue;
        }

        let header_str = String::from_utf8_lossy(header_line);
        let mut parts = header_str.split_whitespace();
        let _oid = parts.next();
        let Some(obj_type) = parts.next() else {
            results.insert(spec.to_vec(), None);
            continue;
        };
        let Some(size_str) = parts.next() else {
            results.insert(spec.to_vec(), None);
            continue;
        };
        let Ok(size) = size_str.parse::<usize>() else {
            results.insert(spec.to_vec(), None);
            continue;
        };

        let Some(end) = cursor.checked_add(size) else {
            return Err(Error::GitCommandFailed {
                command: "git cat-file --batch".to_owned(),
                exit_code: Some(0),
                stderr: "object size overflow in `git cat-file --batch` output".to_owned(),
            });
        };
        if end > stdout.len() {
            return Err(Error::GitCommandFailed {
                command: "git cat-file --batch".to_owned(),
                exit_code: Some(0),
                stderr: "truncated payload in `git cat-file --batch` output".to_owned(),
            });
        }

        let payload = &stdout[cursor..end];
        cursor = end;
        if stdout.get(cursor) == Some(&b'\n') {
            cursor += 1;
        }

        if obj_type == "blob" {
            results.insert(spec.to_vec(), Some(payload.to_vec()));
        } else {
            results.insert(spec.to_vec(), None);
        }
    }

    Ok(())
}

fn load_single_git_blob(repo_root: &Path, spec: &[u8]) -> Result<Option<Vec<u8>>> {
    let spec_os = bytes_to_os_string(spec.to_vec());
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("cat-file")
        .arg("blob")
        .arg(&spec_os)
        .output()?;
    if output.status.success() {
        Ok(Some(output.stdout))
    } else {
        Ok(None)
    }
}

/// Builds a git object spec `<rev>:<git_path>` (or `:<git_path>` when `rev` is empty).
pub(crate) fn build_git_object_spec(rev: &str, path: &Path) -> Vec<u8> {
    let mut spec = Vec::with_capacity(rev.len() + 1 + path.as_os_str().len());
    spec.extend_from_slice(rev.as_bytes());
    spec.push(b':');
    append_git_path_bytes(&mut spec, path);
    spec
}

/// Classification of an untracked working-tree file read with early binary detection.
pub(crate) enum UntrackedFileContent {
    /// File contains a NUL byte within its first [`BINARY_CHECK_BYTES`] bytes; remainder not read.
    Binary,
    /// Full raw bytes of a text (non-binary) untracked file.
    Text(Vec<u8>),
}

/// Reads an untracked file from the working tree, inspecting at most [`BINARY_CHECK_BYTES`]
/// bytes before classifying binary files so large untracked binaries are never loaded into RAM.
pub(crate) fn read_untracked_file(
    repo_root: &Path,
    rel_path: &Path,
) -> Result<Option<UntrackedFileContent>> {
    let full_path = repo_root.join(rel_path);
    let metadata = match std::fs::symlink_metadata(&full_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::Io(err)),
    };

    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(&full_path)?;
        let bytes = path_to_raw_bytes(&target);
        if is_binary_bytes(&bytes) {
            return Ok(Some(UntrackedFileContent::Binary));
        }
        return Ok(Some(UntrackedFileContent::Text(bytes)));
    }

    if metadata.is_dir() {
        return Ok(None);
    }

    let mut file = File::open(&full_path)?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(BINARY_CHECK_BYTES as u64)
        .read_to_end(&mut bytes)?;

    if is_binary_bytes(&bytes) {
        return Ok(Some(UntrackedFileContent::Binary));
    }

    file.read_to_end(&mut bytes)?;
    Ok(Some(UntrackedFileContent::Text(bytes)))
}

/// Reads a file from the working tree, handling regular files, symlinks, and missing paths.
pub(crate) fn read_working_tree_file(repo_root: &Path, rel_path: &Path) -> Result<Option<Vec<u8>>> {
    let full_path = repo_root.join(rel_path);
    let metadata = match std::fs::symlink_metadata(&full_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::Io(err)),
    };

    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(&full_path)?;
        return Ok(Some(path_to_raw_bytes(&target)));
    }

    if metadata.is_dir() {
        return Ok(None);
    }

    let bytes = std::fs::read(&full_path)?;
    Ok(Some(bytes))
}

fn run_git_raw(dir: &Path, args: &[&str]) -> Result<Output> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    Ok(output)
}

fn run_git_with_index(dir: &Path, index_path: &Path, args: &[&str]) -> Result<Output> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .env("GIT_INDEX_FILE", index_path)
        .args(args)
        .output()?;
    Ok(output)
}

#[cfg(unix)]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(unix)]
fn bytes_to_os_string(bytes: Vec<u8>) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes)
}

#[cfg(not(unix))]
fn bytes_to_os_string(bytes: Vec<u8>) -> std::ffi::OsString {
    std::ffi::OsString::from(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(unix)]
fn append_git_path_bytes(out: &mut Vec<u8>, path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    out.extend_from_slice(path.as_os_str().as_bytes());
}

#[cfg(not(unix))]
fn append_git_path_bytes(out: &mut Vec<u8>, path: &Path) {
    let normalized = path.to_string_lossy().replace('\\', "/");
    out.extend_from_slice(normalized.as_bytes());
}

#[cfg(unix)]
fn path_to_raw_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_to_raw_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::build_git_diff_args;
    use crate::config::DiffAlgorithm;

    #[test]
    fn default_diff_args_use_histogram_and_indent_heuristic() {
        let args = build_git_diff_args(DiffAlgorithm::default(), &["HEAD", "--"]);
        assert!(args.contains(&"--indent-heuristic"));
        assert!(args.contains(&"--diff-algorithm=histogram"));
        assert!(args.ends_with(&["--diff-algorithm=histogram", "HEAD", "--"]));
    }

    #[test]
    fn diff_args_honor_explicit_algorithm_override() {
        let patience = build_git_diff_args(DiffAlgorithm::Patience, &["--cached", "--"]);
        assert!(patience.contains(&"--indent-heuristic"));
        assert!(patience.contains(&"--diff-algorithm=patience"));

        let myers = build_git_diff_args(DiffAlgorithm::Myers, &["main...HEAD", "--"]);
        assert!(myers.contains(&"--indent-heuristic"));
        assert!(myers.contains(&"--diff-algorithm=myers"));
    }
}
