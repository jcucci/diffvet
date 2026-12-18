//! [`CheckpointDelta`] [`DiffSource`] and round-2 resolution tracking for previously flagged
//! smells and reviewer comments.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::checkpoint::{
    Checkpoint, CheckpointResolution, CheckpointStore, CommentResolution, FindingResolution,
    ResolutionStatus, ResolutionSummary,
};
use crate::config::{Config, DiffAlgorithm, FindingRuleId, RuleId};
use crate::diff::git::{
    UntrackedFileContent, diff_tree_against_working_tree, empty_tree_hash, read_untracked_file,
    resolve_head_sha, resolve_repo_root, verify_tree_object,
};
use crate::diff::model::{DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk};
use crate::diff::parser::{build_untracked_file_diff, parse_unified_diff};
use crate::diff::source::{AfterSource, DiffSource, WorkingTree, populate_contents};
use crate::prompt::{CommentAnchor, normalize_display_path, normalize_line_span};
use crate::rules::{Finding, RuleEngine};
use crate::{Error, Result};

/// Diffs the current working tree against a saved local review checkpoint tree (`--since-last`).
///
/// Produces only the delta introduced since the checkpoint without mutating git `HEAD`,
/// the real staging index, or `.git/objects`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointDelta {
    repo_dir: PathBuf,
    checkpoint_id: Option<String>,
    checkpoints_dir: Option<PathBuf>,
    algorithm: Option<DiffAlgorithm>,
}

