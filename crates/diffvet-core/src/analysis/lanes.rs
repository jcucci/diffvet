//! Risk-based review lane bucketing, ordering, and [`ReviewBudget`] calculation.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use diffvet_langs::VisibilityLevel;

use crate::analyzer::{AnalyzerDiagnostic, AnalyzerMetadata};
use crate::config::{Config, RuleId, RuleSeverity};
use crate::diff::{DiffLineKind, DiffSet, FileDiff, Hunk, HunkId};
use crate::rules::helpers::{
    contains_word, hunk_header_looks_like_rust_tests, hunk_line_starts_cfg_test_mod,
    hunk_removed_line_starts_cfg_test_mod, is_rust_test_line, is_test_file, rust_cfg_test_ranges,
    single_quote_mode, split_line_code_and_comments,
};
use crate::rules::tier1::is_sensitive_env_file;
use crate::rules::tier2::match_symbols;
use crate::rules::{AstDiffSet, AstFileDiff, Finding, HeuristicRegistry, RuleCategory};

use super::mechanical::{FileMechanicalState, MechanicalClassifier};
use super::moved::{MovedCodeAnalysis, detect_moved_code};
use super::{
    AnalysisReport, FileAnalysis, FlagReason, HunkAnalysis, HunkSliderShift, ReindentedBlock,
    ReindentedLinePair, ReviewBudget, ReviewGroup, ReviewLane,
};

/// Classifies every [`FileDiff`] and [`Hunk`] in `diff` into [`ReviewLane`] buckets,
/// orders files by review risk and module proximity, and computes [`ReviewBudget`] metrics.
#[must_use]
pub fn build_analysis_report(
    diff: &DiffSet,
    config: &Config,
    findings: Vec<Finding>,
    ast: Option<&AstDiffSet>,
    heuristics: &HeuristicRegistry,
) -> AnalysisReport {
    build_analysis_report_with_analyzers(
        diff,
        config,
        findings,
        ast,
        heuristics,
        Vec::new(),
        Vec::new(),
    )
}

