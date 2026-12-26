//! Headless hunk-boundary audit tool for discovering, diagnosing, and regression-testing
//! hunks whose first changed line starts with a closing bracket or parenthesis (`}`, `)`, `]`).
//!
//! Run against this repository's git history:
//! ```text
//! cargo run -p diffvet-core --example hunk_audit -- --repo . --commits 100
//! ```
//!
//! Run against a fixture corpus:
//! ```text
//! cargo run -p diffvet-core --example hunk_audit -- --fixtures crates/diffvet-core/tests/fixtures/hunk_boundaries
//! ```

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use diffvet_core::{
    CommitRange, DiffAlgorithm, DiffLine, DiffLineKind, DiffSet, DiffSource, FileDiff, FileStatus,
    Hunk, HunkSliderShift, Staged, WorkingTree, apply_slider_shifts, parse_unified_diff,
};
use diffvet_langs::{
    FileHunkGrouping, GroupingDiffLine, GroupingHunkInput, GroupingLineKind, HunkGroupingOptions,
    HunkSliderTrace, LanguageRegistry, SlideBlocker, SliderBoundaryMatch, SliderCandidateScore,
    SliderDecision, SliderRunTrace,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Human,
    Json,
}

#[derive(Debug, Clone)]
enum AuditTarget {
    GitCommits {
        repo: PathBuf,
        max_commits: Option<usize>,
    },
    GitRange {
        repo: PathBuf,
        range: String,
    },
    WorkingTree {
        repo: PathBuf,
    },
    Staged {
        repo: PathBuf,
    },
    Fixtures {
        dir: PathBuf,
    },
}