impl CheckpointDelta {
    /// Creates a [`CheckpointDelta`] diffing against the most recently saved checkpoint in `repo_dir`.
    #[must_use]
    pub fn latest(repo_dir: impl Into<PathBuf>) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            checkpoint_id: None,
            checkpoints_dir: None,
            algorithm: None,
        }
    }

    /// Creates a [`CheckpointDelta`] for the current working directory using the latest checkpoint.
    ///
    /// # Errors
    /// Returns [`Error::Io`] if the current working directory cannot be determined.
    pub fn current_dir() -> Result<Self> {
        Ok(Self::latest(std::env::current_dir()?))
    }

    /// Creates a [`CheckpointDelta`] targeting a specific saved checkpoint by `checkpoint_id`.
    #[must_use]
    pub fn for_checkpoint(repo_dir: impl Into<PathBuf>, checkpoint_id: impl Into<String>) -> Self {
        Self {
            repo_dir: repo_dir.into(),
            checkpoint_id: Some(checkpoint_id.into()),
            checkpoints_dir: None,
            algorithm: None,
        }
    }

    /// Overrides the checkpoint directory instead of resolving `<git-dir>/diffvet/checkpoints/`.
    #[must_use]
    pub fn with_store_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.checkpoints_dir = Some(dir.into());
        self
    }

    /// Overrides the git diff algorithm used when computing this checkpoint delta.
    #[must_use]
    pub const fn with_algorithm(mut self, algorithm: DiffAlgorithm) -> Self {
        self.algorithm = Some(algorithm);
        self
    }

    /// Returns the configured git diff algorithm (defaulting to [`DiffAlgorithm::Histogram`]).
    #[must_use]
    pub const fn algorithm(&self) -> DiffAlgorithm {
        match self.algorithm {
            Some(algorithm) => algorithm,
            None => DiffAlgorithm::Histogram,
        }
    }

    /// Returns the configured repository directory path.
    #[must_use]
    pub fn repo_dir(&self) -> &Path {
        &self.repo_dir
    }

    /// Returns the explicit checkpoint ID, or `None` when targeting the latest checkpoint.
    #[must_use]
    pub fn checkpoint_id(&self) -> Option<&str> {
        self.checkpoint_id.as_deref()
    }

    /// Loads both the baseline [`Checkpoint`] and the normalized delta [`DiffSet`] introduced
    /// since that checkpoint.
    ///
    /// # Errors
    /// Returns [`Error::NotAGitRepository`], [`Error::NoSavedCheckpoint`],
    /// [`Error::CheckpointNotFound`], [`Error::CheckpointTreeMissing`],
    /// [`Error::CheckpointStorage`], [`Error::GitCommandFailed`], [`Error::PatchParse`],
    /// or [`Error::Io`] on failure.
    pub fn load_with_checkpoint(&self) -> Result<(Checkpoint, DiffSet)> {
        self.load_with_checkpoint_and_algorithm(self.algorithm())
    }

    fn load_with_checkpoint_and_algorithm(
        &self,
        algorithm: DiffAlgorithm,
    ) -> Result<(Checkpoint, DiffSet)> {
        let store = self.resolve_store()?;
        let checkpoint = match &self.checkpoint_id {
            Some(id) => store.load(id)?,
            None => store.latest()?,
        };

        let repo_root = store.repo_root();
        if !verify_tree_object(repo_root, &checkpoint.tree_sha)? {
            return Err(Error::CheckpointTreeMissing {
                id: checkpoint.id,
                tree_sha: checkpoint.tree_sha,
            });
        }

        let label = format!("since checkpoint {}", checkpoint.id);
        let diff = load_diff_from_tree(repo_root, &checkpoint.tree_sha, label, algorithm)?;
        Ok((checkpoint, diff))
    }

    /// Loads the baseline [`Checkpoint`], computes the delta [`DiffSet`], and evaluates the
    /// [`CheckpointResolution`] status of previously flagged smells and comments using all
    /// built-in rules.
    ///
    /// # Errors
    /// Propagates any error from [`Self::load_with_checkpoint`] or [`evaluate_checkpoint_resolution`].
    pub fn load_with_resolution(
        &self,
        config: &Config,
    ) -> Result<(Checkpoint, DiffSet, CheckpointResolution)> {
        let engine = RuleEngine::with_all_defaults();
        self.load_with_resolution_with_engine(config, &engine)
    }

    /// Loads the baseline [`Checkpoint`], computes the delta [`DiffSet`], and evaluates
    /// [`CheckpointResolution`] using a caller-provided [`RuleEngine`].
    ///
    /// Uses an explicit [`Self::with_algorithm`] override when set, falling back to
    /// `config.diff.algorithm` for both the delta diff and the resolution baseline.
    ///
    /// # Errors
    /// Propagates any error from [`Self::load_with_checkpoint`] or [`evaluate_checkpoint_resolution`].
    pub fn load_with_resolution_with_engine(
        &self,
        config: &Config,
        engine: &RuleEngine,
    ) -> Result<(Checkpoint, DiffSet, CheckpointResolution)> {
        let effective_algorithm = self.algorithm.unwrap_or(config.diff.algorithm);
        let (checkpoint, diff) = self.load_with_checkpoint_and_algorithm(effective_algorithm)?;
        let repo_root = diff.repo_root.as_deref().unwrap_or(self.repo_dir.as_path());
        let resolution = evaluate_checkpoint_resolution_with_algorithm(
            repo_root,
            &checkpoint,
            &diff,
            config,
            engine,
            None,
            effective_algorithm,
        )?;
        Ok((checkpoint, diff, resolution))
    }

    fn resolve_store(&self) -> Result<CheckpointStore> {
        if let Some(dir) = &self.checkpoints_dir {
            let repo_root = resolve_repo_root(&self.repo_dir)?;
            Ok(CheckpointStore::new(repo_root, dir.clone()))
        } else {
            CheckpointStore::resolve(&self.repo_dir)
        }
    }
}

impl DiffSource for CheckpointDelta {
    fn load(&self) -> Result<DiffSet> {
        self.load_with_checkpoint().map(|(_, diff)| diff)
    }
}

/// Evaluates [`ResolutionStatus`] (`Resolved`, `Modified`, `Unchanged`) for every previously kept
/// finding and reviewer comment in `checkpoint` against `delta_diff` and the current working tree.
///
/// # Errors
/// Returns an [`Error`] if loading the current baseline working-tree diff fails.
pub fn evaluate_checkpoint_resolution(
    repo_root: &Path,
    checkpoint: &Checkpoint,
    delta_diff: &DiffSet,
    config: &Config,
    engine: &RuleEngine,
) -> Result<CheckpointResolution> {
    evaluate_checkpoint_resolution_with_delta_findings(
        repo_root, checkpoint, delta_diff, config, engine, None,
    )
}