/// Classifies every [`FileDiff`] and [`Hunk`] in `diff` into [`ReviewLane`] buckets and attaches
/// Deep Analyzer metadata and diagnostics to the resulting [`AnalysisReport`].
#[must_use]
pub fn build_analysis_report_with_analyzers(
    diff: &DiffSet,
    config: &Config,
    findings: Vec<Finding>,
    ast: Option<&AstDiffSet>,
    heuristics: &HeuristicRegistry,
    analyzer_metadata: Vec<AnalyzerMetadata>,
    analyzer_diagnostics: Vec<AnalyzerDiagnostic>,
) -> AnalysisReport {
    let mechanical = MechanicalClassifier::new(&config.mechanical);

    // Index findings by file path and by hunk ID in a single O(F) pass.
    let mut file_findings: HashMap<&Path, Vec<usize>> = HashMap::new();
    let mut hunk_findings: HashMap<&HunkId, Vec<usize>> = HashMap::new();
    for (idx, finding) in findings.iter().enumerate() {
        file_findings
            .entry(finding.path.as_path())
            .or_default()
            .push(idx);
        if let Some(hunk_id) = &finding.hunk_id {
            hunk_findings.entry(hunk_id).or_default().push(idx);
        }
    }

    // Index breaking public-API impact metadata emitted by sidecars.
    let mut breaking_api_files: HashSet<&Path> = HashSet::new();
    let mut breaking_api_hunks: HashSet<&HunkId> = HashSet::new();
    for meta in &analyzer_metadata {
        if meta.breaking || meta.kind == "public_api_impact" {
            if let Some(hunk_id) = &meta.hunk_id {
                breaking_api_hunks.insert(hunk_id);
            } else {
                breaking_api_files.insert(meta.path.as_path());
            }
        }
    }

    // Detect intra-file and cross-file moved/extracted code blocks once across the whole DiffSet.
    let moved = detect_moved_code(diff, ast, &config.mechanical);

    // Index AST files by `file_index` in a single O(F) pass.
    let ast_by_index: HashMap<usize, &AstFileDiff> = ast
        .map(|set| set.files.iter().map(|af| (af.file_index, af)).collect())
        .unwrap_or_default();
    let language_overrides = config.languages.compile_overrides();

    let mut files = Vec::with_capacity(diff.files.len());
    for (file_index, file) in diff.files.iter().enumerate() {
        let ast_file = ast_by_index.get(&file_index).copied();
        let file_finding_indices = file_findings
            .get(file.path.as_path())
            .cloned()
            .unwrap_or_default();
        let file_has_breaking_api = breaking_api_files.contains(file.path.as_path());

        let analysis = classify_file(
            file_index,
            file,
            &diff.files,
            &findings,
            file_finding_indices,
            &hunk_findings,
            ast_file,
            &moved,
            heuristics,
            &language_overrides,
            &mechanical,
            &config.mechanical,
            file_has_breaking_api,
            &breaking_api_hunks,
        );
        files.push(analysis);
    }

    sort_files_by_review_priority(&mut files);
    let budget = compute_review_budget(&files, &findings);

    AnalysisReport {
        source_label: diff.source_label.clone(),
        findings,
        files,
        budget,
        analyzer_metadata,
        analyzer_diagnostics,
        moved_blocks: moved.moved_blocks,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal file classification pass receives pre-indexed findings, AST, and classifiers without allocating a wrapper struct"
)]
fn classify_file(
    file_index: usize,
    file: &FileDiff,
    all_files: &[FileDiff],
    findings: &[Finding],
    file_finding_indices: Vec<usize>,
    hunk_findings: &HashMap<&HunkId, Vec<usize>>,
    ast_file: Option<&AstFileDiff>,
    moved: &MovedCodeAnalysis,
    heuristics: &HeuristicRegistry,
    language_overrides: &crate::config::CompiledLanguageOverrides,
    mechanical: &MechanicalClassifier,
    mechanical_config: &crate::config::MechanicalConfig,
    file_has_breaking_api: bool,
    breaking_api_hunks: &HashSet<&HunkId>,
) -> FileAnalysis {
    let profile = match language_overrides.resolve(&file.path) {
        Some(id) => heuristics.language_by_id(id),
        None => heuristics
            .language_for_path(&file.path)
            .or_else(|| ast_file.and_then(|af| heuristics.language_by_id(af.language_id))),
    };
    let file_is_test = is_test_file(&file.path, profile);
    let file_is_security = is_security_sensitive_file(&file.path);
    let file_mechanical_state = mechanical.prepare_file(file, all_files, heuristics);
    let file_mechanical = file_mechanical_state.file_level();
    let inline_test_ranges = if file_is_test {
        InlineTestRanges::default()
    } else {
        collect_inline_test_ranges(file, profile, ast_file)
    };

    let mut public_api_hunks = if file_is_test {
        HashSet::new()
    } else {
        ast_file.map_or_else(HashSet::new, |af| {
            collect_public_api_hunks(file, af, profile)
        })
    };
    for hunk in &file.hunks {
        if breaking_api_hunks.contains(&hunk.id) {
            public_api_hunks.insert(hunk.id.clone());
        }
    }

    // File-level findings without a specific HunkId promote the entire file and its hunks so
    // `FileAnalysis.lane`, `HunkAnalysis.lane`, `ReviewBudget`, and `review_queue()` stay aligned.
    let mut unanchored_file_flag_reasons =
        collect_unanchored_file_flag_reasons(file_is_security, findings, &file_finding_indices);
    if file_has_breaking_api {
        push_unique(
            &mut unanchored_file_flag_reasons,
            FlagReason::PublicApiChange,
        );
    }

    let hunk_ctx = HunkClassificationContext {
        findings,
        profile,
        file_is_test,
        file_mechanical_state: &file_mechanical_state,
        mechanical_config,
        unanchored_flag_reasons: &unanchored_file_flag_reasons,
        inline_test_ranges: &inline_test_ranges,
        ast_file,
        moved,
        public_api_hunks: &public_api_hunks,
    };

    let mut hunks = Vec::with_capacity(file.hunks.len());
    for (hunk_index, hunk) in file.hunks.iter().enumerate() {
        let finding_indices = hunk_findings.get(&hunk.id).cloned().unwrap_or_default();
        hunks.push(classify_hunk(hunk_index, hunk, finding_indices, &hunk_ctx));
    }

    let (lane, file_flag_reasons, mechanical_reason) = aggregate_file_classification(
        unanchored_file_flag_reasons,
        &hunks,
        file_mechanical,
        file_is_test,
    );

    let max_severity = max_severity_for_indices(findings, &file_finding_indices);

    FileAnalysis {
        file_index,
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        status: file.status,
        lane,
        flag_reasons: file_flag_reasons,
        mechanical_reason,
        finding_indices: file_finding_indices,
        max_severity,
        additions: file.additions(),
        deletions: file.deletions(),
        hunks,
    }
}

