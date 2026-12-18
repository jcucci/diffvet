//! AST-based fallback scanner for newly introduced production hazards (`unsafe`, `.unwrap()`,
//! `.expect()`, `panic!()`) when `cargo clippy` is unavailable, disabled, or fails to compile.

use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{ExprMethodCall, ExprUnsafe, ImplItemFn, ItemFn, ItemImpl, ItemTrait, Macro};

use crate::hunks::HunkSpanIndex;
use crate::protocol::{RuleCategory, RuleSeverity, SidecarFinding};
use crate::test_regions::TestRegionIndex;

/// Scans `after_syntax` for newly introduced `unsafe`, `.unwrap()`, `.expect()`, and `panic!()`
/// anchored to added production lines (strictly ignoring `#[cfg(test)]` and test files).
#[must_use]
pub fn detect_ast_hazards(
    rel_path: &str,
    after_syntax: &syn::File,
    hunks: &HunkSpanIndex,
    test_regions: &TestRegionIndex,
    hunk_scoped: bool,
) -> Vec<SidecarFinding> {
    if test_regions.is_whole_file_test() {
        return Vec::new();
    }

    let mut visitor = AstHazardVisitor {
        rel_path,
        hunks,
        test_regions,
        hunk_scoped,
        findings: Vec::new(),
    };
    visitor.visit_file(after_syntax);
    visitor.findings
}

#[derive(Clone, Copy)]
struct HazardSpec<'a> {
    rule_id: &'a str,
    severity: RuleSeverity,
    category: RuleCategory,
    title: &'a str,
    explanation: &'a str,
    remediation_hint: &'a str,
}

struct AstHazardVisitor<'a> {
    rel_path: &'a str,
    hunks: &'a HunkSpanIndex,
    test_regions: &'a TestRegionIndex,
    hunk_scoped: bool,
    findings: Vec<SidecarFinding>,
}

impl AstHazardVisitor<'_> {
    fn maybe_push(&mut self, span: proc_macro2::Span, spec: HazardSpec<'_>) {
        let start = u32::try_from(span.start().line).unwrap_or(1).max(1);
        let end = u32::try_from(span.end().line).unwrap_or(start).max(start);

        if self.test_regions.is_test_span(start, end) {
            return;
        }
        if self.hunk_scoped && !self.hunks.overlaps_added_lines(start, end) {
            return;
        }

        let hunk_id = self.hunks.find_hunk_id_for_new_span(start, end);
        self.findings.push(SidecarFinding {
            rule_id: spec.rule_id.to_owned(),
            severity: spec.severity,
            path: self.rel_path.to_owned(),
            line_start: start,
            line_end: Some(end),
            title: spec.title.to_owned(),
            explanation: spec.explanation.to_owned(),
            remediation_hint: spec.remediation_hint.to_owned(),
            hunk_id,
            category: Some(spec.category),
            symbol: None,
        });
    }
}

impl<'ast> Visit<'ast> for AstHazardVisitor<'_> {
    fn visit_expr_unsafe(&mut self, node: &'ast ExprUnsafe) {
        self.maybe_push(
            node.unsafe_token.span(),
            HazardSpec {
                rule_id: "rust.unsafe_code",
                severity: RuleSeverity::Error,
                category: RuleCategory::Security,
                title: "usage of an `unsafe` block",
                explanation: "Newly introduced `unsafe` block bypasses Rust borrow/memory safety guarantees.",
                remediation_hint: "Avoid `unsafe` when a safe abstraction exists; otherwise audit invariants and document a `// SAFETY:` comment.",
            },
        );
        visit::visit_expr_unsafe(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if let Some(unsafe_tok) = node.sig.unsafety {
            self.maybe_push(
                unsafe_tok.span(),
                HazardSpec {
                    rule_id: "rust.unsafe_code",
                    severity: RuleSeverity::Error,
                    category: RuleCategory::Security,
                    title: "declaration of an `unsafe` function",
                    explanation: "Newly introduced `unsafe fn` requires callers to uphold manual soundness invariants.",
                    remediation_hint: "Prefer a safe API or document `# Safety` preconditions thoroughly.",
                },
            );
        }
        visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        if let Some(unsafe_tok) = node.sig.unsafety {
            self.maybe_push(
                unsafe_tok.span(),
                HazardSpec {
                    rule_id: "rust.unsafe_code",
                    severity: RuleSeverity::Error,
                    category: RuleCategory::Security,
                    title: "declaration of an `unsafe` method",
                    explanation: "Newly introduced `unsafe fn` method requires callers to uphold manual soundness invariants.",
                    remediation_hint: "Prefer a safe API or document `# Safety` preconditions thoroughly.",
                },
            );
        }
        visit::visit_impl_item_fn(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        if let Some(unsafe_tok) = node.unsafety {
            self.maybe_push(
                unsafe_tok.span(),
                HazardSpec {
                    rule_id: "rust.unsafe_code",
                    severity: RuleSeverity::Error,
                    category: RuleCategory::Security,
                    title: "declaration of an `unsafe` trait",
                    explanation: "Newly introduced `unsafe trait` imposes soundness obligations on implementors.",
                    remediation_hint: "Document exact `# Safety` invariants required for every implementation.",
                },
            );
        }
        visit::visit_item_trait(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if let Some(unsafe_tok) = node.unsafety {
            self.maybe_push(
                unsafe_tok.span(),
                HazardSpec {
                    rule_id: "rust.unsafe_code",
                    severity: RuleSeverity::Error,
                    category: RuleCategory::Security,
                    title: "implementation of an `unsafe` trait",
                    explanation: "Newly introduced `unsafe impl` asserts soundness invariants without compiler verification.",
                    remediation_hint: "Verify every trait safety invariant and add a `// SAFETY:` justification.",
                },
            );
        }
        visit::visit_item_impl(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        if node.method == "unwrap" && node.args.is_empty() {
            self.maybe_push(
                node.method.span(),
                HazardSpec {
                    rule_id: "rust.unwrap_used",
                    severity: RuleSeverity::Warn,
                    category: RuleCategory::Reliability,
                    title: "used `.unwrap()` in production code",
                    explanation: "Calling `.unwrap()` panics on `None` or `Err` at runtime.",
                    remediation_hint: "Propagate errors with `?` or handle `None`/`Err` explicitly.",
                },
            );
        } else if node.method == "expect" && node.args.len() == 1 {
            self.maybe_push(
                node.method.span(),
                HazardSpec {
                    rule_id: "rust.expect_used",
                    severity: RuleSeverity::Warn,
                    category: RuleCategory::Reliability,
                    title: "used `.expect()` in production code",
                    explanation: "Calling `.expect()` panics on `None` or `Err` at runtime.",
                    remediation_hint: "Return a structured error with `?` or handle the fallible case explicitly.",
                },
            );
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast Macro) {
        if node
            .path
            .segments
            .last()
            .is_some_and(|seg| seg.ident == "panic")
        {
            self.maybe_push(
                node.path.span(),
                HazardSpec {
                    rule_id: "rust.panic",
                    severity: RuleSeverity::Warn,
                    category: RuleCategory::Reliability,
                    title: "used `panic!()` in production code",
                    explanation: "Explicit `panic!()` terminates the thread/process instead of returning an error.",
                    remediation_hint: "Return a `Result` error instead of panicking in production code.",
                },
            );
        }
        visit::visit_macro(self, node);
    }
}