/// Evaluates [`ResolutionStatus`] for every previously kept finding and reviewer comment in
/// `checkpoint`, optionally reusing caller-computed findings for `delta_diff` (e.g., from
/// [`RuleEngine::analyze_report`]) to avoid analyzing `delta_diff` twice.
///
/// # Errors
/// Returns an [`Error`] if loading the current baseline working-tree diff fails.
pub fn evaluate_checkpoint_resolution_with_delta_findings(
    repo_root: &Path,
    checkpoint: &Checkpoint,
    delta_diff: &DiffSet,
    config: &Config,
    engine: &RuleEngine,
    precomputed_delta_findings: Option<&[Finding]>,
) -> Result<CheckpointResolution> {
    evaluate_checkpoint_resolution_with_algorithm(
        repo_root,
        checkpoint,
        delta_diff,
        config,
        engine,
        precomputed_delta_findings,
        config.diff.algorithm,
    )
}

fn evaluate_checkpoint_resolution_with_algorithm(
    repo_root: &Path,
    checkpoint: &Checkpoint,
    delta_diff: &DiffSet,
    config: &Config,
    engine: &RuleEngine,
    precomputed_delta_findings: Option<&[Finding]>,
    algorithm: DiffAlgorithm,
) -> Result<CheckpointResolution> {
    let baseline_diff = if checkpoint.kept_findings.is_empty() || delta_diff.is_empty() {
        None
    } else {
        Some(load_resolution_baseline_diff(
            repo_root, checkpoint, algorithm,
        )?)
    };

    let baseline_findings = baseline_diff
        .as_ref()
        .map(|diff| engine.analyze(diff, config))
        .unwrap_or_default();
    let baseline_paths: HashSet<String> = baseline_diff
        .as_ref()
        .map(|diff| {
            diff.files
                .iter()
                .map(|file| normalize_display_path(&file.path))
                .collect()
        })
        .unwrap_or_default();

    let lazy_delta_findings: OnceCell<Vec<Finding>> = OnceCell::new();
    let get_delta_findings = || -> &[Finding] {
        if let Some(precomputed) = precomputed_delta_findings {
            return precomputed;
        }
        lazy_delta_findings
            .get_or_init(|| engine.analyze(delta_diff, config))
            .as_slice()
    };

    let findings: Vec<FindingResolution> = checkpoint
        .kept_findings
        .iter()
        .map(|finding| {
            evaluate_finding_resolution(
                finding,
                delta_diff,
                &baseline_paths,
                &baseline_findings,
                &get_delta_findings,
            )
        })
        .collect();

    let comments: Vec<CommentResolution> = checkpoint
        .comments
        .iter()
        .map(|comment| evaluate_comment_resolution(comment, delta_diff))
        .collect();

    let summary = ResolutionSummary::from_statuses(
        findings
            .iter()
            .map(|item| item.status)
            .chain(comments.iter().map(|item| item.status)),
    );

    Ok(CheckpointResolution {
        checkpoint_id: checkpoint.id.clone(),
        checkpoint_tree_sha: checkpoint.tree_sha.clone(),
        checkpoint_created_at: checkpoint.created_at.clone(),
        checkpoint_branch: checkpoint.branch.clone(),
        checkpoint_head_sha: checkpoint.head_sha.clone(),
        findings,
        comments,
        summary,
    })
}

/// Loads the diff between the checkpoint's original `HEAD` baseline and the current working tree.
///
/// When `HEAD` has not moved since the checkpoint, this is the standard [`WorkingTree`] diff.
/// When Round-2 commits have moved `HEAD` forward, this compares the original checkpoint `HEAD`
/// tree (or the empty tree for originally unborn repositories) against the current working tree
/// so stateful Tier 1 and Tier 2 AST rules (such as `test.assertion-drop`) still evaluate against
/// the original Round-1 baseline.
fn load_resolution_baseline_diff(
    repo_root: &Path,
    checkpoint: &Checkpoint,
    algorithm: DiffAlgorithm,
) -> Result<DiffSet> {
    let current_head = resolve_head_sha(repo_root)?;
    if current_head == checkpoint.head_sha {
        return WorkingTree::new(repo_root).with_algorithm(algorithm).load();
    }

    if let Some(base_head) = &checkpoint.head_sha {
        let base_tree_ref = format!("{base_head}^{{tree}}");
        if verify_tree_object(repo_root, &base_tree_ref)? {
            load_diff_from_tree(
                repo_root,
                &base_tree_ref,
                format!("{base_head}..working-tree"),
                algorithm,
            )
        } else {
            WorkingTree::new(repo_root).with_algorithm(algorithm).load()
        }
    } else {
        let empty_tree = empty_tree_hash(repo_root)?;
        load_diff_from_tree(
            repo_root,
            &empty_tree,
            "unborn..working-tree".to_owned(),
            algorithm,
        )
    }
}

