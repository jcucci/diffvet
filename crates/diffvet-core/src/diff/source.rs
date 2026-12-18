//! [`DiffSource`] trait and MVP diff source implementations.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::config::DiffAlgorithm;
use crate::diff::git::{
    UntrackedFileContent, build_git_object_spec, empty_tree_hash, has_head_commit,
    list_untracked_files, load_git_blobs, read_untracked_file, read_working_tree_file,
    resolve_commit_range, resolve_repo_root, run_git_diff,
};
use crate::diff::model::{DiffSet, FileDiff, FileStatus};
use crate::diff::parser::{build_untracked_file_diff, is_binary_bytes, parse_unified_diff};

/// Unified abstraction for ingesting changes into a normalized [`DiffSet`].
pub trait DiffSource {
    /// Loads and normalizes the diff represented by this source.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) if repository discovery, git execution,
    /// file I/O, or unified diff parsing fails.
    fn load(&self) -> Result<DiffSet>;
}

/// Diffs the local working tree (unstaged + staged changes relative to `HEAD`, plus untracked files).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingTree {
    repo_dir: PathBuf,
    algorithm: DiffAlgorithm,
}

impl WorkingTree {
    /// Creates a [`WorkingTree`] diff source rooted at or inside `repo_dir`.
    #[must_use]
    pub fn new(repo_dir: impl Into<PathBuf>) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            algorithm: DiffAlgorithm::default(),
        }
    }

    /// Creates a [`WorkingTree`] diff source for the current working directory.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`](crate::Error::Io) if the current working directory cannot be read.
    pub fn current_dir() -> Result<Self> {
        Ok(Self::new(std::env::current_dir()?))
    }

    /// Overrides the git diff algorithm used when computing this working-tree diff.
    #[must_use]
    pub const fn with_algorithm(mut self, algorithm: DiffAlgorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// Returns the configured git diff algorithm.
    #[must_use]
    pub const fn algorithm(&self) -> DiffAlgorithm {
        self.algorithm
    }

    /// Returns the configured repository directory path.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }
}

impl DiffSource for WorkingTree {
    fn load(&self) -> Result<DiffSet> {
        let repo_root = resolve_repo_root(&self.repo_dir)?;
        let has_head = has_head_commit(&repo_root)?;
        let base_ref = if has_head {
            "HEAD".to_owned()
        } else {
            empty_tree_hash(&repo_root)?
        };

        let patch_bytes = run_git_diff(&repo_root, self.algorithm, &[base_ref.as_str(), "--"])?;
        let mut files = parse_unified_diff(&patch_bytes)?;

        let before_rev = has_head.then_some("HEAD");
        populate_contents(&repo_root, &mut files, before_rev, AfterSource::WorkingTree)?;

        let existing_paths: HashSet<PathBuf> = files.iter().map(|file| file.path.clone()).collect();
        let untracked_paths = list_untracked_files(&repo_root)?;

        for rel_path in untracked_paths {
            if existing_paths.contains(&rel_path) {
                continue;
            }
            if let Some(content) = read_untracked_file(&repo_root, &rel_path)? {
                let file_diff = match content {
                    UntrackedFileContent::Binary => {
                        let mut file =
                            FileDiff::new(rel_path, None, FileStatus::Binary, Vec::new());
                        file.is_untracked = true;
                        file
                    }
                    UntrackedFileContent::Text(bytes) => build_untracked_file_diff(rel_path, bytes),
                };
                files.push(file_diff);
            }
        }

        files.sort_by(|a, b| a.path.cmp(&b.path));

        Ok(DiffSet::new("working tree", Some(repo_root), files))
    }
}

/// Diffs staged changes only (`git diff --cached`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    repo_dir: PathBuf,
    algorithm: DiffAlgorithm,
}

impl Staged {
    /// Creates a [`Staged`] diff source rooted at or inside `repo_dir`.
    #[must_use]
    pub fn new(repo_dir: impl Into<PathBuf>) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            algorithm: DiffAlgorithm::default(),
        }
    }

    /// Creates a [`Staged`] diff source for the current working directory.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`](crate::Error::Io) if the current working directory cannot be read.
    pub fn current_dir() -> Result<Self> {
        Ok(Self::new(std::env::current_dir()?))
    }

    /// Overrides the git diff algorithm used when computing this staged diff.
    #[must_use]
    pub const fn with_algorithm(mut self, algorithm: DiffAlgorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// Returns the configured git diff algorithm.
    #[must_use]
    pub const fn algorithm(&self) -> DiffAlgorithm {
        self.algorithm
    }

    /// Returns the configured repository directory path.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }
}

