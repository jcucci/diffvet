//! Built-in Tier 2 Tree-sitter AST diff smell rules.

mod api_visibility_widened;
mod code_complexity_spike;
mod code_duplicate_block;
mod err_swallowed_catch;
mod test_assertion_drop;

pub use api_visibility_widened::ApiVisibilityWidenedRule;
pub(crate) use api_visibility_widened::match_symbols;
pub use code_complexity_spike::CodeComplexitySpikeRule;
pub use code_duplicate_block::CodeDuplicateBlockRule;
pub use err_swallowed_catch::ErrSwallowedCatchRule;
pub use test_assertion_drop::TestAssertionDropRule;

use crate::diff::FileStatus;
use crate::rules::ast_diff::AstFileDiff;

use super::Rule;

/// Returns all five built-in Tier 2 Tree-sitter AST diff smell rules.
#[must_use]
pub fn tier2_rules() -> Vec<Box<dyn Rule>> {
    vec![
        Box::new(TestAssertionDropRule),
        Box::new(ErrSwallowedCatchRule),
        Box::new(ApiVisibilityWidenedRule),
        Box::new(CodeComplexitySpikeRule),
        Box::new(CodeDuplicateBlockRule),
    ]
}

/// Performs 3-pass 1-to-1 matching between all `ast_file.after.function_metrics` and
/// `before.function_metrics`, returning a mask aligned with `after.function_metrics` where
/// `true` indicates a pre-existing function.
///
/// Running 1-to-1 matching against the full `after.function_metrics` list ensures short
/// pre-existing overloads pair with themselves before any newly added overload can steal them.
pub(crate) fn match_existing_functions(ast_file: &AstFileDiff) -> Vec<bool> {
    let after_fns = &ast_file.after.function_metrics;
    if ast_file.status == FileStatus::Added {
        return vec![false; after_fns.len()];
    }

    let Some(before) = ast_file.before.as_ref() else {
        // Without a before-tree on a modified file, only treat a function as newly added when
        // every line in its span is newly added.
        return after_fns
            .iter()
            .map(|func| ast_file.hunks.added_line_count(func.span) < func.line_count)
            .collect();
    };

    let before_fns = &before.function_metrics;
    let mut used_before = vec![false; before_fns.len()];
    let mut existed = vec![false; after_fns.len()];

    // Pass 1: exact `(scope, name)` pairs that also correspond by hunk line mapping.
    for (after_idx, after_fn) in after_fns.iter().enumerate() {
        let Some(after_name) = after_fn.name.as_deref() else {
            continue;
        };
        if let Some((before_idx, _)) = before_fns.iter().enumerate().find(|&(idx, bf)| {
            !used_before[idx]
                && bf.name.as_deref() == Some(after_name)
                && bf.scope == after_fn.scope
                && ast_file.hunks.spans_correspond(bf.span, after_fn.span)
        }) {
            used_before[before_idx] = true;
            existed[after_idx] = true;
        }
    }

    // Pass 2: remaining exact `(scope, name)` matches (handles moved/refactored functions).
    for (after_idx, after_fn) in after_fns.iter().enumerate() {
        if existed[after_idx] {
            continue;
        }
        let Some(after_name) = after_fn.name.as_deref() else {
            continue;
        };
        if let Some((before_idx, _)) = before_fns.iter().enumerate().find(|&(idx, bf)| {
            !used_before[idx]
                && bf.name.as_deref() == Some(after_name)
                && bf.scope == after_fn.scope
        }) {
            used_before[before_idx] = true;
            existed[after_idx] = true;
        }
    }

    // Pass 3: span-correspondence fallback for renamed or anonymous existing functions.
    for (after_idx, after_fn) in after_fns.iter().enumerate() {
        if existed[after_idx] {
            continue;
        }
        if ast_file.hunks.added_line_count(after_fn.span) >= after_fn.line_count {
            continue;
        }
        if let Some((before_idx, _)) = before_fns.iter().enumerate().find(|&(idx, bf)| {
            !used_before[idx] && ast_file.hunks.spans_correspond(bf.span, after_fn.span)
        }) {
            used_before[before_idx] = true;
            existed[after_idx] = true;
        }
    }

    existed
}