fn load_diff_from_tree(
    repo_root: &Path,
    tree_ref: &str,
    label: String,
    algorithm: DiffAlgorithm,
) -> Result<DiffSet> {
    let raw = diff_tree_against_working_tree(repo_root, tree_ref, algorithm)?;
    let mut files = parse_unified_diff(&raw.patch_bytes)?;
    populate_contents(
        repo_root,
        &mut files,
        Some(tree_ref),
        AfterSource::WorkingTree,
    )?;

    let existing_paths: HashSet<PathBuf> = files.iter().map(|file| file.path.clone()).collect();
    for (rel_path, is_untracked) in raw.added_paths {
        if existing_paths.contains(&rel_path) {
            continue;
        }
        if let Some(content) = read_untracked_file(repo_root, &rel_path)? {
            let mut file_diff = match content {
                UntrackedFileContent::Binary => {
                    FileDiff::new(rel_path, None, FileStatus::Binary, Vec::new())
                }
                UntrackedFileContent::Text(bytes) => build_untracked_file_diff(rel_path, bytes),
            };
            file_diff.is_untracked = is_untracked;
            files.push(file_diff);
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(DiffSet::new(label, Some(repo_root.to_path_buf()), files))
}

fn evaluate_finding_resolution<'a, F>(
    finding: &Finding,
    delta_diff: &DiffSet,
    baseline_paths: &HashSet<String>,
    baseline_findings: &[Finding],
    get_delta_findings: &F,
) -> FindingResolution
where
    F: Fn() -> &'a [Finding],
{
    let (orig_start, orig_end) = normalize_line_span(finding.line_start, finding.line_end);

    if delta_diff.is_empty() {
        return FindingResolution {
            finding: finding.clone(),
            status: ResolutionStatus::Unchanged,
            current_path: Some(finding.path.clone()),
            current_line_span: Some((orig_start, orig_end)),
            detail: "no working-tree changes since checkpoint".to_owned(),
        };
    }

    let delta_file = find_delta_file_for_checkpoint_path(delta_diff, &finding.path);
    if let Some(file) = delta_file {
        if file.status == FileStatus::Deleted {
            return FindingResolution {
                finding: finding.clone(),
                status: ResolutionStatus::Resolved,
                current_path: None,
                current_line_span: None,
                detail: "file deleted since checkpoint".to_owned(),
            };
        }
    }

    let (current_path, touched, mapped_span) = match delta_file {
        Some(file) if file.status == FileStatus::Binary => {
            (file.path.clone(), true, (orig_start, orig_end))
        }
        Some(file) => {
            let (touched, mapped) = inspect_span_in_file_diff(file, orig_start, orig_end, false);
            (file.path.clone(), touched, mapped)
        }
        None => (finding.path.clone(), false, (orig_start, orig_end)),
    };

    let current_path_key = normalize_display_path(&current_path);
    let in_baseline = baseline_paths.contains(&current_path_key);

    if touched {
        let still_fires = if in_baseline {
            finding_matches_any(
                &finding.rule_id,
                &current_path_key,
                mapped_span,
                baseline_findings,
            )
        } else {
            finding_matches_any(
                &finding.rule_id,
                &current_path_key,
                mapped_span,
                get_delta_findings(),
            )
        };

        let (status, detail) = if still_fires {
            (
                ResolutionStatus::Modified,
                format!(
                    "flagged lines modified, but `{}` still fires at L{}-L{}",
                    finding.rule_id, mapped_span.0, mapped_span.1
                ),
            )
        } else {
            (
                ResolutionStatus::Resolved,
                "smell no longer detected after edit".to_owned(),
            )
        };

        return FindingResolution {
            finding: finding.clone(),
            status,
            current_path: Some(current_path),
            current_line_span: Some(mapped_span),
            detail,
        };
    }

    // Even when a finding's own lines were not edited directly, cross-file rules
    // (such as `deps.unexpected-lockfile`, `api.visibility-widened`, or `code.duplicate-block`)
    // can be resolved by editing or reverting a companion file.
    if is_cross_file_rule(&finding.rule_id) && in_baseline {
        let still_fires = finding_matches_any(
            &finding.rule_id,
            &current_path_key,
            mapped_span,
            baseline_findings,
        );
        if !still_fires {
            return FindingResolution {
                finding: finding.clone(),
                status: ResolutionStatus::Resolved,
                current_path: Some(current_path),
                current_line_span: Some(mapped_span),
                detail: "smell cleared by related repository changes".to_owned(),
            };
        }
    }

    FindingResolution {
        finding: finding.clone(),
        status: ResolutionStatus::Unchanged,
        current_path: Some(current_path),
        current_line_span: Some(mapped_span),
        detail: "flagged lines unchanged since checkpoint".to_owned(),
    }
}

fn evaluate_comment_resolution(
    comment: &crate::prompt::ReviewComment,
    delta_diff: &DiffSet,
) -> CommentResolution {
    match &comment.anchor {
        CommentAnchor::Overall => evaluate_overall_comment(comment, delta_diff),
        CommentAnchor::File { path } => evaluate_file_comment(comment, path, delta_diff),
        CommentAnchor::Hunk {
            path,
            line_start,
            line_end,
            ..
        }
        | CommentAnchor::LineRange {
            path,
            line_start,
            line_end,
        } => evaluate_span_comment(comment, path, *line_start, *line_end, delta_diff),
    }
}

fn evaluate_overall_comment(
    comment: &crate::prompt::ReviewComment,
    delta_diff: &DiffSet,
) -> CommentResolution {
    let (status, detail) = if delta_diff.is_empty() {
        (
            ResolutionStatus::Unchanged,
            "no working-tree changes since checkpoint".to_owned(),
        )
    } else {
        (
            ResolutionStatus::Modified,
            "working tree modified since checkpoint".to_owned(),
        )
    };
    CommentResolution {
        comment: comment.clone(),
        status,
        current_path: None,
        current_line_span: None,
        detail,
    }
}

fn evaluate_file_comment(
    comment: &crate::prompt::ReviewComment,
    path: &Path,
    delta_diff: &DiffSet,
) -> CommentResolution {
    let Some(file) = find_delta_file_for_checkpoint_path(delta_diff, path) else {
        return CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Unchanged,
            current_path: Some(path.to_path_buf()),
            current_line_span: None,
            detail: "file unchanged since checkpoint".to_owned(),
        };
    };
    if file.status == FileStatus::Deleted {
        CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Resolved,
            current_path: None,
            current_line_span: None,
            detail: "file deleted since checkpoint".to_owned(),
        }
    } else {
        CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Modified,
            current_path: Some(file.path.clone()),
            current_line_span: None,
            detail: "file modified since checkpoint".to_owned(),
        }
    }
}

