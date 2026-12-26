//! On-demand diff context expansion powered by `diffvet-langs` Tree-sitter enclosing-symbol lookup.
//!
//! Pressing `e` on a hunk progressively expands:
//! 1. Innermost enclosing Tree-sitter function/method scope (if it reveals lines outside the hunk),
//! 2. Outer enclosing Tree-sitter class/struct/impl/type scope (if wider),
//! 3. Additional surrounding source lines (`±10` lines per step),
//! 4. Collapses back to the original hunk once the full available surrounding range is visible.

use diffvet_core::{CompiledLanguageOverrides, FileDiff, FileStatus, Hunk, LanguagesConfig};
use diffvet_langs::{EnclosingSymbol, LanguageRegistry, SymbolKind};

/// Number of surrounding lines added per manual expansion step when outside/beyond AST scopes.
pub const SURROUNDING_CONTEXT_STEP: u32 = 10;

/// Single materialized source line expanded before or after a diff hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedContextLine {
    /// 1-based line number in the old file, when applicable.
    pub old_line_no: Option<u32>,
    /// 1-based line number in the new file, when applicable.
    pub new_line_no: Option<u32>,
    /// Raw source line text without trailing newline.
    pub content: String,
}

/// Internal progression stage for repeated `e` presses on a hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpansionStage {
    Symbol(usize),
    SurroundingLines,
}

/// Active expanded context attached to a single hunk in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkContextExpansion {
    /// 1-based inclusive line range shown before the hunk on the active file side.
    pub before_range: Option<(u32, u32)>,
    /// 1-based inclusive line range shown after the hunk on the active file side.
    pub after_range: Option<(u32, u32)>,
    /// Human-readable description of the active expansion (e.g., `"fn verify (L1-L24)"`).
    pub label: String,
    /// Materialized lines rendered before the hunk's original lines.
    pub before_lines: Vec<ExpandedContextLine>,
    /// Materialized lines rendered after the hunk's original lines.
    pub after_lines: Vec<ExpandedContextLine>,
    stage: ExpansionStage,
}

/// Outcome of requesting the next on-demand context expansion step for a hunk.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextExpansionOutcome {
    /// Expanded (or stepped wider) to the returned [`HunkContextExpansion`].
    Expanded(HunkContextExpansion),
    /// Collapsed previously expanded context back to the original hunk bounds.
    Collapsed,
    /// Full file contents were not attached to the [`FileDiff`] (e.g., binary or raw patch).
    Unavailable,
    /// All available surrounding lines around the hunk are already visible.
    AlreadyFull,
}

/// Computes the next progressive context expansion state for `file_diff.hunks[hunk_index]`.
///
/// Uses `anchor_line` (1-based line number under the cursor, if any) to resolve enclosing
/// Tree-sitter function/type scopes via [`LanguageRegistry::shared_defaults`], falling back
/// cleanly to `±10` surrounding source lines for unsupported languages or top-level edits.
#[must_use]
pub fn next_hunk_context_expansion(
    file_diff: &FileDiff,
    hunk_index: usize,
    anchor_line: Option<u32>,
    current: Option<&HunkContextExpansion>,
) -> ContextExpansionOutcome {
    next_hunk_context_expansion_with_languages(
        file_diff,
        hunk_index,
        anchor_line,
        current,
        &LanguagesConfig::default(),
    )
}

/// Computes the next progressive context expansion state for `file_diff.hunks[hunk_index]`,
/// honoring configured `[languages.overrides]` glob mappings and `#!` shebang detection.
#[must_use]
pub fn next_hunk_context_expansion_with_languages(
    file_diff: &FileDiff,
    hunk_index: usize,
    anchor_line: Option<u32>,
    current: Option<&HunkContextExpansion>,
    languages: &LanguagesConfig,
) -> ContextExpansionOutcome {
    let compiled = languages.compile_overrides();
    next_hunk_context_expansion_with_compiled_overrides(
        file_diff,
        hunk_index,
        anchor_line,
        current,
        &compiled,
    )
}