fn aggregate_file_classification(
    mut file_flag_reasons: Vec<FlagReason>,
    hunks: &[HunkAnalysis],
    file_mechanical: Option<crate::analysis::MechanicalReason>,
    file_is_test: bool,
) -> (
    ReviewLane,
    Vec<FlagReason>,
    Option<crate::analysis::MechanicalReason>,
) {
    // Aggregate file-level flagging signals. `FlagReason::TestModification` is recorded on
    // test-only files (and test files with substantive/flagged hunks) but does not promote
    // clean tests into `ReviewLane::Flagged`.
    for hunk in hunks {
        for &reason in &hunk.flag_reasons {
            if reason.promotes_to_flagged() {
                push_unique(&mut file_flag_reasons, reason);
            }
        }
    }

    let has_flagged_reason = file_flag_reasons.iter().any(|&r| r.promotes_to_flagged());

    let is_test_only_file = if hunks.is_empty() {
        file_mechanical.is_none() && file_is_test
    } else {
        let mut saw_substantive = false;
        let mut all_substantive_are_tests = true;
        for hunk in hunks {
            if hunk.lane != ReviewLane::Mechanical {
                saw_substantive = true;
                if !hunk.flag_reasons.contains(&FlagReason::TestModification) {
                    all_substantive_are_tests = false;
                    break;
                }
            }
        }
        saw_substantive && all_substantive_are_tests
    };

    if is_test_only_file {
        push_unique(&mut file_flag_reasons, FlagReason::TestModification);
    }

    file_flag_reasons.sort_unstable();

    let lane = if has_flagged_reason {
        ReviewLane::Flagged
    } else if !hunks.is_empty() {
        // Highest-priority lane among hunks (`Flagged < CoreLogic < Mechanical`).
        hunks
            .iter()
            .map(|h| h.lane)
            .min()
            .unwrap_or(ReviewLane::CoreLogic)
    } else if file_mechanical.is_some() {
        ReviewLane::Mechanical
    } else {
        ReviewLane::CoreLogic
    };

    let mechanical_reason = file_mechanical.or_else(|| {
        if !hunks.is_empty() && hunks.iter().all(|h| h.mechanical_reason.is_some()) {
            hunks.iter().filter_map(|h| h.mechanical_reason).min()
        } else {
            None
        }
    });

    (lane, file_flag_reasons, mechanical_reason)
}

fn collect_unanchored_file_flag_reasons(
    file_is_security: bool,
    findings: &[Finding],
    file_finding_indices: &[usize],
) -> Vec<FlagReason> {
    let mut reasons = Vec::new();
    if file_is_security {
        push_unique(&mut reasons, FlagReason::SecurityTouch);
    }
    for &idx in file_finding_indices {
        let Some(finding) = findings.get(idx) else {
            continue;
        };
        if finding.hunk_id.is_some() {
            continue;
        }
        push_unique(&mut reasons, FlagReason::SmellFinding);
        if finding.rule_id == RuleId::SecEnvOrSecret
            || finding.category == Some(RuleCategory::Security)
        {
            push_unique(&mut reasons, FlagReason::SecurityTouch);
        }
        if finding.rule_id == RuleId::ApiVisibilityWidened
            || finding.category == Some(RuleCategory::Contract)
        {
            push_unique(&mut reasons, FlagReason::PublicApiChange);
        }
    }
    reasons
}

struct HunkClassificationContext<'a> {
    findings: &'a [Finding],
    profile: Option<&'a crate::rules::LanguageHeuristics>,
    file_is_test: bool,
    file_mechanical_state: &'a FileMechanicalState,
    mechanical_config: &'a crate::config::MechanicalConfig,
    unanchored_flag_reasons: &'a [FlagReason],
    inline_test_ranges: &'a InlineTestRanges,
    ast_file: Option<&'a AstFileDiff>,
    moved: &'a MovedCodeAnalysis,
    public_api_hunks: &'a HashSet<HunkId>,
}