fn evaluate_span_comment(
    comment: &crate::prompt::ReviewComment,
    path: &Path,
    line_start: u32,
    line_end: u32,
    delta_diff: &DiffSet,
) -> CommentResolution {
    let (orig_start, orig_end) = normalize_line_span(line_start, line_end);
    let Some(file) = find_delta_file_for_checkpoint_path(delta_diff, path) else {
        return CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Unchanged,
            current_path: Some(path.to_path_buf()),
            current_line_span: Some((orig_start, orig_end)),
            detail: "anchored lines unchanged since checkpoint".to_owned(),
        };
    };

    if file.status == FileStatus::Deleted {
        return CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Resolved,
            current_path: None,
            current_line_span: None,
            detail: "anchored file deleted since checkpoint".to_owned(),
        };
    }

    if file.status == FileStatus::Binary {
        return CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Modified,
            current_path: Some(file.path.clone()),
            current_line_span: None,
            detail: "anchored binary file modified since checkpoint".to_owned(),
        };
    }

    let (touched, mapped_span) = inspect_span_in_file_diff(file, orig_start, orig_end, true);
    if touched {
        CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Modified,
            current_path: Some(file.path.clone()),
            current_line_span: Some(mapped_span),
            detail: format!(
                "anchored lines modified (now L{}-L{})",
                mapped_span.0, mapped_span.1
            ),
        }
    } else {
        CommentResolution {
            comment: comment.clone(),
            status: ResolutionStatus::Unchanged,
            current_path: Some(file.path.clone()),
            current_line_span: Some(mapped_span),
            detail: "anchored lines unchanged since checkpoint".to_owned(),
        }
    }
}