#[derive(Debug, Clone)]
struct CliOptions {
    target: AuditTarget,
    algorithm: DiffAlgorithm,
    format: OutputFormat,
    max_samples: usize,
    include_grouped: bool,
    slidable_only: bool,
    reason_filter: Option<String>,
    lang_filter: Option<String>,
    export_dir: Option<PathBuf>,
    export_limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ClosingLineKind {
    /// Line consists solely of closing delimiters and optional `,`/`;` terminators (e.g., `}`, `},`, `});`).
    PureClosingDelimiter,
    /// Line starts with `}`, `)`, or `]` followed by chaining, control flow, or a comment (e.g., `})?;`, `} else {`).
    ClosingDelimiterWithSuffix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum RootCause {
    /// Already grouped into an earlier enclosing primary hunk by orphan-delimiter grouping.
    GroupedOrphanDelimiter,
    /// Tree-sitter AST sliders did not run (unsupported language, parse error, or missing file content).
    AstUnavailable,
    /// Leading changed run touches an opposite-kind changed line (`-` adjacent to `+`).
    AdjacentOppositeKind,
    /// Slider stopped at the edge of the unified diff hunk context window (`-U3`).
    HunkBoundaryLimit,
    /// Adjacent context line did not match the edge of the changed run byte-for-byte.
    LineMismatch,
    /// Leading line starts with a closing delimiter, but `is_closing_delimiter_only` did not penalize it.
    UnrecognizedClosingLine,
    /// Closing-delimiter penalty applied, yet baseline (or another closing-start candidate) scored higher.
    ScoreLost,
    /// Slider shifted the run, yet the resulting first changed non-blank line still starts with a closing delimiter.
    ShiftedStillClosing,
    /// Changed run had no scorable line coordinates or only blank lines.
    UnscorableOrOther,
}

impl RootCause {
    const fn as_str(self) -> &'static str {
        match self {
            Self::GroupedOrphanDelimiter => "grouped_orphan_delimiter",
            Self::AstUnavailable => "ast_unavailable",
            Self::AdjacentOppositeKind => "adjacent_opposite_kind",
            Self::HunkBoundaryLimit => "hunk_boundary_limit",
            Self::LineMismatch => "line_mismatch",
            Self::UnrecognizedClosingLine => "unrecognized_closing_line",
            Self::ScoreLost => "score_lost",
            Self::ShiftedStillClosing => "shifted_still_closing",
            Self::UnscorableOrOther => "unscorable_or_other",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct TraceBlockerDto {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_edge_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    adjacent_context_line: Option<String>,
}

impl From<&SlideBlocker> for TraceBlockerDto {
    fn from(blocker: &SlideBlocker) -> Self {
        match blocker {
            SlideBlocker::HunkBoundary => Self {
                kind: "hunk_boundary",
                run_edge_line: None,
                adjacent_context_line: None,
            },
            SlideBlocker::NonContextLine => Self {
                kind: "non_context_line",
                run_edge_line: None,
                adjacent_context_line: None,
            },
            SlideBlocker::LineMismatch {
                run_edge_line,
                adjacent_context_line,
            } => Self {
                kind: "line_mismatch",
                run_edge_line: Some(run_edge_line.clone()),
                adjacent_context_line: Some(adjacent_context_line.clone()),
            },
            _ => Self {
                kind: "other",
                run_edge_line: None,
                adjacent_context_line: None,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct CandidateScoreDto {
    delta: isize,
    total_score: i32,
    first_line: u32,
    last_line: u32,
    first_content: String,
    boundary_match: &'static str,
    penalized_closing_start: bool,
    penalized_opening_end: bool,
    blank_line_bonus: i32,
}

impl From<&SliderCandidateScore> for CandidateScoreDto {
    fn from(c: &SliderCandidateScore) -> Self {
        let boundary_match = match c.boundary_match {
            SliderBoundaryMatch::ExactSpan => "exact_span",
            SliderBoundaryMatch::SharedParent => "shared_parent",
            SliderBoundaryMatch::Partial {
                starts_at_first: true,
                ends_at_last: true,
            } => "start+end",
            SliderBoundaryMatch::Partial {
                starts_at_first: true,
                ends_at_last: false,
            } => "start_only",
            SliderBoundaryMatch::Partial {
                starts_at_first: false,
                ends_at_last: true,
            } => "end_only",
            SliderBoundaryMatch::Partial {
                starts_at_first: false,
                ends_at_last: false,
            }
            | SliderBoundaryMatch::None
            | _ => "none",
        };
        Self {
            delta: c.delta,
            total_score: c.total_score,
            first_line: c.first_non_blank_line,
            last_line: c.last_non_blank_line,
            first_content: c.first_non_blank_content.clone(),
            boundary_match,
            penalized_closing_start: c.penalized_closing_start,
            penalized_opening_end: c.penalized_opening_end,
            blank_line_bonus: c.blank_line_bonus,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct RunTraceDto {
    run_start: usize,
    run_end: usize,
    kind: &'static str,
    first_non_blank_content: String,
    max_up: usize,
    max_down: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    up_blocker: Option<TraceBlockerDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    down_blocker: Option<TraceBlockerDto>,
    decision: String,
    candidates: Vec<CandidateScoreDto>,
}

impl From<&SliderRunTrace> for RunTraceDto {
    fn from(run: &SliderRunTrace) -> Self {
        let decision = match run.decision {
            SliderDecision::Shifted { delta } => format!("shifted({delta:+})"),
            SliderDecision::SkippedAdjacentOppositeKind => {
                "skipped_adjacent_opposite_kind".to_owned()
            }
            SliderDecision::NoSlideRoom => "no_slide_room".to_owned(),
            SliderDecision::BaselineWon => "baseline_won".to_owned(),
            SliderDecision::UnscorableRun => "unscorable_run".to_owned(),
            _ => "other".to_owned(),
        };
        Self {
            run_start: run.run_start,
            run_end: run.run_end,
            kind: match run.kind {
                GroupingLineKind::Added => "added",
                GroupingLineKind::Removed => "removed",
                GroupingLineKind::Context => "context",
            },
            first_non_blank_content: run.first_non_blank_content.clone(),
            max_up: run.max_up,
            max_down: run.max_down,
            up_blocker: run.up_blocker.as_ref().map(TraceBlockerDto::from),
            down_blocker: run.down_blocker.as_ref().map(TraceBlockerDto::from),
            decision,
            candidates: run.candidates.iter().map(CandidateScoreDto::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct SuspectHunk {
    source_label: String,
    file_path: String,
    language: String,
    hunk_index: usize,
    header: String,
    grouped_with_hunk_index: Option<usize>,
    has_slide_room: bool,
    leading_line_kind: &'static str,
    leading_line_content: String,
    closing_kind: ClosingLineKind,
    root_cause: RootCause,
    slider_shifts_applied: usize,
    raw_hunk_lines: Vec<String>,
    refined_hunk_lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ast_skip_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    leading_run_trace: Option<RunTraceDto>,
}

#[derive(Debug, Clone, Serialize)]
struct AuditSummary {
    sources_scanned: usize,
    files_scanned: usize,
    hunks_scanned: usize,
    hunks_shifted_by_slider: usize,
    suspect_total: usize,
    suspect_ungrouped: usize,
    suspect_slidable: usize,
    suspect_grouped_orphan: usize,
    by_root_cause: BTreeMap<String, usize>,
    by_language: BTreeMap<String, usize>,
    by_closing_kind: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
struct AuditReport {
    algorithm: String,
    summary: AuditSummary,
    samples_shown: usize,
    samples: Vec<SuspectHunk>,
    exported_fixtures: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct FixtureCaseMeta {
    #[serde(default)]
    description: String,
    #[serde(default = "default_fixture_status")]
    status: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    expected_first_changed_contains: Option<String>,
}

fn default_fixture_status() -> String {
    "fixed".to_owned()
}

#[derive(Debug, Clone, Serialize)]
struct FixtureOutcome {
    name: String,
    category: String,
    status: String,
    passed: bool,
    outcome: &'static str,
    suspect_ungrouped: usize,
    leading_line: Option<String>,
    root_cause: Option<RootCause>,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct FixtureSuiteReport {
    total: usize,
    fixed_passed: usize,
    fixed_failed: usize,
    known_bad_remaining: usize,
    known_bad_newly_fixed: usize,
    cases: Vec<FixtureOutcome>,
}

struct ExportCandidate {
    suspect: SuspectHunk,
    before_content: String,
    after_content: String,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("hunk_audit error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return Ok(ExitCode::SUCCESS);
    }

    let options = parse_args(&args)?;
    let registry = LanguageRegistry::shared_defaults()
        .map_err(|e| format!("failed to initialize language registry: {e}"))?;

    if let AuditTarget::Fixtures { dir } = &options.target {
        return run_fixture_suite(dir, &options, registry);
    }

    let mut summary = AuditSummary::empty();
    let mut all_samples: Vec<SuspectHunk> = Vec::new();
    let mut export_candidates: Vec<ExportCandidate> = Vec::new();

    collect_target_diffs(
        &options,
        registry,
        &mut summary,
        &mut all_samples,
        &mut export_candidates,
    )?;

    let exported_fixtures = if let Some(export_dir) = &options.export_dir {
        export_fixture_candidates(export_dir, &export_candidates, options.export_limit)?
    } else {
        Vec::new()
    };

    all_samples.truncate(options.max_samples);
    let report = AuditReport {
        algorithm: options.algorithm.as_str().to_owned(),
        summary,
        samples_shown: all_samples.len(),
        samples: all_samples,
        exported_fixtures,
    };

    match options.format {
        OutputFormat::Json => {
            let json = serde_json::to_string_pretty(&report)
                .map_err(|e| format!("failed to serialize audit report: {e}"))?;
            println!("{json}");
        }
        OutputFormat::Human => {
            print_human_report(&report);
        }
    }

    Ok(ExitCode::SUCCESS)
}

impl AuditSummary {
    const fn empty() -> Self {
        Self {
            sources_scanned: 0,
            files_scanned: 0,
            hunks_scanned: 0,
            hunks_shifted_by_slider: 0,
            suspect_total: 0,
            suspect_ungrouped: 0,
            suspect_slidable: 0,
            suspect_grouped_orphan: 0,
            by_root_cause: BTreeMap::new(),
            by_language: BTreeMap::new(),
            by_closing_kind: BTreeMap::new(),
        }
    }
}

fn collect_target_diffs(
    options: &CliOptions,
    registry: &LanguageRegistry,
    summary: &mut AuditSummary,
    all_samples: &mut Vec<SuspectHunk>,
    export_candidates: &mut Vec<ExportCandidate>,
) -> Result<(), String> {
    match &options.target {
        AuditTarget::GitCommits { repo, max_commits } => {
            let commits = list_non_merge_commits(repo, *max_commits)?;
            for sha in commits {
                if !commit_has_parent(repo, &sha)? {
                    continue;
                }
                let range = format!("{sha}^..{sha}");
                let diff = match CommitRange::new(repo, &range)
                    .with_algorithm(options.algorithm)
                    .load()
                {
                    Ok(diff) => diff,
                    Err(err) => {
                        eprintln!("warning: skipping {sha}: {err}");
                        continue;
                    }
                };
                summary.sources_scanned += 1;
                let short_sha = sha.get(..10).unwrap_or(&sha);
                let subject = commit_subject(repo, &sha).unwrap_or_default();
                let label = if subject.is_empty() {
                    short_sha.to_owned()
                } else {
                    format!("{short_sha} ({subject})")
                };
                audit_diff_set(
                    &label,
                    &diff,
                    registry,
                    options,
                    summary,
                    all_samples,
                    export_candidates,
                );
            }
        }
        AuditTarget::GitRange { repo, range } => {
            let diff = CommitRange::new(repo, range)
                .with_algorithm(options.algorithm)
                .load()
                .map_err(|e| format!("failed to load range `{range}`: {e}"))?;
            summary.sources_scanned += 1;
            audit_diff_set(
                range,
                &diff,
                registry,
                options,
                summary,
                all_samples,
                export_candidates,
            );
        }
        AuditTarget::WorkingTree { repo } => {
            let diff = WorkingTree::new(repo)
                .with_algorithm(options.algorithm)
                .load()
                .map_err(|e| format!("failed to load working tree diff: {e}"))?;
            summary.sources_scanned += 1;
            audit_diff_set(
                "working-tree",
                &diff,
                registry,
                options,
                summary,
                all_samples,
                export_candidates,
            );
        }
        AuditTarget::Staged { repo } => {
            let diff = Staged::new(repo)
                .with_algorithm(options.algorithm)
                .load()
                .map_err(|e| format!("failed to load staged diff: {e}"))?;
            summary.sources_scanned += 1;
            audit_diff_set(
                "staged",
                &diff,
                registry,
                options,
                summary,
                all_samples,
                export_candidates,
            );
        }
        AuditTarget::Fixtures { .. } => unreachable!(),
    }
    Ok(())
}

fn audit_diff_set(
    source_label: &str,
    diff: &DiffSet,
    registry: &LanguageRegistry,
    options: &CliOptions,
    summary: &mut AuditSummary,
    samples_out: &mut Vec<SuspectHunk>,
    export_candidates: &mut Vec<ExportCandidate>,
) {
    for file in &diff.files {
        if file.hunks.is_empty()
            || !matches!(file.status, FileStatus::Modified | FileStatus::Renamed)
        {
            continue;
        }
        summary.files_scanned += 1;

        let (language_id, grouping, traces, ast_skip_note) = analyze_and_trace_file(registry, file);
        let ctx = FileAuditContext {
            source_label,
            file,
            language_id,
            grouping: grouping.as_ref(),
            traces: traces.as_deref(),
            ast_skip_note: ast_skip_note.as_deref(),
            options,
        };
        for (hunk_idx, hunk) in file.hunks.iter().enumerate() {
            audit_single_hunk(
                &ctx,
                hunk_idx,
                hunk,
                summary,
                samples_out,
                export_candidates,
            );
        }
    }
}

struct FileAuditContext<'a> {
    source_label: &'a str,
    file: &'a FileDiff,
    language_id: &'static str,
    grouping: Option<&'a FileHunkGrouping>,
    traces: Option<&'a [HunkSliderTrace]>,
    ast_skip_note: Option<&'a str>,
    options: &'a CliOptions,
}

fn audit_single_hunk(
    ctx: &FileAuditContext<'_>,
    hunk_idx: usize,
    hunk: &Hunk,
    summary: &mut AuditSummary,
    samples_out: &mut Vec<SuspectHunk>,
    export_candidates: &mut Vec<ExportCandidate>,
) {
    summary.hunks_scanned += 1;
    let shifts: Vec<HunkSliderShift> = ctx
        .grouping
        .and_then(|g| g.hunks.get(hunk_idx))
        .map(|hg| {
            hg.slider_shifts
                .iter()
                .map(|s| HunkSliderShift {
                    original_start: s.original_start,
                    original_end: s.original_end,
                    delta: s.delta,
                })
                .collect()
        })
        .unwrap_or_default();
    if !shifts.is_empty() {
        summary.hunks_shifted_by_slider += 1;
    }

    let refined = apply_slider_shifts(hunk, &shifts);
    let Some((first_changed_idx, first_changed)) = refined
        .iter()
        .enumerate()
        .find(|(_, l)| l.kind != DiffLineKind::Context && !l.content.trim().is_empty())
    else {
        return;
    };

    let Some(closing_kind) = classify_leading_closing_line(&first_changed.content) else {
        return;
    };

    let grouped_with = ctx
        .grouping
        .and_then(|g| g.primary_for_member(hunk_idx))
        .map(|g| g.primary_hunk_index);
    let hunk_trace = ctx.traces.and_then(|all| all.get(hunk_idx));
    let leading_run_trace = find_leading_run_trace(hunk_trace, hunk, first_changed_idx);
    let has_slide_room = leading_run_trace.is_some_and(|r| r.max_up > 0 || r.max_down > 0);
    let root_cause = classify_root_cause(
        grouped_with,
        ctx.ast_skip_note,
        leading_run_trace,
        shifts.len(),
    );

    record_suspect_metrics(
        summary,
        grouped_with.is_some(),
        has_slide_room,
        root_cause,
        ctx.language_id,
        closing_kind,
    );

    if !matches_sample_filters(
        ctx.options,
        grouped_with.is_some(),
        has_slide_room,
        root_cause,
        ctx.language_id,
    ) {
        return;
    }

    let suspect = SuspectHunk {
        source_label: ctx.source_label.to_owned(),
        file_path: ctx.file.path.display().to_string(),
        language: ctx.language_id.to_owned(),
        hunk_index: hunk_idx,
        header: hunk.header.clone(),
        grouped_with_hunk_index: grouped_with,
        has_slide_room,
        leading_line_kind: diff_line_kind_str(first_changed.kind),
        leading_line_content: first_changed.content.clone(),
        closing_kind,
        root_cause,
        slider_shifts_applied: shifts.len(),
        raw_hunk_lines: format_hunk_lines(&hunk.lines),
        refined_hunk_lines: format_hunk_lines(&refined),
        ast_skip_note: ctx.ast_skip_note.map(ToOwned::to_owned),
        leading_run_trace: leading_run_trace.map(RunTraceDto::from),
    };

    if ctx.options.export_dir.is_some() && export_candidates.len() < ctx.options.export_limit {
        if let (Some(before), Some(after)) = (
            ctx.file.before_content_utf8(),
            ctx.file.after_content_utf8(),
        ) {
            export_candidates.push(ExportCandidate {
                suspect: suspect.clone(),
                before_content: before.to_owned(),
                after_content: after.to_owned(),
            });
        }
    }

    samples_out.push(suspect);
}

fn record_suspect_metrics(
    summary: &mut AuditSummary,
    is_grouped: bool,
    has_slide_room: bool,
    root_cause: RootCause,
    language_id: &str,
    closing_kind: ClosingLineKind,
) {
    summary.suspect_total += 1;
    if is_grouped {
        summary.suspect_grouped_orphan += 1;
    } else {
        summary.suspect_ungrouped += 1;
        if has_slide_room {
            summary.suspect_slidable += 1;
        }
    }
    *summary
        .by_root_cause
        .entry(root_cause.as_str().to_owned())
        .or_insert(0) += 1;
    *summary
        .by_language
        .entry(language_id.to_owned())
        .or_insert(0) += 1;
    *summary
        .by_closing_kind
        .entry(match closing_kind {
            ClosingLineKind::PureClosingDelimiter => "pure_closing_delimiter".to_owned(),
            ClosingLineKind::ClosingDelimiterWithSuffix => {
                "closing_delimiter_with_suffix".to_owned()
            }
        })
        .or_insert(0) += 1;
}

fn matches_sample_filters(
    options: &CliOptions,
    is_grouped: bool,
    has_slide_room: bool,
    root_cause: RootCause,
    language_id: &str,
) -> bool {
    if is_grouped && !options.include_grouped {
        return false;
    }
    if options.slidable_only && !has_slide_room {
        return false;
    }
    if let Some(reason_filter) = &options.reason_filter {
        if root_cause.as_str() != reason_filter {
            return false;
        }
    }
    if let Some(lang_filter) = &options.lang_filter {
        if !language_id.eq_ignore_ascii_case(lang_filter) {
            return false;
        }
    }
    true
}

fn analyze_and_trace_file(
    registry: &LanguageRegistry,
    file: &FileDiff,
) -> (
    &'static str,
    Option<FileHunkGrouping>,
    Option<Vec<HunkSliderTrace>>,
    Option<String>,
) {
    let Some(before_src) = file.before_content_utf8() else {
        return (
            "unknown",
            None,
            None,
            Some("missing or non-UTF8 before_content (patch-only diff)".to_owned()),
        );
    };
    let Some(after_src) = file.after_content_utf8() else {
        return (
            "unknown",
            None,
            None,
            Some("missing or non-UTF8 after_content (patch-only diff)".to_owned()),
        );
    };

    let Some(lang) = registry.for_path_and_content(&file.path, after_src) else {
        return (
            "unsupported",
            None,
            None,
            Some(format!(
                "no Tree-sitter language pack registered for `{}`",
                file.path.display()
            )),
        );
    };
    let lang_id = lang.id();

    let Ok(before_parsed) = registry.parse_with_id(lang_id, before_src) else {
        return (
            lang_id,
            None,
            None,
            Some("Tree-sitter failed to parse before_content".to_owned()),
        );
    };
    let Ok(after_parsed) = registry.parse_with_id(lang_id, after_src) else {
        return (
            lang_id,
            None,
            None,
            Some("Tree-sitter failed to parse after_content".to_owned()),
        );
    };

    if before_parsed.has_syntax_errors() || after_parsed.has_syntax_errors() {
        return (
            lang_id,
            None,
            None,
            Some("syntax errors in before or after AST; grouping skipped".to_owned()),
        );
    }

    let borrowed_lines: Vec<Vec<GroupingDiffLine<'_>>> = file
        .hunks
        .iter()
        .map(|hunk| {
            hunk.lines
                .iter()
                .map(|line| GroupingDiffLine {
                    kind: match line.kind {
                        DiffLineKind::Context => GroupingLineKind::Context,
                        DiffLineKind::Added => GroupingLineKind::Added,
                        DiffLineKind::Removed => GroupingLineKind::Removed,
                    },
                    old_line_no: line.old_line_no,
                    new_line_no: line.new_line_no,
                    content: line.content.as_str(),
                })
                .collect()
        })
        .collect();

    let inputs: Vec<GroupingHunkInput<'_>> = file
        .hunks
        .iter()
        .zip(&borrowed_lines)
        .map(|(hunk, lines)| GroupingHunkInput {
            old_lines: (hunk.old_count > 0)
                .then(|| (hunk.old_start, hunk.old_start + hunk.old_count - 1)),
            new_lines: (hunk.new_count > 0)
                .then(|| (hunk.new_start, hunk.new_start + hunk.new_count - 1)),
            lines: lines.as_slice(),
        })
        .collect();

    let grouping = before_parsed.analyze_hunk_grouping_against(
        &after_parsed,
        &inputs,
        HunkGroupingOptions::default(),
    );
    let traces = before_parsed.trace_hunk_sliders_against(&after_parsed, &inputs);
    (lang_id, Some(grouping), Some(traces), None)
}

fn find_leading_run_trace<'a>(
    hunk_trace: Option<&'a HunkSliderTrace>,
    raw_hunk: &Hunk,
    refined_first_changed_idx: usize,
) -> Option<&'a SliderRunTrace> {
    let trace = hunk_trace?;
    if trace.runs.is_empty() {
        return None;
    }
    let raw_first = raw_hunk
        .lines
        .iter()
        .position(|l| l.kind != DiffLineKind::Context && !l.content.trim().is_empty())
        .unwrap_or(refined_first_changed_idx);
    trace
        .runs
        .iter()
        .find(|r| raw_first >= r.run_start && raw_first < r.run_end)
        .or_else(|| trace.runs.first())
}

fn classify_leading_closing_line(content: &str) -> Option<ClosingLineKind> {
    let trimmed = content.trim();
    let first = trimmed.bytes().next()?;
    if !matches!(first, b'}' | b')' | b']') {
        return None;
    }

    let is_pure = trimmed
        .bytes()
        .all(|b| matches!(b, b'}' | b')' | b']' | b',' | b';' | b' ' | b'\t'));
    if is_pure {
        Some(ClosingLineKind::PureClosingDelimiter)
    } else {
        Some(ClosingLineKind::ClosingDelimiterWithSuffix)
    }
}

fn classify_root_cause(
    grouped_with: Option<usize>,
    ast_skip_note: Option<&str>,
    leading_run_trace: Option<&SliderRunTrace>,
    shifts_applied: usize,
) -> RootCause {
    if grouped_with.is_some() {
        return RootCause::GroupedOrphanDelimiter;
    }
    if ast_skip_note.is_some() {
        return RootCause::AstUnavailable;
    }
    let Some(run) = leading_run_trace else {
        return RootCause::UnscorableOrOther;
    };
    match run.decision {
        SliderDecision::SkippedAdjacentOppositeKind => RootCause::AdjacentOppositeKind,
        SliderDecision::Shifted { .. } => RootCause::ShiftedStillClosing,
        SliderDecision::NoSlideRoom => {
            if matches!(run.down_blocker, Some(SlideBlocker::HunkBoundary))
                || matches!(run.up_blocker, Some(SlideBlocker::HunkBoundary))
            {
                RootCause::HunkBoundaryLimit
            } else if matches!(
                run.down_blocker,
                Some(SlideBlocker::LineMismatch { .. } | SlideBlocker::NonContextLine)
            ) || matches!(
                run.up_blocker,
                Some(SlideBlocker::LineMismatch { .. } | SlideBlocker::NonContextLine)
            ) {
                RootCause::LineMismatch
            } else {
                RootCause::UnscorableOrOther
            }
        }
        SliderDecision::BaselineWon => {
            let baseline = run.candidates.iter().find(|c| c.delta == 0);
            if baseline.is_some_and(|b| !b.penalized_closing_start) {
                RootCause::UnrecognizedClosingLine
            } else if shifts_applied > 0 {
                RootCause::ShiftedStillClosing
            } else {
                RootCause::ScoreLost
            }
        }
        SliderDecision::UnscorableRun | _ => RootCause::UnscorableOrOther,
    }
}

fn diff_line_kind_str(kind: DiffLineKind) -> &'static str {
    match kind {
        DiffLineKind::Context => "context",
        DiffLineKind::Added => "added",
        DiffLineKind::Removed => "removed",
    }
}

fn format_hunk_lines(lines: &[DiffLine]) -> Vec<String> {
    lines
        .iter()
        .map(|l| {
            let prefix = match l.kind {
                DiffLineKind::Context => ' ',
                DiffLineKind::Added => '+',
                DiffLineKind::Removed => '-',
            };
            let old_s = l
                .old_line_no
                .map_or_else(|| "    ".to_owned(), |n| format!("{n:4}"));
            let new_s = l
                .new_line_no
                .map_or_else(|| "    ".to_owned(), |n| format!("{n:4}"));
            format!("{old_s} {new_s} {prefix}{}", l.content)
        })
        .collect()
}

fn print_human_report(report: &AuditReport) {
    let s = &report.summary;
    println!("=== Hunk Boundary Audit ({}) ===", report.algorithm);
    println!(
        "Scanned: {} source(s), {} file(s), {} hunk(s) ({} slider-shifted)",
        s.sources_scanned, s.files_scanned, s.hunks_scanned, s.hunks_shifted_by_slider
    );
    let pct = if s.hunks_scanned > 0 {
        let num = u64::try_from(s.suspect_ungrouped).unwrap_or(0) * 10_000;
        let den = u64::try_from(s.hunks_scanned).unwrap_or(1);
        let bps = num / den;
        format!("{}.{:02}%", bps / 100, bps % 100)
    } else {
        "0.00%".to_owned()
    };
    println!(
        "Closing-delim-leading hunks: {} total ({} ungrouped [{pct}], {} slidable, {} grouped orphan)",
        s.suspect_total, s.suspect_ungrouped, s.suspect_slidable, s.suspect_grouped_orphan
    );

    if !s.by_root_cause.is_empty() {
        println!("\nBy root cause:");
        let mut sorted: Vec<(&String, &usize)> = s.by_root_cause.iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        for (cause, count) in sorted {
            println!("  {count:4}  {cause}");
        }
    }
    if !s.by_language.is_empty() {
        println!("\nBy language:");
        let mut sorted: Vec<(&String, &usize)> = s.by_language.iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        for (lang, count) in sorted {
            println!("  {count:4}  {lang}");
        }
    }
    if !s.by_closing_kind.is_empty() {
        println!("\nBy leading closing-line kind:");
        for (kind, count) in &s.by_closing_kind {
            println!("  {count:4}  {kind}");
        }
    }

    if !report.exported_fixtures.is_empty() {
        println!("\nExported {} fixture(s):", report.exported_fixtures.len());
        for path in &report.exported_fixtures {
            println!("  - {path}");
        }
    }

    if report.samples.is_empty() {
        println!("\nNo matching suspect samples to display.");
        return;
    }

    println!(
        "\n--- Samples (showing {} of {} ungrouped/matching) ---",
        report.samples.len(),
        s.suspect_ungrouped
    );
    for (idx, sample) in report.samples.iter().enumerate() {
        print_sample(idx + 1, report.samples.len(), sample);
    }
}

fn print_sample(num: usize, total: usize, sample: &SuspectHunk) {
    println!(
        "\n[{num}/{total}] {} :: {} (hunk #{}, lang={}, cause={})",
        sample.source_label,
        sample.file_path,
        sample.hunk_index,
        sample.language,
        sample.root_cause.as_str()
    );
    println!(
        "  header: {} | leading ({}): `{}`",
        sample.header, sample.leading_line_kind, sample.leading_line_content
    );
    if let Some(note) = &sample.ast_skip_note {
        println!("  ast_skip: {note}");
    }
    if let Some(run) = &sample.leading_run_trace {
        println!(
            "  slider_trace: run=[{}..{}) kind={} decision={} max_up={} max_down={}",
            run.run_start, run.run_end, run.kind, run.decision, run.max_up, run.max_down
        );
        if let Some(up) = &run.up_blocker {
            print_blocker("up_blocker", up);
        }
        if let Some(down) = &run.down_blocker {
            print_blocker("down_blocker", down);
        }
        for cand in &run.candidates {
            println!(
                "    cand delta={:+}: score={:5} lines={}..={} ast={} close_pen={} open_pen={} blank={:+} first=`{}`",
                cand.delta,
                cand.total_score,
                cand.first_line,
                cand.last_line,
                cand.boundary_match,
                cand.penalized_closing_start,
                cand.penalized_opening_end,
                cand.blank_line_bonus,
                cand.first_content
            );
        }
    }
    println!("  refined hunk:");
    for line in sample.refined_hunk_lines.iter().take(24) {
        println!("    {line}");
    }
    if sample.refined_hunk_lines.len() > 24 {
        println!(
            "    ... ({} more lines)",
            sample.refined_hunk_lines.len() - 24
        );
    }
}

fn print_blocker(label: &str, blocker: &TraceBlockerDto) {
    if let (Some(edge), Some(ctx)) = (&blocker.run_edge_line, &blocker.adjacent_context_line) {
        println!(
            "  {label}: {} (run_edge=`{edge}` vs adj_ctx=`{ctx}`)",
            blocker.kind
        );
    } else {
        println!("  {label}: {}", blocker.kind);
    }
}

fn export_fixture_candidates(
    export_dir: &Path,
    candidates: &[ExportCandidate],
    limit: usize,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(export_dir).map_err(|e| {
        format!(
            "failed to create export dir `{}`: {e}",
            export_dir.display()
        )
    })?;
    let mut written = Vec::new();

    for (idx, cand) in candidates.iter().take(limit).enumerate() {
        let ext = Path::new(&cand.suspect.file_path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("txt");
        let file_stem = Path::new(&cand.suspect.file_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sample");
        let slug = sanitize_slug(&format!(
            "{:02}_{}_{}_h{}",
            idx + 1,
            cand.suspect.root_cause.as_str(),
            file_stem,
            cand.suspect.hunk_index
        ));
        let case_dir = export_dir.join(&slug);
        fs::create_dir_all(&case_dir)
            .map_err(|e| format!("failed to create `{}`: {e}", case_dir.display()))?;

        fs::write(case_dir.join(format!("before.{ext}")), &cand.before_content)
            .map_err(|e| format!("failed to write before.{ext}: {e}"))?;
        fs::write(case_dir.join(format!("after.{ext}")), &cand.after_content)
            .map_err(|e| format!("failed to write after.{ext}: {e}"))?;

        let meta = format!(
            "description = {:?}\nstatus = \"known_bad\"\ncategory = {:?}\nfile_name = {:?}\nsource = {:?}\nhunk_index = {}\nleading_line = {:?}\n",
            format!(
                "Harvested from {} ({} hunk #{})",
                cand.suspect.source_label, cand.suspect.file_path, cand.suspect.hunk_index
            ),
            cand.suspect.root_cause.as_str(),
            format!("sample.{ext}"),
            cand.suspect.source_label,
            cand.suspect.hunk_index,
            cand.suspect.leading_line_content,
        );
        fs::write(case_dir.join("case.toml"), meta)
            .map_err(|e| format!("failed to write case.toml: {e}"))?;
        written.push(case_dir.display().to_string());
    }

    Ok(written)
}

fn sanitize_slug(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    out
}

fn run_fixture_suite(
    dir: &Path,
    options: &CliOptions,
    registry: &LanguageRegistry,
) -> Result<ExitCode, String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("failed to read fixtures dir `{}`: {e}", dir.display()))?
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("case.toml").exists())
        .collect();
    entries.sort();

    let mut report = FixtureSuiteReport {
        total: 0,
        fixed_passed: 0,
        fixed_failed: 0,
        known_bad_remaining: 0,
        known_bad_newly_fixed: 0,
        cases: Vec::new(),
    };

    for case_dir in entries {
        let outcome = evaluate_fixture_case(&case_dir, options, registry)?;
        report.total += 1;
        match outcome.outcome {
            "passed" => report.fixed_passed += 1,
            "regression" => report.fixed_failed += 1,
            "newly_fixed" => report.known_bad_newly_fixed += 1,
            _ => report.known_bad_remaining += 1,
        }
        report.cases.push(outcome);
    }

    match options.format {
        OutputFormat::Json => {
            let json = serde_json::to_string_pretty(&report)
                .map_err(|e| format!("failed to serialize fixture report: {e}"))?;
            println!("{json}");
        }
        OutputFormat::Human => print_fixture_scorecard(&report),
    }

    if report.fixed_failed > 0 {
        Ok(ExitCode::FAILURE)
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn evaluate_fixture_case(
    case_dir: &Path,
    options: &CliOptions,
    registry: &LanguageRegistry,
) -> Result<FixtureOutcome, String> {
    let meta_path = case_dir.join("case.toml");
    let name = case_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_owned();
    let meta_text = fs::read_to_string(&meta_path)
        .map_err(|e| format!("failed to read `{}`: {e}", meta_path.display()))?;
    let meta: FixtureCaseMeta = toml::from_str(&meta_text)
        .map_err(|e| format!("failed to parse `{}`: {e}", meta_path.display()))?;

    let (before_path, after_path, ext) = find_before_after_files(case_dir)?;
    let before = fs::read_to_string(&before_path)
        .map_err(|e| format!("failed to read `{}`: {e}", before_path.display()))?;
    let after = fs::read_to_string(&after_path)
        .map_err(|e| format!("failed to read `{}`: {e}", after_path.display()))?;
    let file_name = meta
        .file_name
        .clone()
        .unwrap_or_else(|| format!("sample.{ext}"));
    let algorithm = match meta.algorithm.as_deref() {
        Some(alg) => parse_algorithm(alg)?,
        None => options.algorithm,
    };

    let diff = diff_before_after_via_git(&file_name, &before, &after, algorithm)?;
    let mut summary = AuditSummary::empty();
    let mut samples = Vec::new();
    let mut exports = Vec::new();
    let fixture_opts = CliOptions {
        include_grouped: false,
        slidable_only: false,
        reason_filter: None,
        lang_filter: None,
        export_dir: None,
        ..options.clone()
    };
    audit_diff_set(
        &name,
        &diff,
        registry,
        &fixture_opts,
        &mut summary,
        &mut samples,
        &mut exports,
    );

    let mut expect_ok = summary.suspect_ungrouped == 0;
    let mut note = (!meta.description.is_empty()).then_some(meta.description);
    if let Some(expected_substr) = &meta.expected_first_changed_contains {
        let first_line = first_refined_changed_line(&diff, registry);
        if !first_line
            .as_deref()
            .is_some_and(|l| l.contains(expected_substr.as_str()))
        {
            expect_ok = false;
            note = Some(format!(
                "expected first changed line to contain `{expected_substr}`, got `{}`",
                first_line.unwrap_or_default()
            ));
        }
    }

    let (passed, outcome) = if meta.status == "known_bad" {
        if expect_ok {
            (true, "newly_fixed")
        } else {
            (true, "known_bad")
        }
    } else if expect_ok {
        (true, "passed")
    } else {
        (false, "regression")
    };

    Ok(FixtureOutcome {
        name,
        category: meta.category,
        status: meta.status,
        passed,
        outcome,
        suspect_ungrouped: summary.suspect_ungrouped,
        leading_line: samples.first().map(|s| s.leading_line_content.clone()),
        root_cause: samples.first().map(|s| s.root_cause),
        note,
    })
}

fn print_fixture_scorecard(report: &FixtureSuiteReport) {
    println!("=== Hunk Boundary Fixture Scorecard ===");
    println!(
        "Total: {} | fixed passed: {} | fixed regressions: {} | known_bad remaining: {} | known_bad newly fixed: {}",
        report.total,
        report.fixed_passed,
        report.fixed_failed,
        report.known_bad_remaining,
        report.known_bad_newly_fixed
    );
    for case in &report.cases {
        let cause = case
            .root_cause
            .map_or_else(|| "-".to_owned(), |c| c.as_str().to_owned());
        let lead = case.leading_line.as_deref().unwrap_or("-");
        println!(
            "  [{:11}] {:32} cat={:24} cause={:24} leading=`{lead}`",
            case.outcome, case.name, case.category, cause
        );
    }
}

fn first_refined_changed_line(diff: &DiffSet, registry: &LanguageRegistry) -> Option<String> {
    let file = diff.files.first()?;
    let hunk = file.hunks.first()?;
    let (_, grouping, _, _) = analyze_and_trace_file(registry, file);
    let shifts: Vec<HunkSliderShift> = grouping
        .as_ref()
        .and_then(|g| g.hunks.first())
        .map(|hg| {
            hg.slider_shifts
                .iter()
                .map(|s| HunkSliderShift {
                    original_start: s.original_start,
                    original_end: s.original_end,
                    delta: s.delta,
                })
                .collect()
        })
        .unwrap_or_default();
    let refined = apply_slider_shifts(hunk, &shifts);
    refined
        .into_iter()
        .find(|l| l.kind != DiffLineKind::Context && !l.content.trim().is_empty())
        .map(|l| l.content)
}

fn find_before_after_files(case_dir: &Path) -> Result<(PathBuf, PathBuf, String), String> {
    let mut before: Option<(PathBuf, String)> = None;
    let mut after: Option<PathBuf> = None;

    for entry in fs::read_dir(case_dir)
        .map_err(|e| format!("failed to read `{}`: {e}", case_dir.display()))?
    {
        let path = entry.map_err(|e| format!("dir entry error: {e}"))?.path();
        if !path.is_file() {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("txt")
            .to_owned();
        if stem == "before" {
            before = Some((path, ext));
        } else if stem == "after" {
            after = Some(path);
        }
    }

    match (before, after) {
        (Some((b, ext)), Some(a)) => Ok((b, a, ext)),
        _ => Err(format!(
            "fixture `{}` must contain `before.<ext>` and `after.<ext>`",
            case_dir.display()
        )),
    }
}

fn diff_before_after_via_git(
    file_name: &str,
    before: &str,
    after: &str,
    algorithm: DiffAlgorithm,
) -> Result<DiffSet, String> {
    let temp = TempDir::new("hunk-audit-fixture")?;
    let before_path = temp.path().join("before.tmp");
    let after_path = temp.path().join("after.tmp");
    fs::write(&before_path, before).map_err(|e| format!("write before failed: {e}"))?;
    fs::write(&after_path, after).map_err(|e| format!("write after failed: {e}"))?;

    let output = Command::new("git")
        .args([
            "-c",
            "color.ui=never",
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--indent-heuristic",
            algorithm.as_git_flag(),
            "--",
        ])
        .arg(&before_path)
        .arg(&after_path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to invoke git diff --no-index: {e}"))?;

    // `git diff --no-index` exits 0 when identical, 1 when differences exist, >1 on error.
    let code = output.status.code().unwrap_or(2);
    if code > 1 {
        return Err(format!(
            "git diff --no-index failed (exit {code}): {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let mut files = parse_unified_diff(&output.stdout)
        .map_err(|e| format!("parse_unified_diff failed: {e}"))?;
    for file in &mut files {
        file.path = PathBuf::from(file_name);
        file.old_path = None;
        file.status = FileStatus::Modified;
        file.set_contents(
            Some(before.as_bytes().to_vec()),
            Some(after.as_bytes().to_vec()),
        );
    }
    Ok(DiffSet::new("fixture", None, files))
}

fn list_non_merge_commits(repo: &Path, max_commits: Option<usize>) -> Result<Vec<String>, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["rev-list", "--no-merges", "HEAD"]);
    if let Some(limit) = max_commits {
        cmd.arg("-n").arg(limit.to_string());
    }
    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to invoke git rev-list: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git rev-list failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn commit_has_parent(repo: &Path, sha: &str) -> Result<bool, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet", &format!("{sha}^")])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to check parent of {sha}: {e}"))?;
    Ok(output.status.success())
}

fn commit_subject(repo: &Path, sha: &str) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["show", "-s", "--format=%s", sha])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[derive(Default)]
enum CommitLimit {
    #[default]
    Default,
    Count(usize),
    All,
}

#[derive(Default)]
enum TargetOverride {
    #[default]
    GitCommits,
    GitRange(String),
    WorkingTree,
    Staged,
    Fixtures(PathBuf),
}

#[derive(Default)]
struct RawCliState {
    repo: Option<PathBuf>,
    commit_limit: CommitLimit,
    target_override: TargetOverride,
    algorithm: Option<DiffAlgorithm>,
    format: Option<OutputFormat>,
    max_samples: Option<usize>,
    include_grouped: bool,
    slidable_only: bool,
    reason_filter: Option<String>,
    lang_filter: Option<String>,
    export_dir: Option<PathBuf>,
    export_limit: Option<usize>,
}

fn parse_args(args: &[String]) -> Result<CliOptions, String> {
    let mut state = RawCliState::default();
    let mut i = 0usize;
    while i < args.len() {
        apply_cli_arg(&mut state, args, &mut i)?;
        i += 1;
    }

    let repo = state.repo.unwrap_or_else(|| PathBuf::from("."));
    let max_commits = match state.commit_limit {
        CommitLimit::Default => Some(50),
        CommitLimit::Count(n) => Some(n),
        CommitLimit::All => None,
    };
    let target = match state.target_override {
        TargetOverride::Fixtures(dir) => AuditTarget::Fixtures { dir },
        TargetOverride::WorkingTree => AuditTarget::WorkingTree { repo },
        TargetOverride::Staged => AuditTarget::Staged { repo },
        TargetOverride::GitRange(range) => AuditTarget::GitRange { repo, range },
        TargetOverride::GitCommits => AuditTarget::GitCommits { repo, max_commits },
    };

    Ok(CliOptions {
        target,
        algorithm: state.algorithm.unwrap_or(DiffAlgorithm::Histogram),
        format: state.format.unwrap_or(OutputFormat::Human),
        max_samples: state.max_samples.unwrap_or(15),
        include_grouped: state.include_grouped,
        slidable_only: state.slidable_only,
        reason_filter: state.reason_filter,
        lang_filter: state.lang_filter,
        export_dir: state.export_dir,
        export_limit: state.export_limit.unwrap_or(10),
    })
}

fn apply_cli_arg(state: &mut RawCliState, args: &[String], i: &mut usize) -> Result<(), String> {
    match args[*i].as_str() {
        "--repo" => state.repo = Some(PathBuf::from(next_value(args, i, "--repo")?)),
        "--commits" => {
            let raw = next_value(args, i, "--commits")?;
            let n = raw
                .parse::<usize>()
                .map_err(|_| format!("invalid `--commits` value `{raw}`"))?;
            state.commit_limit = CommitLimit::Count(n);
        }
        "--all-commits" => state.commit_limit = CommitLimit::All,
        "--range" => {
            state.target_override =
                TargetOverride::GitRange(next_value(args, i, "--range")?.to_owned());
        }
        "--working-tree" => state.target_override = TargetOverride::WorkingTree,
        "--staged" => state.target_override = TargetOverride::Staged,
        "--fixtures" => {
            state.target_override =
                TargetOverride::Fixtures(PathBuf::from(next_value(args, i, "--fixtures")?));
        }
        "--algorithm" => {
            state.algorithm = Some(parse_algorithm(next_value(args, i, "--algorithm")?)?);
        }
        "--format" => {
            state.format = Some(match next_value(args, i, "--format")? {
                "human" => OutputFormat::Human,
                "json" => OutputFormat::Json,
                other => {
                    return Err(format!(
                        "invalid `--format` `{other}` (expected human|json)"
                    ));
                }
            });
        }
        "--max-samples" => {
            let raw = next_value(args, i, "--max-samples")?;
            state.max_samples = Some(
                raw.parse::<usize>()
                    .map_err(|_| format!("invalid `--max-samples` value `{raw}`"))?,
            );
        }
        "--include-grouped" => state.include_grouped = true,
        "--slidable-only" => state.slidable_only = true,
        "--reason" => state.reason_filter = Some(next_value(args, i, "--reason")?.to_owned()),
        "--lang" => state.lang_filter = Some(next_value(args, i, "--lang")?.to_owned()),
        "--export-dir" => {
            state.export_dir = Some(PathBuf::from(next_value(args, i, "--export-dir")?));
        }
        "--export-limit" => {
            let raw = next_value(args, i, "--export-limit")?;
            state.export_limit = Some(
                raw.parse::<usize>()
                    .map_err(|_| format!("invalid `--export-limit` value `{raw}`"))?,
            );
        }
        other => return Err(format!("unrecognized argument `{other}` (use --help)")),
    }
    Ok(())
}

fn next_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for `{flag}`"))
}

fn parse_algorithm(raw: &str) -> Result<DiffAlgorithm, String> {
    match raw {
        "histogram" => Ok(DiffAlgorithm::Histogram),
        "patience" => Ok(DiffAlgorithm::Patience),
        "myers" => Ok(DiffAlgorithm::Myers),
        other => Err(format!(
            "invalid `--algorithm` `{other}` (expected histogram|patience|myers)"
        )),
    }
}

fn print_usage() {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(
        out,
        "hunk_audit — discover and diagnose hunks starting with closing brackets/parens\n\
         \n\
         USAGE:\n\
         \tcargo run -p diffvet-core --example hunk_audit -- [OPTIONS]\n\
         \n\
         TARGETS (default: --repo . --commits 50):\n\
         \t--repo <PATH>           Git repository to inspect (default: .)\n\
         \t--commits <N>           Scan the latest N non-merge commits (default: 50)\n\
         \t--all-commits           Scan every non-merge commit reachable from HEAD\n\
         \t--range <REV-RANGE>     Scan a single git commit range (e.g. main~10..main)\n\
         \t--working-tree          Scan uncommitted working-tree changes\n\
         \t--staged                Scan staged changes\n\
         \t--fixtures <DIR>        Evaluate a hunk_boundaries fixture directory\n\
         \n\
         OPTIONS:\n\
         \t--algorithm <ALG>       histogram (default) | patience | myers\n\
         \t--format <FMT>          human (default) | json\n\
         \t--max-samples <N>       Maximum detailed samples to display (default: 15)\n\
         \t--include-grouped       Include hunks already grouped as orphan delimiters\n\
         \t--slidable-only         Show only hunks where the leading run has valid slide room\n\
         \t--reason <CAUSE>        Filter displayed samples to a single root cause\n\
         \t--lang <LANG>           Filter displayed samples to a language id\n\
         \t--export-dir <DIR>      Export matching suspect hunks as fixture directories\n\
         \t--export-limit <N>      Maximum fixtures to export (default: 10)"
    );
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)
            .map_err(|e| format!("failed to create temp dir `{}`: {e}", path.display()))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