fn classify_hunk(
    hunk_index: usize,
    hunk: &Hunk,
    finding_indices: Vec<usize>,
    ctx: &HunkClassificationContext<'_>,
) -> HunkAnalysis {
    let max_severity = max_severity_for_indices(ctx.findings, &finding_indices);
    let move_provenance = ctx.moved.provenance_for_hunk(&hunk.id);
    let is_pure_moved_hunk = ctx.moved.is_pure_exact_move_hunk(&hunk.id);
    let mechanical_reason =
        ctx.file_mechanical_state
            .classify_hunk(hunk, ctx.ast_file, is_pure_moved_hunk);

    let mut flag_reasons = ctx.unanchored_flag_reasons.to_vec();
    if !finding_indices.is_empty() {
        push_unique(&mut flag_reasons, FlagReason::SmellFinding);
    }
    for &idx in &finding_indices {
        if let Some(finding) = ctx.findings.get(idx) {
            if finding.rule_id == RuleId::SecEnvOrSecret
                || finding.category == Some(RuleCategory::Security)
            {
                push_unique(&mut flag_reasons, FlagReason::SecurityTouch);
            }
            if finding.rule_id == RuleId::ApiVisibilityWidened
                || finding.category == Some(RuleCategory::Contract)
            {
                push_unique(&mut flag_reasons, FlagReason::PublicApiChange);
            }
        }
    }

    // Substantive (non-mechanical) public API changes promote to Flagged; substantive clean test
    // changes record `FlagReason::TestModification` so they route into `ReviewGroup::Tests`
    // (with `ReviewLane::CoreLogic`) without auto-promoting into `Flagged`.
    // Purely mechanical hunks (e.g., formatting-only, import-only, or generated snapshots) stay
    // Mechanical unless overridden by an active smell finding or security touch.
    if mechanical_reason.is_none() {
        if ctx.file_is_test || hunk_is_inline_test_only(hunk, ctx.profile, ctx.inline_test_ranges) {
            push_unique(&mut flag_reasons, FlagReason::TestModification);
        }
        if ctx.public_api_hunks.contains(&hunk.id) {
            push_unique(&mut flag_reasons, FlagReason::PublicApiChange);
        }
    }

    flag_reasons.sort_unstable();
    let has_flagged_reason = flag_reasons.iter().any(|&r| r.promotes_to_flagged());
    let lane = if has_flagged_reason {
        ReviewLane::Flagged
    } else if mechanical_reason.is_some() {
        ReviewLane::Mechanical
    } else {
        ReviewLane::CoreLogic
    };

    let grouping = extract_hunk_grouping_metadata(hunk_index, ctx.ast_file, ctx.mechanical_config);

    HunkAnalysis {
        hunk_index,
        hunk_id: hunk.id.clone(),
        lane,
        flag_reasons,
        mechanical_reason,
        finding_indices,
        max_severity,
        additions: hunk.additions(),
        deletions: hunk.deletions(),
        grouped_with_hunk_index: grouping.grouped_with_hunk_index,
        grouped_member_hunk_indices: grouping.grouped_member_hunk_indices,
        group_enclosing_kind: grouping.group_enclosing_kind,
        slider_shifts: grouping.slider_shifts,
        reindented_blocks: grouping.reindented_blocks,
        move_provenance,
    }
}

#[derive(Default)]
struct HunkGroupingMetadata {
    grouped_with_hunk_index: Option<usize>,
    grouped_member_hunk_indices: Vec<usize>,
    group_enclosing_kind: Option<String>,
    slider_shifts: Vec<HunkSliderShift>,
    reindented_blocks: Vec<ReindentedBlock>,
}

fn extract_hunk_grouping_metadata(
    hunk_index: usize,
    ast_file: Option<&AstFileDiff>,
    mechanical_config: &crate::config::MechanicalConfig,
) -> HunkGroupingMetadata {
    let Some(grouping) = ast_file.map(|af| &af.hunk_grouping) else {
        return HunkGroupingMetadata::default();
    };

    let (grouped_with_hunk_index, grouped_member_hunk_indices, group_enclosing_kind) =
        if mechanical_config.group_delimiter_hunks {
            if let Some(group) = grouping.primary_for_member(hunk_index) {
                (
                    Some(group.primary_hunk_index),
                    Vec::new(),
                    Some(group.enclosing_node_kind.to_owned()),
                )
            } else if let Some(group) = grouping.group_for_primary(hunk_index) {
                (
                    None,
                    group.member_hunk_indices.clone(),
                    Some(group.enclosing_node_kind.to_owned()),
                )
            } else {
                (None, Vec::new(), None)
            }
        } else {
            (None, Vec::new(), None)
        };

    let Some(hunk_info) = grouping.hunks.get(hunk_index) else {
        return HunkGroupingMetadata {
            grouped_with_hunk_index,
            grouped_member_hunk_indices,
            group_enclosing_kind,
            slider_shifts: Vec::new(),
            reindented_blocks: Vec::new(),
        };
    };

    let slider_shifts =
        if mechanical_config.group_delimiter_hunks || mechanical_config.collapse_reindented_lines {
            hunk_info
                .slider_shifts
                .iter()
                .map(|s| HunkSliderShift {
                    original_start: s.original_start,
                    original_end: s.original_end,
                    delta: s.delta,
                })
                .collect()
        } else {
            Vec::new()
        };

    let reindented_blocks = if mechanical_config.collapse_reindented_lines {
        hunk_info
            .reindented_blocks
            .iter()
            .map(|b| ReindentedBlock {
                lines: b
                    .lines
                    .iter()
                    .map(|p| ReindentedLinePair {
                        removed_line_index: p.removed_line_index,
                        added_line_index: p.added_line_index,
                        old_line_no: p.old_line_no,
                        new_line_no: p.new_line_no,
                    })
                    .collect(),
                old_line_span: b.old_line_span,
                new_line_span: b.new_line_span,
            })
            .collect()
    } else {
        Vec::new()
    };

    HunkGroupingMetadata {
        grouped_with_hunk_index,
        grouped_member_hunk_indices,
        group_enclosing_kind,
        slider_shifts,
        reindented_blocks,
    }
}