fn find_delta_file_for_checkpoint_path<'a>(
    delta_diff: &'a DiffSet,
    checkpoint_path: &Path,
) -> Option<&'a FileDiff> {
    let target = normalize_display_path(checkpoint_path);
    // Pass 1: prioritize entries renamed/copied from `checkpoint_path` so a newly added file
    // reusing the old path cannot shadow the original file's delta entry.
    if let Some(renamed) = delta_diff.files.iter().find(|file| {
        file.old_path
            .as_deref()
            .is_some_and(|old| normalize_display_path(old) == target)
    }) {
        return Some(renamed);
    }
    // Pass 2: match an in-place modification, deletion, or binary change at `checkpoint_path`.
    delta_diff.files.iter().find(|file| {
        file.old_path.is_none()
            && file.status != FileStatus::Added
            && normalize_display_path(&file.path) == target
    })
}

fn is_file_level_rule(rule_id: &FindingRuleId) -> bool {
    matches!(rule_id.as_builtin(), Some(RuleId::DepsUnexpectedLockfile))
}

fn is_cross_file_rule(rule_id: &FindingRuleId) -> bool {
    matches!(
        rule_id.as_builtin(),
        Some(
            RuleId::DepsUnexpectedLockfile
                | RuleId::ApiVisibilityWidened
                | RuleId::CodeDuplicateBlock
        )
    )
}

fn finding_matches_any(
    rule_id: &FindingRuleId,
    current_path_key: &str,
    mapped_span: (u32, u32),
    candidates: &[Finding],
) -> bool {
    candidates.iter().any(|candidate| {
        if &candidate.rule_id != rule_id {
            return false;
        }
        if normalize_display_path(&candidate.path) != current_path_key {
            return false;
        }
        if is_file_level_rule(rule_id) {
            return true;
        }
        let (cand_start, cand_end) = normalize_line_span(candidate.line_start, candidate.line_end);
        cand_start <= mapped_span.1 && mapped_span.0 <= cand_end
    })
}

/// Maximal contiguous run of non-context lines inside a [`Hunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChangeBlock {
    removed_old_range: Option<(u32, u32)>,
    added_new_range: Option<(u32, u32)>,
    prev_context_old: Option<u32>,
    next_context_old: Option<u32>,
    prev_context_new: Option<u32>,
    next_context_new: Option<u32>,
}

impl ChangeBlock {
    fn touches_old_span(&self, start: u32, end: u32, allow_boundary_insertion: bool) -> bool {
        if let Some((rem_start, rem_end)) = self.removed_old_range {
            return rem_start <= end && start <= rem_end;
        }
        if self.prev_context_old.is_none() && self.next_context_old.is_none() && start == 1 {
            return true;
        }
        if allow_boundary_insertion {
            // For human comments, a pure insertion directly bordering `start..=end` counts as
            // touching (e.g., inserting a guard line right above a commented line).
            self.prev_context_old
                .is_some_and(|line| line >= start && line <= end)
                || self
                    .next_context_old
                    .is_some_and(|line| line >= start && line <= end)
        } else {
            // For automated smell findings, a pure insertion only touches when strictly inside a
            // multi-line span (e.g., inserting an assertion inside a test function), avoiding
            // false `Modified` statuses when an unrelated line is added adjacent to a single-line smell.
            start < end
                && self
                    .prev_context_old
                    .is_some_and(|line| line >= start && line < end)
                && self
                    .next_context_old
                    .is_some_and(|line| line > start && line <= end)
        }
    }
}