impl DiffSource for Staged {
    fn load(&self) -> Result<DiffSet> {
        let repo_root = resolve_repo_root(&self.repo_dir)?;
        let has_head = has_head_commit(&repo_root)?;

        let patch_bytes = run_git_diff(&repo_root, self.algorithm, &["--cached", "--"])?;
        let mut files = parse_unified_diff(&patch_bytes)?;

        let before_rev = has_head.then_some("HEAD");
        populate_contents(&repo_root, &mut files, before_rev, AfterSource::Index)?;

        Ok(DiffSet::new("staged", Some(repo_root), files))
    }
}

/// Diffs a git commit range (e.g., `main...HEAD`, `HEAD~1..HEAD`, or a single base ref).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitRange {
    repo_dir: PathBuf,
    range: String,
    algorithm: DiffAlgorithm,
}

impl CommitRange {
    /// Creates a [`CommitRange`] diff source rooted at or inside `repo_dir`.
    #[must_use]
    pub fn new(repo_dir: impl Into<PathBuf>, range: impl Into<String>) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            range: range.into(),
            algorithm: DiffAlgorithm::default(),
        }
    }

    /// Creates a [`CommitRange`] diff source for the current working directory.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`](crate::Error::Io) if the current working directory cannot be read.
    pub fn current_dir(range: impl Into<String>) -> Result<Self> {
        Ok(Self::new(std::env::current_dir()?, range))
    }

    /// Overrides the git diff algorithm used when computing this commit-range diff.
    #[must_use]
    pub const fn with_algorithm(mut self, algorithm: DiffAlgorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// Returns the configured git diff algorithm.
    #[must_use]
    pub const fn algorithm(&self) -> DiffAlgorithm {
        self.algorithm
    }

    /// Returns the raw commit range expression.
    #[must_use]
    pub fn range(&self) -> &str {
        &self.range
    }

    /// Returns the configured repository directory path.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }
}

impl DiffSource for CommitRange {
    fn load(&self) -> Result<DiffSet> {
        let repo_root = resolve_repo_root(&self.repo_dir)?;
        let (before_rev, after_rev) = resolve_commit_range(&repo_root, &self.range)?;

        let patch_bytes = run_git_diff(&repo_root, self.algorithm, &[&self.range, "--"])?;
        let mut files = parse_unified_diff(&patch_bytes)?;

        let after_source = match after_rev.as_deref() {
            Some(rev) => AfterSource::Revision(rev),
            None => AfterSource::WorkingTree,
        };
        populate_contents(
            &repo_root,
            &mut files,
            Some(before_rev.as_str()),
            after_source,
        )?;

        Ok(DiffSet::new(self.range.clone(), Some(repo_root), files))
    }
}

/// Parses a unified diff patch from standard input, any [`Read`] stream, or buffered bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdinPatch {
    input: StdinPatchInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StdinPatchInput {
    Stdin,
    Buffered(Vec<u8>),
}

impl StdinPatch {
    /// Creates a [`StdinPatch`] source that reads from [`std::io::stdin`] when [`DiffSource::load`] is called.
    #[must_use]
    pub fn stdin() -> Self {
        Self {
            input: StdinPatchInput::Stdin,
        }
    }

    /// Creates a [`StdinPatch`] by eagerly reading a unified diff from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`](crate::Error::Io) if reading from `reader` fails.
    pub fn from_reader<R: Read>(mut reader: R) -> Result<Self> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Ok(Self::from_bytes(bytes))
    }

    /// Creates a [`StdinPatch`] from raw patch bytes.
    #[must_use]
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            input: StdinPatchInput::Buffered(bytes.into()),
        }
    }
}

impl From<Vec<u8>> for StdinPatch {
    fn from(bytes: Vec<u8>) -> Self {
        Self::from_bytes(bytes)
    }
}

impl From<String> for StdinPatch {
    fn from(patch: String) -> Self {
        Self::from_bytes(patch.into_bytes())
    }
}

impl From<&str> for StdinPatch {
    fn from(patch: &str) -> Self {
        Self::from_bytes(patch.as_bytes().to_vec())
    }
}