/// Returns the set of [`HunkId`]s in `file` that introduce, remove, widen/narrow, or alter
/// the signature/header of a public API symbol (excluding test scopes and body-only edits).
fn collect_public_api_hunks(
    file: &FileDiff,
    ast_file: &AstFileDiff,
    profile: Option<&crate::rules::LanguageHeuristics>,
) -> HashSet<HunkId> {
    let mut flagged = HashSet::new();
    let after_syms = &ast_file.after.symbol_visibilities;

    let Some(before) = &ast_file.before else {
        // Newly added production file: any newly introduced public symbol marks its overlapping hunks.
        for sym in after_syms {
            if sym.visibility == VisibilityLevel::Public && !sym.in_test_scope && !sym.has_errors {
                ast_file
                    .hunks
                    .collect_hunks_overlapping_added(sym.header_span, &mut flagged);
            }
        }
        return flagged;
    };

    let before_syms = &before.symbol_visibilities;
    let pairs = match_symbols(ast_file, before_syms, after_syms);
    let mut matched_before = vec![false; before_syms.len()];
    let mut matched_after = vec![false; after_syms.len()];

    for (b_idx, a_idx) in pairs {
        matched_before[b_idx] = true;
        matched_after[a_idx] = true;

        let before_sym = &before_syms[b_idx];
        let after_sym = &after_syms[a_idx];
        if before_sym.has_errors
            || after_sym.has_errors
            || (before_sym.in_test_scope && after_sym.in_test_scope)
        {
            continue;
        }

        let involves_public = before_sym.visibility == VisibilityLevel::Public
            || after_sym.visibility == VisibilityLevel::Public;
        if !involves_public {
            continue;
        }

        let visibility_changed = before_sym.visibility != after_sym.visibility;
        let header_modified = ast_file.hunks.overlaps_added(after_sym.header_span)
            || ast_file.hunks.overlaps_removed(before_sym.header_span);

        if visibility_changed || header_modified {
            ast_file
                .hunks
                .collect_hunks_overlapping_added(after_sym.header_span, &mut flagged);
            ast_file
                .hunks
                .collect_hunks_overlapping_removed(before_sym.header_span, &mut flagged);
            if visibility_changed && !header_modified {
                // Separate-statement visibility change (e.g., TypeScript `export { foo };` in
                // another hunk): anchor to the export hunk first so a simultaneous body edit
                // on `foo` does not steal the flag from the export statement.
                let matched_export =
                    mark_hunks_exporting_symbol(file, &after_sym.name, profile, &mut flagged);
                if !matched_export {
                    if let Some(id) = ast_file
                        .hunks
                        .hunk_for_change(Some(before_sym.span), after_sym.span)
                    {
                        flagged.insert(id);
                    }
                }
            }
        }
    }

    for (idx, sym) in after_syms.iter().enumerate() {
        if !matched_after[idx]
            && sym.visibility == VisibilityLevel::Public
            && !sym.in_test_scope
            && !sym.has_errors
        {
            ast_file
                .hunks
                .collect_hunks_overlapping_added(sym.header_span, &mut flagged);
        }
    }

    for (idx, sym) in before_syms.iter().enumerate() {
        if !matched_before[idx]
            && sym.visibility == VisibilityLevel::Public
            && !sym.in_test_scope
            && !sym.has_errors
        {
            ast_file
                .hunks
                .collect_hunks_overlapping_removed(sym.header_span, &mut flagged);
        }
    }

    flagged
}