fn extract_change_blocks(hunk: &Hunk) -> Vec<ChangeBlock> {
    let mut blocks = Vec::new();
    let lines = &hunk.lines;
    let mut idx = 0usize;
    let mut prev_context_old: Option<u32> = None;
    let mut prev_context_new: Option<u32> = None;

    while idx < lines.len() {
        if lines[idx].kind == DiffLineKind::Context {
            prev_context_old = lines[idx].old_line_no;
            prev_context_new = lines[idx].new_line_no;
            idx += 1;
            continue;
        }

        let mut removed_min: Option<u32> = None;
        let mut removed_max: Option<u32> = None;
        let mut added_min: Option<u32> = None;
        let mut added_max: Option<u32> = None;

        while idx < lines.len() && lines[idx].kind != DiffLineKind::Context {
            let line = &lines[idx];
            match line.kind {
                DiffLineKind::Removed => {
                    if let Some(old_no) = line.old_line_no {
                        removed_min = Some(removed_min.map_or(old_no, |cur| cur.min(old_no)));
                        removed_max = Some(removed_max.map_or(old_no, |cur| cur.max(old_no)));
                    }
                }
                DiffLineKind::Added => {
                    if let Some(new_no) = line.new_line_no {
                        added_min = Some(added_min.map_or(new_no, |cur| cur.min(new_no)));
                        added_max = Some(added_max.map_or(new_no, |cur| cur.max(new_no)));
                    }
                }
                DiffLineKind::Context => {}
            }
            idx += 1;
        }

        let (next_context_old, next_context_new) = lines
            .get(idx)
            .filter(|line| line.kind == DiffLineKind::Context)
            .map_or((None, None), |line| (line.old_line_no, line.new_line_no));

        blocks.push(ChangeBlock {
            removed_old_range: removed_min.zip(removed_max),
            added_new_range: added_min.zip(added_max),
            prev_context_old,
            next_context_old,
            prev_context_new,
            next_context_new,
        });
    }

    blocks
}

/// Checks whether checkpoint line span `(start, end)` was touched by any change block in `file`,
/// and maps `(start, end)` into current working-tree coordinates.
fn inspect_span_in_file_diff(
    file: &FileDiff,
    start: u32,
    end: u32,
    allow_boundary_insertion: bool,
) -> (bool, (u32, u32)) {
    let mut touched = false;
    let mut touch_new_min: Option<u32> = None;
    let mut touch_new_max: Option<u32> = None;

    for hunk in &file.hunks {
        for block in extract_change_blocks(hunk) {
            if !block.touches_old_span(start, end, allow_boundary_insertion) {
                continue;
            }
            touched = true;
            if let Some((a_start, a_end)) = block.added_new_range {
                touch_new_min = Some(touch_new_min.map_or(a_start, |cur| cur.min(a_start)));
                touch_new_max = Some(touch_new_max.map_or(a_end, |cur| cur.max(a_end)));
            } else if let Some(anchor) = block
                .next_context_new
                .or(block.prev_context_new)
                .or((hunk.new_start > 0).then_some(hunk.new_start))
            {
                touch_new_min = Some(touch_new_min.map_or(anchor, |cur| cur.min(anchor)));
                touch_new_max = Some(touch_new_max.map_or(anchor, |cur| cur.max(anchor)));
            }
        }
    }

    let mapped_start = map_old_line_to_new(file, start);
    let mapped_end = map_old_line_to_new(file, end);
    let (mut new_start, mut new_end) = normalize_line_span(mapped_start, mapped_end);

    if let (Some(tmin), Some(tmax)) = (touch_new_min, touch_new_max) {
        new_start = new_start.min(tmin).max(1);
        new_end = new_end.max(tmax).max(new_start);
    }

    (touched, (new_start, new_end))
}

/// Maps a 1-based line number from the checkpoint ("old") version of `file` into the current
/// working-tree ("new") line number.
fn map_old_line_to_new(file: &FileDiff, old_line: u32) -> u32 {
    let mut offset: i64 = 0;

    for hunk in &file.hunks {
        if hunk.old_count == 0 {
            if old_line > hunk.old_start {
                offset += i64::from(hunk.new_count);
            }
            continue;
        }

        let hunk_old_start = hunk.old_start;
        let hunk_old_end = hunk
            .old_start
            .saturating_add(hunk.old_count)
            .saturating_sub(1);

        if old_line < hunk_old_start {
            break;
        }
        if old_line > hunk_old_end {
            offset += i64::from(hunk.new_count) - i64::from(hunk.old_count);
            continue;
        }

        // `old_line` falls inside this hunk: check for an exact context line match first.
        for line in &hunk.lines {
            if line.kind == DiffLineKind::Context && line.old_line_no == Some(old_line) {
                if let Some(new_no) = line.new_line_no {
                    return new_no;
                }
            }
        }

        // Otherwise `old_line` was removed inside a change block; map to its replacement or neighbor.
        for block in extract_change_blocks(hunk) {
            if let Some((rem_start, rem_end)) = block.removed_old_range {
                if old_line >= rem_start && old_line <= rem_end {
                    if let Some((add_start, add_end)) = block.added_new_range {
                        let rel = old_line.saturating_sub(rem_start);
                        return add_start.saturating_add(rel).min(add_end);
                    }
                    return block
                        .next_context_new
                        .or(block.prev_context_new)
                        .unwrap_or_else(|| hunk.new_start.max(1));
                }
            }
        }

        return apply_line_offset(old_line, offset);
    }

    apply_line_offset(old_line, offset)
}