impl DiffSource for StdinPatch {
    fn load(&self) -> Result<DiffSet> {
        let stdin_buf;
        let bytes: &[u8] = match &self.input {
            StdinPatchInput::Stdin => {
                let mut buf = Vec::new();
                std::io::stdin().read_to_end(&mut buf)?;
                stdin_buf = buf;
                &stdin_buf
            }
            StdinPatchInput::Buffered(buf) => buf.as_slice(),
        };

        let files = parse_unified_diff(bytes)?;
        Ok(DiffSet::new("stdin", None, files))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum AfterSource<'a> {
    WorkingTree,
    Index,
    Revision(&'a str),
}

/// Populates before/after contents for non-binary files in `files`, batching git blob
/// lookups into a single `git cat-file --batch` invocation.
pub(crate) fn populate_contents(
    repo_root: &Path,
    files: &mut [FileDiff],
    before_rev: Option<&str>,
    after_source: AfterSource<'_>,
) -> Result<()> {
    let mut blob_specs: Vec<Vec<u8>> = Vec::new();
    let mut requests: Vec<(Option<Vec<u8>>, Option<AfterRequest>)> =
        Vec::with_capacity(files.len());

    for file in files.iter() {
        if file.status == FileStatus::Binary {
            requests.push((None, None));
            continue;
        }

        let before_spec = match file.status {
            FileStatus::Modified | FileStatus::Deleted => {
                before_rev.map(|rev| build_git_object_spec(rev, &file.path))
            }
            FileStatus::Renamed => before_rev.map(|rev| {
                let source_path = file.old_path.as_deref().unwrap_or(&file.path);
                build_git_object_spec(rev, source_path)
            }),
            FileStatus::Added => match (before_rev, file.old_path.as_deref()) {
                (Some(rev), Some(copied_from)) => Some(build_git_object_spec(rev, copied_from)),
                _ => None,
            },
            FileStatus::Binary => None,
        };

        if let Some(spec) = &before_spec {
            blob_specs.push(spec.clone());
        }

        let after_req = match file.status {
            FileStatus::Added | FileStatus::Modified | FileStatus::Renamed => match after_source {
                AfterSource::WorkingTree => Some(AfterRequest::WorkingTree),
                AfterSource::Index => {
                    let spec = build_git_object_spec("", &file.path);
                    blob_specs.push(spec.clone());
                    Some(AfterRequest::GitSpec(spec))
                }
                AfterSource::Revision(rev) => {
                    let spec = build_git_object_spec(rev, &file.path);
                    blob_specs.push(spec.clone());
                    Some(AfterRequest::GitSpec(spec))
                }
            },
            FileStatus::Deleted | FileStatus::Binary => None,
        };

        requests.push((before_spec, after_req));
    }

    let mut blobs = load_git_blobs(repo_root, &blob_specs)?;
    let mut remaining_uses: HashMap<Vec<u8>, usize> = HashMap::with_capacity(blob_specs.len());
    for spec in blob_specs {
        *remaining_uses.entry(spec).or_insert(0) += 1;
    }

    for (file, (before_spec, after_req)) in files.iter_mut().zip(requests) {
        if file.status == FileStatus::Binary {
            continue;
        }

        let before_bytes = before_spec
            .as_deref()
            .and_then(|spec| take_or_clone_blob(&mut blobs, &mut remaining_uses, spec));

        let after_bytes = match after_req {
            None => None,
            Some(AfterRequest::WorkingTree) => read_working_tree_file(repo_root, &file.path)?,
            Some(AfterRequest::GitSpec(spec)) => {
                take_or_clone_blob(&mut blobs, &mut remaining_uses, &spec)
            }
        };

        let looks_binary = before_bytes.as_deref().is_some_and(is_binary_bytes)
            || after_bytes.as_deref().is_some_and(is_binary_bytes);

        if looks_binary {
            file.status = FileStatus::Binary;
            file.hunks.clear();
            file.set_contents(None, None);
        } else {
            file.set_contents(before_bytes, after_bytes);
        }
    }

    Ok(())
}

enum AfterRequest {
    WorkingTree,
    GitSpec(Vec<u8>),
}

/// Moves the fetched blob when this is its final consumer, or clones it when shared
/// across multiple file entries (e.g., multiple copies from the same source path).
fn take_or_clone_blob(
    blobs: &mut HashMap<Vec<u8>, Option<Vec<u8>>>,
    remaining_uses: &mut HashMap<Vec<u8>, usize>,
    spec: &[u8],
) -> Option<Vec<u8>> {
    let uses = remaining_uses.get_mut(spec)?;
    if *uses <= 1 {
        remaining_uses.remove(spec);
        blobs.remove(spec).flatten()
    } else {
        *uses -= 1;
        blobs.get(spec).and_then(Option::as_ref).cloned()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::take_or_clone_blob;

    #[test]
    fn take_or_clone_blob_serves_shared_specs_to_all_consumers() {
        let spec = b"HEAD:template.rs".to_vec();
        let mut blobs = HashMap::from([(spec.clone(), Some(b"fn template() {}".to_vec()))]);
        let mut uses = HashMap::from([(spec.clone(), 2)]);

        let first = take_or_clone_blob(&mut blobs, &mut uses, &spec);
        let second = take_or_clone_blob(&mut blobs, &mut uses, &spec);
        let third = take_or_clone_blob(&mut blobs, &mut uses, &spec);

        assert_eq!(first.as_deref(), Some(&b"fn template() {}"[..]));
        assert_eq!(second.as_deref(), Some(&b"fn template() {}"[..]));
        assert_eq!(third, None);
        assert!(blobs.is_empty());
    }
}