fn mark_hunks_exporting_symbol(
    file: &FileDiff,
    symbol_name: &str,
    profile: Option<&crate::rules::LanguageHeuristics>,
    out: &mut HashSet<HunkId>,
) -> bool {
    let quote_mode = single_quote_mode(profile);
    let mut fallback_hunks = Vec::new();
    let mut matched_export_hunk = false;

    for hunk in &file.hunks {
        let mut saw_export_keyword = false;
        let mut saw_symbol_in_code = false;

        for line in &hunk.lines {
            if line.kind == DiffLineKind::Context {
                continue;
            }
            let code = split_line_code_and_comments(&line.content, quote_mode).code;
            if contains_word(code.as_ref(), "export") || contains_word(code.as_ref(), "pub") {
                saw_export_keyword = true;
            }
            if contains_word(code.as_ref(), symbol_name) {
                saw_symbol_in_code = true;
            }
        }

        if saw_symbol_in_code && saw_export_keyword {
            out.insert(hunk.id.clone());
            matched_export_hunk = true;
        } else if saw_symbol_in_code {
            fallback_hunks.push(hunk.id.clone());
        }
    }

    if matched_export_hunk {
        return true;
    }

    if !fallback_hunks.is_empty() {
        for id in fallback_hunks {
            out.insert(id);
        }
        return true;
    }

    false
}

#[derive(Default)]
struct InlineTestRanges {
    before: Vec<(u32, u32)>,
    after: Vec<(u32, u32)>,
    has_before_source: bool,
    has_after_source: bool,
}

fn collect_inline_test_ranges(
    file: &FileDiff,
    profile: Option<&crate::rules::LanguageHeuristics>,
    ast_file: Option<&AstFileDiff>,
) -> InlineTestRanges {
    let before_src = file.before_content_utf8();
    let after_src = file.after_content_utf8();

    let mut before = before_src
        .map(|src| rust_cfg_test_ranges(src, profile))
        .unwrap_or_default();
    let mut after = after_src
        .map(|src| rust_cfg_test_ranges(src, profile))
        .unwrap_or_default();

    if let Some(af) = ast_file {
        if let Some(before_ast) = &af.before {
            let before_lines: Option<Vec<&str>> = before_src.map(|s| s.lines().collect());
            for tf in &before_ast.test_functions {
                before.push(expand_test_fn_span_with_attributes(
                    tf.span.start_line,
                    tf.span.end_line,
                    before_lines.as_deref(),
                ));
            }
        }
        let after_lines: Option<Vec<&str>> = after_src.map(|s| s.lines().collect());
        for tf in &af.after.test_functions {
            after.push(expand_test_fn_span_with_attributes(
                tf.span.start_line,
                tf.span.end_line,
                after_lines.as_deref(),
            ));
        }
    }

    InlineTestRanges {
        before,
        after,
        has_before_source: before_src.is_some(),
        has_after_source: after_src.is_some(),
    }
}

/// Extends an AST `@test_fn` line span upward across directly attached test attributes or
/// decorators (such as Rust `#[test]`, Python `@pytest.mark...`, Java/Kotlin `@Test`, or
/// C# `[Fact]`) so adding or editing a standalone inline test function covers its attribute lines.
fn expand_test_fn_span_with_attributes(
    start_line: u32,
    end_line: u32,
    lines: Option<&[&str]>,
) -> (u32, u32) {
    let Some(lines) = lines else {
        return (start_line, end_line);
    };
    let mut start = start_line;
    while start > 1 {
        let Some(prev) = lines.get(usize::try_from(start - 2).unwrap_or(usize::MAX)) else {
            break;
        };
        let trimmed = prev.trim();
        let is_attr_or_decorator = trimmed.starts_with("#[")
            || trimmed.starts_with('@')
            || (trimmed.starts_with('[') && trimmed.ends_with(']'));
        if is_attr_or_decorator {
            start -= 1;
        } else {
            break;
        }
    }
    (start, end_line)
}

fn line_in_ranges(line_no: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .iter()
        .any(|&(start, end)| line_no >= start && line_no <= end)
}