fn apply_line_offset(line: u32, offset: i64) -> u32 {
    let shifted = i64::from(line).saturating_add(offset).max(1);
    u32::try_from(shifted).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use crate::diff::parse_unified_diff;

    use super::{inspect_span_in_file_diff, map_old_line_to_new};

    #[test]
    fn change_block_distinguishes_adjacent_replacement_from_pure_insertion() {
        // Patch replaces line 9 only; line 10 is untouched context.
        let replace_line_9 = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -8,4 +8,4 @@
 line8
-line9_old
+line9_new
 line10
 line11
";
        let files = parse_unified_diff(replace_line_9.as_bytes()).unwrap();
        let file = &files[0];

        assert_eq!(inspect_span_in_file_diff(file, 9, 9, true), (true, (9, 9)));
        assert_eq!(
            inspect_span_in_file_diff(file, 10, 10, true),
            (false, (10, 10))
        );
        assert_eq!(inspect_span_in_file_diff(file, 8, 8, true), (false, (8, 8)));

        // Patch purely inserts a guard line between old lines 9 and 10.
        let insert_before_10 = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -8,4 +8,5 @@
 line8
 line9
+if guard { return; }
 line10
 line11
";
        let files = parse_unified_diff(insert_before_10.as_bytes()).unwrap();
        let file = &files[0];

        // For comments (`allow_boundary_insertion = true`), insertion between 9 and 10 borders line 10.
        let (touched, mapped) = inspect_span_in_file_diff(file, 10, 10, true);
        assert!(touched);
        assert_eq!(mapped, (10, 11));
        assert_eq!(map_old_line_to_new(file, 10), 11);
        assert_eq!(map_old_line_to_new(file, 11), 12);

        // For single-line findings (`allow_boundary_insertion = false`), adjacent pure insertion
        // does NOT mark untouched line 10 as modified, while a multi-line span [9, 10] IS touched.
        assert_eq!(
            inspect_span_in_file_diff(file, 10, 10, false),
            (false, (11, 11))
        );
        assert_eq!(
            inspect_span_in_file_diff(file, 9, 10, false),
            (true, (9, 11))
        );

        // Line 11 is NOT touched by insertion between 9 and 10.
        let (touched_11, mapped_11) = inspect_span_in_file_diff(file, 11, 11, true);
        assert!(!touched_11);
        assert_eq!(mapped_11, (12, 12));
    }

    #[test]
    fn maps_unchanged_lines_across_earlier_insertions_and_deletions() {
        let patch = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,5 @@
+a
+b
+c
 line1
 line2
";
        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        let file = &files[0];

        assert_eq!(map_old_line_to_new(file, 1), 4);
        assert_eq!(map_old_line_to_new(file, 20), 23);
        assert_eq!(
            inspect_span_in_file_diff(file, 20, 22, true),
            (false, (23, 25))
        );
    }

    #[test]
    fn find_delta_file_prefers_rename_source_over_newly_added_same_name() {
        use std::path::{Path, PathBuf};

        use crate::diff::{DiffSet, FileDiff, FileStatus};

        use super::find_delta_file_for_checkpoint_path;

        // `a.rs` was renamed to `c.rs` and a brand-new `a.rs` was added at the old path.
        // Because files are sorted by `path`, `a.rs` (Added) precedes `c.rs` (Renamed).
        let diff = DiffSet::new(
            "delta",
            None,
            vec![
                FileDiff::new(PathBuf::from("a.rs"), None, FileStatus::Added, Vec::new()),
                FileDiff::new(
                    PathBuf::from("c.rs"),
                    Some(PathBuf::from("a.rs")),
                    FileStatus::Renamed,
                    Vec::new(),
                ),
            ],
        );

        let matched = find_delta_file_for_checkpoint_path(&diff, Path::new("a.rs")).unwrap();
        assert_eq!(matched.path, Path::new("c.rs"));
        assert_eq!(matched.status, FileStatus::Renamed);
    }
}