/// Computes the next progressive context expansion state for `file_diff.hunks[hunk_index]`,
/// honoring a precompiled [`CompiledLanguageOverrides`] matcher and `#!` shebang detection.
#[must_use]
pub fn next_hunk_context_expansion_with_compiled_overrides(
    file_diff: &FileDiff,
    hunk_index: usize,
    anchor_line: Option<u32>,
    current: Option<&HunkContextExpansion>,
    overrides: &CompiledLanguageOverrides,
) -> ContextExpansionOutcome {
    if file_diff.status == FileStatus::Binary {
        return ContextExpansionOutcome::Unavailable;
    }
    let Some(hunk) = file_diff.hunks.get(hunk_index) else {
        return ContextExpansionOutcome::Unavailable;
    };

    let use_before_side = file_diff.status == FileStatus::Deleted;
    let source_cow = if use_before_side {
        file_diff.before_content()
    } else {
        file_diff.after_content()
    };
    let Some(source) = source_cow.as_deref() else {
        return ContextExpansionOutcome::Unavailable;
    };

    let source_lines: Vec<&str> = split_source_lines(source);
    let total_lines = u32::try_from(source_lines.len()).unwrap_or(u32::MAX);
    if total_lines == 0 {
        return ContextExpansionOutcome::Unavailable;
    }

    let bounds = compute_hunk_bounds(file_diff, hunk_index, total_lines, use_before_side);
    if bounds.min_allowed >= bounds.hunk_start && bounds.max_allowed <= bounds.hunk_end {
        return if current.is_some() {
            ContextExpansionOutcome::Collapsed
        } else {
            ContextExpansionOutcome::AlreadyFull
        };
    }

    let (cur_start, cur_end) = match current {
        Some(exp) => (
            exp.before_range.map_or(bounds.hunk_start, |(s, _)| s),
            exp.after_range.map_or(bounds.hunk_end, |(_, e)| e),
        ),
        None => (bounds.hunk_start, bounds.hunk_end),
    };

    let target_line = anchor_line
        .filter(|&line| line >= 1 && line <= total_lines)
        .unwrap_or_else(|| default_anchor_line(hunk, total_lines, use_before_side));

    let symbol_scopes =
        collect_expanding_symbol_scopes(file_diff, source, target_line, bounds, overrides);

    advance_expansion_stage(
        &source_lines,
        file_diff,
        hunk,
        bounds,
        &symbol_scopes,
        current.map(|c| c.stage),
        cur_start,
        cur_end,
        use_before_side,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure expansion stage transition helper separates bounds prep from stage progression"
)]
fn advance_expansion_stage(
    source_lines: &[&str],
    file_diff: &FileDiff,
    hunk: &Hunk,
    bounds: HunkBounds,
    symbol_scopes: &[CandidateScope],
    stage: Option<ExpansionStage>,
    cur_start: u32,
    cur_end: u32,
    use_before_side: bool,
) -> ContextExpansionOutcome {
    match stage {
        None => {
            if let Some(first) = symbol_scopes.first() {
                return ContextExpansionOutcome::Expanded(materialize_expansion(
                    source_lines,
                    file_diff,
                    hunk,
                    bounds,
                    first.before_range,
                    first.after_range,
                    first.label.clone(),
                    ExpansionStage::Symbol(0),
                    use_before_side,
                ));
            }
            expand_by_surrounding_lines(
                source_lines,
                file_diff,
                hunk,
                bounds,
                cur_start,
                cur_end,
                use_before_side,
            )
        }
        Some(ExpansionStage::Symbol(idx)) => {
            for (next_idx, scope) in symbol_scopes.iter().enumerate().skip(idx + 1) {
                let next_start = scope.before_range.map_or(bounds.hunk_start, |(s, _)| s);
                let next_end = scope.after_range.map_or(bounds.hunk_end, |(_, e)| e);
                if next_start < cur_start || next_end > cur_end {
                    return ContextExpansionOutcome::Expanded(materialize_expansion(
                        source_lines,
                        file_diff,
                        hunk,
                        bounds,
                        scope.before_range,
                        scope.after_range,
                        scope.label.clone(),
                        ExpansionStage::Symbol(next_idx),
                        use_before_side,
                    ));
                }
            }
            if cur_start <= bounds.min_allowed && cur_end >= bounds.max_allowed {
                ContextExpansionOutcome::Collapsed
            } else {
                expand_by_surrounding_lines(
                    source_lines,
                    file_diff,
                    hunk,
                    bounds,
                    cur_start,
                    cur_end,
                    use_before_side,
                )
            }
        }
        Some(ExpansionStage::SurroundingLines) => {
            if cur_start <= bounds.min_allowed && cur_end >= bounds.max_allowed {
                ContextExpansionOutcome::Collapsed
            } else {
                expand_by_surrounding_lines(
                    source_lines,
                    file_diff,
                    hunk,
                    bounds,
                    cur_start,
                    cur_end,
                    use_before_side,
                )
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HunkBounds {
    /// First 1-based line currently shown inside the hunk (may exceed `hunk_end` for pure deletions).
    hunk_start: u32,
    /// Last 1-based line currently shown inside the hunk (`0` when pure deletion at top of file).
    hunk_end: u32,
    /// Earliest 1-based line allowed to be expanded before this hunk (after previous hunk).
    min_allowed: u32,
    /// Latest 1-based line allowed to be expanded after this hunk (before next hunk).
    max_allowed: u32,
}

#[derive(Debug, Clone)]
struct CandidateScope {
    before_range: Option<(u32, u32)>,
    after_range: Option<(u32, u32)>,
    label: String,
}

fn compute_hunk_bounds(
    file_diff: &FileDiff,
    hunk_index: usize,
    total_lines: u32,
    use_before_side: bool,
) -> HunkBounds {
    let hunk = &file_diff.hunks[hunk_index];
    let (hunk_start, hunk_end) = hunk_side_span(hunk, use_before_side);

    let prev_end = if hunk_index > 0 {
        let (_, prev_max) = hunk_side_span(&file_diff.hunks[hunk_index - 1], use_before_side);
        prev_max
    } else {
        0
    };
    let next_start = if hunk_index + 1 < file_diff.hunks.len() {
        let (next_min, _) = hunk_side_span(&file_diff.hunks[hunk_index + 1], use_before_side);
        next_min
    } else {
        total_lines.saturating_add(1)
    };

    let min_allowed = prev_end.saturating_add(1).min(total_lines);
    let max_allowed = next_start.saturating_sub(1).min(total_lines);

    HunkBounds {
        hunk_start,
        hunk_end,
        min_allowed,
        max_allowed,
    }
}

fn hunk_side_span(hunk: &Hunk, use_before_side: bool) -> (u32, u32) {
    let mut min_line: Option<u32> = None;
    let mut max_line: Option<u32> = None;

    for line in &hunk.lines {
        let no = if use_before_side {
            line.old_line_no
        } else {
            line.new_line_no
        };
        if let Some(n) = no {
            min_line = Some(min_line.map_or(n, |cur| cur.min(n)));
            max_line = Some(max_line.map_or(n, |cur| cur.max(n)));
        }
    }

    if let (Some(start), Some(end)) = (min_line, max_line) {
        (start, end)
    } else {
        // Pure deletion (on after-side) or pure addition (on before-side).
        let anchor = if use_before_side {
            hunk.old_start
        } else {
            hunk.new_start
        };
        (anchor.saturating_add(1), anchor)
    }
}

fn default_anchor_line(hunk: &Hunk, total_lines: u32, use_before_side: bool) -> u32 {
    // Prefer the first changed line (`Added` or `Removed`) so pressing `e` on a hunk header
    // resolves the enclosing function of the edit rather than a leading outside context line.
    for line in &hunk.lines {
        if line.kind == diffvet_core::DiffLineKind::Context {
            continue;
        }
        let candidate = if use_before_side {
            line.old_line_no
        } else {
            line.new_line_no
        };
        if let Some(no) = candidate {
            return no.clamp(1, total_lines);
        }
    }
    for line in &hunk.lines {
        let candidate = if use_before_side {
            line.old_line_no
        } else {
            line.new_line_no
        };
        if let Some(no) = candidate {
            return no.clamp(1, total_lines);
        }
    }
    let fallback = if use_before_side {
        hunk.old_start
    } else {
        hunk.new_start
    };
    fallback.clamp(1, total_lines)
}

fn collect_expanding_symbol_scopes(
    file_diff: &FileDiff,
    source: &str,
    target_line: u32,
    bounds: HunkBounds,
    overrides: &CompiledLanguageOverrides,
) -> Vec<CandidateScope> {
    let Ok(registry) = LanguageRegistry::shared_defaults() else {
        return Vec::new();
    };
    let symbols = if let Some(lang_id) = overrides.resolve(&file_diff.path) {
        let Ok(parsed) = registry.parse_with_id_for_path(lang_id, &file_diff.path, source) else {
            return Vec::new();
        };
        parsed.enclosing_symbols(target_line)
    } else {
        let Ok(symbols) = registry.enclosing_symbols_for_path(&file_diff.path, source, target_line)
        else {
            return Vec::new();
        };
        symbols
    };

    let mut scopes: Vec<CandidateScope> = Vec::new();
    for sym in symbols {
        let clamped_start = sym.span.start_line.max(bounds.min_allowed);
        let clamped_end = sym.span.end_line.min(bounds.max_allowed);

        let before_range = if clamped_start < bounds.hunk_start {
            let before_end = bounds.hunk_start.saturating_sub(1);
            (clamped_start <= before_end).then_some((clamped_start, before_end))
        } else {
            None
        };

        let after_range = if clamped_end > bounds.hunk_end {
            let after_start = bounds.hunk_end.saturating_add(1);
            (after_start <= clamped_end).then_some((after_start, clamped_end))
        } else {
            None
        };

        if before_range.is_none() && after_range.is_none() {
            continue;
        }

        if scopes.iter().any(|existing| {
            existing.before_range == before_range && existing.after_range == after_range
        }) {
            continue;
        }

        scopes.push(CandidateScope {
            before_range,
            after_range,
            label: format_symbol_scope_label(&sym),
        });
    }

    scopes
}

fn format_symbol_scope_label(sym: &EnclosingSymbol) -> String {
    let kind_prefix = match sym.kind {
        SymbolKind::Function => "fn",
        SymbolKind::Type => "type",
        _ => "symbol",
    };
    match &sym.name {
        Some(name) => format!(
            "{kind_prefix} {name} (L{}-L{})",
            sym.span.start_line, sym.span.end_line
        ),
        None => format!(
            "{} (L{}-L{})",
            sym.node_kind, sym.span.start_line, sym.span.end_line
        ),
    }
}

fn expand_by_surrounding_lines(
    source_lines: &[&str],
    file_diff: &FileDiff,
    hunk: &Hunk,
    bounds: HunkBounds,
    cur_start: u32,
    cur_end: u32,
    use_before_side: bool,
) -> ContextExpansionOutcome {
    let target_start = cur_start
        .saturating_sub(SURROUNDING_CONTEXT_STEP)
        .max(bounds.min_allowed);
    let target_end = cur_end
        .saturating_add(SURROUNDING_CONTEXT_STEP)
        .min(bounds.max_allowed);

    let before_range = if target_start < bounds.hunk_start {
        let before_end = bounds.hunk_start.saturating_sub(1);
        (target_start <= before_end).then_some((target_start, before_end))
    } else {
        None
    };

    let after_range = if target_end > bounds.hunk_end {
        let after_start = bounds.hunk_end.saturating_add(1);
        (after_start <= target_end).then_some((after_start, target_end))
    } else {
        None
    };

    if before_range.is_none() && after_range.is_none() {
        return ContextExpansionOutcome::AlreadyFull;
    }

    let added_before = before_range.map_or(0, |(s, e)| e.saturating_sub(s).saturating_add(1));
    let added_after = after_range.map_or(0, |(s, e)| e.saturating_sub(s).saturating_add(1));
    let label = format!("+{added_before}/+{added_after} context lines");

    ContextExpansionOutcome::Expanded(materialize_expansion(
        source_lines,
        file_diff,
        hunk,
        bounds,
        before_range,
        after_range,
        label,
        ExpansionStage::SurroundingLines,
        use_before_side,
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure helper materializing before/after context lines from already-validated bounds"
)]
fn materialize_expansion(
    source_lines: &[&str],
    file_diff: &FileDiff,
    hunk: &Hunk,
    bounds: HunkBounds,
    before_range: Option<(u32, u32)>,
    after_range: Option<(u32, u32)>,
    label: String,
    stage: ExpansionStage,
    use_before_side: bool,
) -> HunkContextExpansion {
    let before_lines = before_range.map_or_else(Vec::new, |(start, end)| {
        materialize_range(
            source_lines,
            file_diff,
            hunk,
            bounds,
            start,
            end,
            true,
            use_before_side,
        )
    });

    let after_lines = after_range.map_or_else(Vec::new, |(start, end)| {
        materialize_range(
            source_lines,
            file_diff,
            hunk,
            bounds,
            start,
            end,
            false,
            use_before_side,
        )
    });

    HunkContextExpansion {
        before_range,
        after_range,
        label,
        before_lines,
        after_lines,
        stage,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Line-coordinate projection helper for expanded before/after slices"
)]
fn materialize_range(
    source_lines: &[&str],
    file_diff: &FileDiff,
    hunk: &Hunk,
    bounds: HunkBounds,
    start: u32,
    end: u32,
    is_before_hunk: bool,
    use_before_side: bool,
) -> Vec<ExpandedContextLine> {
    let mut out = Vec::new();
    for line_no in start..=end {
        let Some(idx) = usize::try_from(line_no.saturating_sub(1)).ok() else {
            continue;
        };
        let Some(&text) = source_lines.get(idx) else {
            continue;
        };
        let (old_line_no, new_line_no) = if use_before_side {
            (Some(line_no), None)
        } else if file_diff.status == FileStatus::Added {
            (None, Some(line_no))
        } else {
            let old_no = project_new_to_old_line(hunk, bounds, line_no, is_before_hunk);
            (old_no, Some(line_no))
        };
        out.push(ExpandedContextLine {
            old_line_no,
            new_line_no,
            content: text.to_owned(),
        });
    }
    out
}

fn project_new_to_old_line(
    hunk: &Hunk,
    bounds: HunkBounds,
    new_line: u32,
    is_before_hunk: bool,
) -> Option<u32> {
    if is_before_hunk {
        if hunk.old_start == 0 {
            return None;
        }
        // In unified diffs, a pure insertion (`old_count == 0`) reports `old_start` as the
        // line *preceding* the insertion, so the first old line at `bounds.hunk_start` is `old_start + 1`.
        let old_anchor = if hunk.old_count == 0 {
            hunk.old_start.saturating_add(1)
        } else {
            hunk.old_start
        };
        let delta = i64::from(bounds.hunk_start) - i64::from(old_anchor);
        let projected = i64::from(new_line) - delta;
        u32::try_from(projected).ok().filter(|&n| n >= 1)
    } else {
        let old_end = if hunk.old_count == 0 {
            hunk.old_start
        } else {
            hunk.old_start
                .saturating_add(hunk.old_count)
                .saturating_sub(1)
        };
        let delta = i64::from(bounds.hunk_end) - i64::from(old_end);
        let projected = i64::from(new_line) - delta;
        u32::try_from(projected).ok().filter(|&n| n >= 1)
    }
}

fn split_source_lines(source: &str) -> Vec<&str> {
    source.lines().collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use diffvet_core::{DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, HunkId};

    use super::{ContextExpansionOutcome, next_hunk_context_expansion};

    #[test]
    fn expands_enclosing_rust_function_then_impl_then_collapses() {
        let source = concat!(
            "struct Service;\n",                        // 1
            "\n",                                       // 2
            "impl Service {\n",                         // 3
            "    fn alpha(&self) -> i32 {\n",           // 4
            "        1\n",                              // 5
            "    }\n",                                  // 6
            "\n",                                       // 7
            "    fn compute(&self, x: i32) -> i32 {\n", // 8
            "        let step1 = x + 1;\n",             // 9
            "        let step2 = step1 * 2;\n",         // 10
            "        let step3 = step2 + 3;\n",         // 11
            "        step3\n",                          // 12
            "    }\n",                                  // 13
            "}\n",                                      // 14
        );

        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(10),
                new_line_no: Some(10),
                content: "        let step2 = step1 * 2;".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(11),
                content: "        let step3 = step2 + 3;".to_owned(),
            },
        ];
        let hunk = Hunk {
            id: HunkId::compute(
                PathBuf::from("src/service.rs").as_path(),
                10,
                1,
                10,
                2,
                &lines,
            ),
            header: "@@ -10,1 +10,2 @@ impl Service".to_owned(),
            section_header: Some("impl Service".to_owned()),
            old_start: 10,
            old_count: 1,
            new_start: 10,
            new_count: 2,
            lines,
        };
        let file = FileDiff::new(
            PathBuf::from("src/service.rs"),
            None,
            FileStatus::Modified,
            vec![hunk],
        )
        .with_contents(None, Some(source.as_bytes().to_vec()));

        // 1st `e`: expands enclosing function `compute` (lines 8..=13).
        let ContextExpansionOutcome::Expanded(step1) =
            next_hunk_context_expansion(&file, 0, Some(11), None)
        else {
            panic!("expected function scope expansion");
        };
        assert!(step1.label.contains("fn compute"), "label={}", step1.label);
        assert_eq!(step1.before_range, Some((8, 9)));
        assert_eq!(step1.after_range, Some((12, 13)));
        assert_eq!(step1.before_lines.len(), 2);
        assert_eq!(step1.after_lines.len(), 2);

        // 2nd `e`: expands outer `impl Service` block (lines 3..=14).
        let ContextExpansionOutcome::Expanded(step2) =
            next_hunk_context_expansion(&file, 0, Some(11), Some(&step1))
        else {
            panic!("expected impl scope expansion");
        };
        assert_eq!(step2.before_range, Some((3, 9)));
        assert_eq!(step2.after_range, Some((12, 14)));

        // 3rd `e`: expands remaining surrounding lines to file top (1..=9).
        let ContextExpansionOutcome::Expanded(step3) =
            next_hunk_context_expansion(&file, 0, Some(11), Some(&step2))
        else {
            panic!("expected surrounding lines expansion");
        };
        assert_eq!(step3.before_range, Some((1, 9)));
        assert_eq!(step3.after_range, Some((12, 14)));

        // 4th `e`: already covers full file bounds, so collapses back cleanly.
        assert_eq!(
            next_hunk_context_expansion(&file, 0, Some(11), Some(&step3)),
            ContextExpansionOutcome::Collapsed
        );
    }

    #[test]
    fn falls_back_to_surrounding_lines_for_non_ast_files() {
        let source = (1..=25)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let lines = vec![DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(12),
            content: "line 12".to_owned(),
        }];
        let hunk = Hunk {
            id: HunkId::compute(PathBuf::from("README.md").as_path(), 12, 0, 12, 1, &lines),
            header: "@@ -12,0 +12,1 @@".to_owned(),
            section_header: None,
            old_start: 12,
            old_count: 0,
            new_start: 12,
            new_count: 1,
            lines,
        };
        let file = FileDiff::new(
            PathBuf::from("README.md"),
            None,
            FileStatus::Modified,
            vec![hunk],
        )
        .with_contents(None, Some(source.as_bytes().to_vec()));

        let ContextExpansionOutcome::Expanded(exp) =
            next_hunk_context_expansion(&file, 0, Some(12), None)
        else {
            panic!("expected surrounding line fallback");
        };
        assert_eq!(exp.before_range, Some((2, 11)));
        assert_eq!(exp.after_range, Some((13, 22)));
    }

    #[test]
    fn projects_old_line_numbers_accurately_for_pure_insertion_hunks() {
        // Old file had lines 1..=10; 2 lines inserted after old line 5 -> `@@ -5,0 +6,2 @@`.
        // New lines 1..=5 correspond to old lines 1..=5; new lines 8..=12 correspond to old 6..=10.
        let source = (1..=12)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(6),
                content: "inserted 1".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(7),
                content: "inserted 2".to_owned(),
            },
        ];
        let hunk = Hunk {
            id: HunkId::compute(PathBuf::from("notes.txt").as_path(), 5, 0, 6, 2, &lines),
            header: "@@ -5,0 +6,2 @@".to_owned(),
            section_header: None,
            old_start: 5,
            old_count: 0,
            new_start: 6,
            new_count: 2,
            lines,
        };
        let file = FileDiff::new(
            PathBuf::from("notes.txt"),
            None,
            FileStatus::Modified,
            vec![hunk],
        )
        .with_contents(None, Some(source.as_bytes().to_vec()));

        let ContextExpansionOutcome::Expanded(exp) =
            next_hunk_context_expansion(&file, 0, Some(6), None)
        else {
            panic!("expected expansion around pure insertion");
        };

        let last_before = exp.before_lines.last().unwrap();
        assert_eq!(last_before.new_line_no, Some(5));
        assert_eq!(last_before.old_line_no, Some(5));

        let first_after = exp.after_lines.first().unwrap();
        assert_eq!(first_after.new_line_no, Some(8));
        assert_eq!(first_after.old_line_no, Some(6));
    }
}