/// Returns `true` when `hunk` contains at least one non-blank changed line and every non-blank
/// changed line lies inside an inline test scope (such as a Rust `#[cfg(test)] mod ...` block or
/// an AST `@test_fn` function). Mixed hunks that touch both production code and inline tests
/// return `false` so production edits never route into `ReviewGroup::Tests`.
fn hunk_is_inline_test_only(
    hunk: &Hunk,
    profile: Option<&crate::rules::LanguageHeuristics>,
    ranges: &InlineTestRanges,
) -> bool {
    let mut saw_non_blank_change = false;
    let mut saw_after_cfg_test = false;
    let mut saw_before_cfg_test = false;
    let header_is_rust_tests = hunk_header_looks_like_rust_tests(profile, hunk);

    for (idx, line) in hunk.lines.iter().enumerate() {
        if line.kind != DiffLineKind::Removed && hunk_line_starts_cfg_test_mod(profile, hunk, idx) {
            saw_after_cfg_test = true;
        }
        if line.kind != DiffLineKind::Added
            && hunk_removed_line_starts_cfg_test_mod(profile, hunk, idx)
        {
            saw_before_cfg_test = true;
        }

        if line.kind == DiffLineKind::Context || line.content.trim().is_empty() {
            continue;
        }

        saw_non_blank_change = true;
        let in_test = match line.kind {
            DiffLineKind::Added => {
                if line
                    .new_line_no
                    .is_some_and(|ln| line_in_ranges(ln, &ranges.after))
                {
                    true
                } else if !ranges.has_after_source {
                    is_rust_test_line(profile, hunk, None, line.new_line_no, saw_after_cfg_test)
                } else {
                    false
                }
            }
            DiffLineKind::Removed => {
                if line
                    .old_line_no
                    .is_some_and(|ln| line_in_ranges(ln, &ranges.before))
                {
                    true
                } else if !ranges.has_before_source {
                    header_is_rust_tests || saw_before_cfg_test
                } else {
                    false
                }
            }
            DiffLineKind::Context => true,
        };

        if !in_test {
            return false;
        }
    }

    saw_non_blank_change
}

/// Returns `true` when `path` is a sensitive environment, private key, or credential file.
#[must_use]
fn is_security_sensitive_file(path: &Path) -> bool {
    const SENSITIVE_FILENAMES: &[&str] = &[
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_dsa",
        ".npmrc",
        ".pypirc",
        ".netrc",
        ".htpasswd",
        "secrets.yml",
        "secrets.yaml",
        "secrets.json",
        "secrets.toml",
        "credentials.json",
        "service-account.json",
        "master.key",
    ];
    const SENSITIVE_EXTENSIONS: &[&str] =
        &["pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "p8"];

    if is_sensitive_env_file(path) {
        return true;
    }

    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if SENSITIVE_FILENAMES.contains(&lower.as_str()) {
            return true;
        }
    }

    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| SENSITIVE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn max_severity_for_indices(findings: &[Finding], indices: &[usize]) -> Option<RuleSeverity> {
    indices
        .iter()
        .filter_map(|&idx| findings.get(idx).map(|f| f.severity))
        .max()
}

fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Orders files across groups (`Flagged` -> `CoreLogic` -> `Tests` -> `Mechanical`), and within
/// each group:
/// - `Flagged`: highest finding severity desc -> highest-priority flagging reason -> finding count desc -> module proximity
/// - `CoreLogic` & `Tests`: module/directory proximity (directory segments, module entrypoints first, stem, filename)
/// - `Mechanical`: grouped by [`MechanicalReason`], then module/directory proximity
fn sort_files_by_review_priority(files: &mut Vec<FileAnalysis>) {
    let mut keyed: Vec<(FileAnalysis, ReviewGroup, ModuleProximityKey)> = files
        .drain(..)
        .map(|file| {
            let group = file.review_group();
            let key = module_proximity_key(&file.path);
            (file, group, key)
        })
        .collect();

    keyed.sort_by(|(a, a_group, a_key), (b, b_group, b_key)| {
        a_group.cmp(b_group).then_with(|| match a_group {
            ReviewGroup::Flagged => {
                let a_reason = a.flag_reasons.iter().find(|r| r.promotes_to_flagged());
                let b_reason = b.flag_reasons.iter().find(|r| r.promotes_to_flagged());
                Reverse(a.max_severity)
                    .cmp(&Reverse(b.max_severity))
                    .then_with(|| a_reason.cmp(&b_reason))
                    .then_with(|| {
                        Reverse(a.finding_indices.len()).cmp(&Reverse(b.finding_indices.len()))
                    })
                    .then_with(|| a_key.cmp(b_key))
            }
            ReviewGroup::CoreLogic | ReviewGroup::Tests => a_key.cmp(b_key),
            ReviewGroup::Mechanical => a
                .mechanical_reason
                .cmp(&b.mechanical_reason)
                .then_with(|| a_key.cmp(b_key)),
        })
    });

    files.extend(keyed.into_iter().map(|(file, _, _)| file));
}

/// Deterministic sort key grouping files cleanly by module/directory proximity, placing
/// module entrypoints (`mod.rs`, `lib.rs`, `index.ts`, `__init__.py`, etc.) first within
/// their directory and keeping sibling files with shared primary stems adjacent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ModuleProximityKey {
    dir_segments: Vec<String>,
    is_not_entrypoint: bool,
    primary_stem: String,
    file_name: String,
    full_path: String,
}

fn module_proximity_key(path: &Path) -> ModuleProximityKey {
    let dir_segments: Vec<String> = path
        .parent()
        .map(|parent| {
            parent
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
                .filter(|seg| !seg.is_empty() && seg != ".")
                .collect()
        })
        .unwrap_or_default();

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let is_entrypoint = matches!(
        file_name.as_str(),
        "mod.rs"
            | "lib.rs"
            | "main.rs"
            | "index.ts"
            | "index.tsx"
            | "index.js"
            | "index.jsx"
            | "__init__.py"
            | "program.cs"
            | "doc.go"
    );

    let primary_stem = file_name
        .split('.')
        .next()
        .unwrap_or(file_name.as_str())
        .to_owned();

    ModuleProximityKey {
        dir_segments,
        is_not_entrypoint: !is_entrypoint,
        primary_stem,
        file_name,
        full_path: path.to_string_lossy().replace('\\', "/"),
    }
}

fn compute_review_budget(files: &[FileAnalysis], findings: &[Finding]) -> ReviewBudget {
    let total_files = files.len();
    let mut flagged_files = 0usize;
    let mut core_logic_files = 0usize;
    let mut mechanical_files = 0usize;

    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    let mut flagged_loc = 0usize;
    let mut core_logic_loc = 0usize;
    let mut mechanical_loc = 0usize;

    let mut flagged_hunks = 0usize;
    let mut core_logic_hunks = 0usize;
    let mut mechanical_hunks = 0usize;

    for file in files {
        match file.lane {
            ReviewLane::Flagged => flagged_files += 1,
            ReviewLane::CoreLogic => core_logic_files += 1,
            ReviewLane::Mechanical => mechanical_files += 1,
        }

        lines_added += file.additions;
        lines_removed += file.deletions;

        for hunk in &file.hunks {
            let hunk_loc = hunk.additions + hunk.deletions;
            match hunk.lane {
                ReviewLane::Flagged => {
                    flagged_hunks += 1;
                    flagged_loc += hunk_loc;
                }
                ReviewLane::CoreLogic => {
                    core_logic_hunks += 1;
                    core_logic_loc += hunk_loc;
                }
                ReviewLane::Mechanical => {
                    mechanical_hunks += 1;
                    mechanical_loc += hunk_loc;
                }
            }
        }
    }

    let total_loc_delta = lines_added + lines_removed;
    let total_hunks = flagged_hunks + core_logic_hunks + mechanical_hunks;
    let reviewable_hunks = flagged_hunks + core_logic_hunks;

    let (flagged_pct, core_logic_pct, mechanical_pct) = if total_loc_delta > 0 {
        (
            percentage(flagged_loc, total_loc_delta),
            percentage(core_logic_loc, total_loc_delta),
            percentage(mechanical_loc, total_loc_delta),
        )
    } else if total_hunks > 0 {
        (
            percentage(flagged_hunks, total_hunks),
            percentage(core_logic_hunks, total_hunks),
            percentage(mechanical_hunks, total_hunks),
        )
    } else if total_files > 0 {
        (
            percentage(flagged_files, total_files),
            percentage(core_logic_files, total_files),
            percentage(mechanical_files, total_files),
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    let mut error_findings = 0usize;
    let mut warn_findings = 0usize;
    let mut info_findings = 0usize;
    for finding in findings {
        match finding.severity {
            RuleSeverity::Error => error_findings += 1,
            RuleSeverity::Warn => warn_findings += 1,
            RuleSeverity::Info => info_findings += 1,
            RuleSeverity::Off => {}
        }
    }

    ReviewBudget {
        total_files,
        flagged_files,
        core_logic_files,
        mechanical_files,
        lines_added,
        lines_removed,
        total_loc_delta,
        flagged_loc,
        core_logic_loc,
        mechanical_loc,
        total_hunks,
        flagged_hunks,
        core_logic_hunks,
        mechanical_hunks,
        reviewable_hunks,
        mechanical_pct,
        core_logic_pct,
        flagged_pct,
        total_findings: findings.len(),
        error_findings,
        warn_findings,
        info_findings,
    }
}

fn percentage(part: usize, total: usize) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let num = f64::from(u32::try_from(part).unwrap_or(u32::MAX));
    let den = f64::from(u32::try_from(total).unwrap_or(u32::MAX));
    (num / den) * 100.0
}
