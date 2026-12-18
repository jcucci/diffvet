//! Integration tests for Tier 2 Tree-sitter AST diff rules, `AstDiffRunner`,
//! layered TOML threshold overrides, graceful degradation, language extensibility,
//! and combined Tier 1 + Tier 2 performance.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use diffvet_core::{
    AstDiffRunner, AstSkipReason, Config, ConfigLoadOptions, DiffLine, DiffLineKind, DiffSet,
    FileDiff, FileStatus, Finding, Hunk, HunkId, REPO_CONFIG_FILE_NAME, RuleCategory, RuleEngine,
    RuleId, RuleSeverity, all_rules, tier2_rules,
};
use diffvet_langs::{Language, LanguageRegistry, LanguageSupport, QueryPack};

fn to_line_no(idx: usize) -> u32 {
    u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX)
}

fn to_count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Builds a [`FileDiff`] with exact LCS-derived unified hunks and attached before/after UTF-8 contents.
fn file_diff_from_versions(path: &str, before: Option<&str>, after: &str) -> FileDiff {
    let path_buf = PathBuf::from(path);
    match before {
        None => {
            let after_lines: Vec<&str> = after.lines().collect();
            let diff_lines: Vec<DiffLine> = after_lines
                .iter()
                .enumerate()
                .map(|(idx, line)| DiffLine {
                    kind: DiffLineKind::Added,
                    old_line_no: None,
                    new_line_no: Some(to_line_no(idx)),
                    content: (*line).to_owned(),
                })
                .collect();
            let new_count = to_count(diff_lines.len());
            let hunks = if diff_lines.is_empty() {
                Vec::new()
            } else {
                let id = HunkId::compute(&path_buf, 0, 0, 1, new_count, &diff_lines);
                vec![Hunk {
                    id,
                    header: format!("@@ -0,0 +1,{new_count} @@"),
                    section_header: None,
                    old_start: 0,
                    old_count: 0,
                    new_start: 1,
                    new_count,
                    lines: diff_lines,
                }]
            };
            FileDiff::new(path_buf, None, FileStatus::Added, hunks)
                .with_contents(None, Some(after.as_bytes().to_vec()))
        }
        Some(before_str) => {
            let ops = compute_lcs_ops(before_str, after);
            let hunks = group_ops_into_hunks(&path_buf, &ops, 3);
            FileDiff::new(path_buf, None, FileStatus::Modified, hunks).with_contents(
                Some(before_str.as_bytes().to_vec()),
                Some(after.as_bytes().to_vec()),
            )
        }
    }
}

/// Computes deterministic line-level edit operations between `before` and `after` using LCS.
fn compute_lcs_ops(before: &str, after: &str) -> Vec<DiffLine> {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    let (m, n) = (old_lines.len(), new_lines.len());

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old_lines[i] == new_lines[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut ops = Vec::with_capacity(m + n);
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if old_lines[i] == new_lines[j] {
            ops.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(to_line_no(i)),
                new_line_no: Some(to_line_no(j)),
                content: old_lines[i].to_owned(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_line_no: Some(to_line_no(i)),
                new_line_no: None,
                content: old_lines[i].to_owned(),
            });
            i += 1;
        } else {
            ops.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(to_line_no(j)),
                content: new_lines[j].to_owned(),
            });
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(to_line_no(i)),
            new_line_no: None,
            content: old_lines[i].to_owned(),
        });
        i += 1;
    }
    while j < n {
        ops.push(DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(to_line_no(j)),
            content: new_lines[j].to_owned(),
        });
        j += 1;
    }
    ops
}

fn group_ops_into_hunks(path: &Path, ops: &[DiffLine], context: usize) -> Vec<Hunk> {
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (line.kind != DiffLineKind::Context).then_some(idx))
        .collect();
    if change_indices.is_empty() {
        return Vec::new();
    }

    let mut groups: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = groups.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        groups.push((start, end));
    }

    groups
        .into_iter()
        .map(|(start, end)| {
            let lines = ops[start..end].to_vec();
            let old_count = to_count(
                lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Added)
                    .count(),
            );
            let new_count = to_count(
                lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Removed)
                    .count(),
            );
            let old_start = lines.iter().find_map(|l| l.old_line_no).unwrap_or(0);
            let new_start = lines.iter().find_map(|l| l.new_line_no).unwrap_or(0);
            let id = HunkId::compute(path, old_start, old_count, new_start, new_count, &lines);
            Hunk {
                id,
                header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
                section_header: None,
                old_start,
                old_count,
                new_start,
                new_count,
                lines,
            }
        })
        .collect()
}

fn analyze_tier2(files: Vec<FileDiff>, config: &Config) -> Vec<Finding> {
    let diff = DiffSet::new("tier2-test", None, files);
    RuleEngine::with_tier2_defaults().analyze(&diff, config)
}

fn findings_for(findings: &[Finding], rule_id: RuleId) -> Vec<&Finding> {
    findings
        .iter()
        .filter(|finding| finding.rule_id == rule_id)
        .collect()
}

fn load_repo_toml(toml_body: &str) -> Result<Config, Box<dyn std::error::Error>> {
    let unique = format!(
        "diffvet-tier2-cfg-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(REPO_CONFIG_FILE_NAME), toml_body)?;

    let mut opts = ConfigLoadOptions::for_dir(&dir);
    opts.skip_user_config = true;
    let loaded = Config::load_with_options(&opts)?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(loaded.config)
}

// ===========================================================================
// Metadata / Engine wiring
// ===========================================================================

#[test]
fn all_tier2_rules_expose_unique_ids_categories_and_ast_requirement() {
    let rules = tier2_rules();
    assert_eq!(rules.len(), 5);
    assert_eq!(all_rules().len(), 12);
    assert_eq!(RuleEngine::default().rules().len(), 12);

    let mut seen = std::collections::BTreeSet::new();
    for rule in &rules {
        assert!(seen.insert(rule.id()), "duplicate rule id {:?}", rule.id());
        assert!(rule.requires_ast(), "Tier 2 rule must require AST");
        assert_ne!(rule.default_remediation_hint().trim(), "");
    }

    assert_eq!(rules[0].category(), RuleCategory::Tests);
    assert_eq!(rules[1].category(), RuleCategory::Reliability);
    assert_eq!(rules[2].category(), RuleCategory::Contract);
    assert_eq!(rules[3].category(), RuleCategory::Maintainability);
    assert_eq!(rules[4].category(), RuleCategory::Duplication);
}

// ===========================================================================
// Rule 1: `test.assertion-drop` (positive & negative across all 5 languages)
// ===========================================================================

fn assertion_drop_fixtures() -> Vec<FileDiff> {
    let cs_before = r"using Xunit;

public class OrderServiceTests
{
    [Fact]
    public void CalculatesOrderTotal()
    {
        var total = 42m;
        Assert.Equal(42m, total);
        Assert.True(total > 0);
    }
}
";
    let cs_after = r"using Xunit;

public class OrderServiceTests
{
    [Fact]
    public void CalculatesOrderTotal()
    {
        var total = 42m;
        Assert.Equal(42m, total);
    }
}
";

    let ts_before = r#"import { describe, it, expect } from "vitest";

describe("billing", () => {
    it("applies coupon", () => {
        const result = { total: 80, applied: true };
        expect(result.total).toBe(80);
        expect(result.applied).toBe(true);
    });
});
"#;
    let ts_after = r#"import { describe, it, expect } from "vitest";

describe("billing", () => {
    it("applies coupon", () => {
        const result = { total: 80, applied: true };
        expect(result.total).toBe(80);
    });
});
"#;

    let rs_before = r"#[cfg(test)]
mod tests {
    #[test]
    fn validates_invoice() {
        let total = 100;
        assert_eq!(total, 100);
        assert!(total > 0);
    }
}
";
    let rs_after = r"#[cfg(test)]
mod tests {
    #[test]
    fn validates_invoice() {
        let total = 100;
        assert_eq!(total, 100);
    }
}
";

    let go_before = r#"package billing

import "testing"

func TestInvoice(t *testing.T) {
    t.Run("positive", func(t *testing.T) {
        total := 50
        if total != 50 {
            t.Errorf("unexpected total: %d", total)
        }
        if total <= 0 {
            t.Fatalf("must be positive")
        }
    })
}
"#;
    let go_after = r#"package billing

import "testing"

func TestInvoice(t *testing.T) {
    t.Run("positive", func(t *testing.T) {
        total := 50
        if total != 50 {
            t.Errorf("unexpected total: %d", total)
        }
    })
}
"#;

    let py_before =
        "def test_discount():\n    total = 80\n    assert total == 80\n    assert total > 0\n";
    let py_after = "def test_discount():\n    total = 80\n    assert total == 80\n";

    vec![
        file_diff_from_versions("tests/OrderServiceTests.cs", Some(cs_before), cs_after),
        file_diff_from_versions("web/billing.spec.ts", Some(ts_before), ts_after),
        file_diff_from_versions("src/billing.rs", Some(rs_before), rs_after),
        file_diff_from_versions("pkg/billing_test.go", Some(go_before), go_after),
        file_diff_from_versions("tests/test_billing.py", Some(py_before), py_after),
    ]
}

#[test]
fn test_assertion_drop_flags_dropped_assertions_across_five_languages() {
    let findings = analyze_tier2(assertion_drop_fixtures(), &Config::default());

    let drops = findings_for(&findings, RuleId::TestAssertionDrop);
    assert_eq!(
        drops.len(),
        5,
        "expected 1 finding per language: {drops:#?}"
    );
    for finding in &drops {
        assert_eq!(finding.severity, RuleSeverity::Error);
        assert!(finding.hunk_id.is_some());
    }
    assert!(
        drops
            .iter()
            .any(|f| f.path == Path::new("tests/OrderServiceTests.cs")
                && f.title.contains("CalculatesOrderTotal"))
    );
    assert!(
        drops
            .iter()
            .any(|f| f.path == Path::new("web/billing.spec.ts")
                && f.title.contains("applies coupon"))
    );
    assert!(
        drops
            .iter()
            .any(|f| f.path == Path::new("src/billing.rs")
                && f.title.contains("validates_invoice"))
    );
    // Go subtest `t.Run("positive", ...)` reports once without double-reporting `TestInvoice`.
    assert!(
        drops
            .iter()
            .any(|f| f.path == Path::new("pkg/billing_test.go") && f.title.contains("positive"))
    );
    assert!(
        drops
            .iter()
            .any(|f| f.path == Path::new("tests/test_billing.py")
                && f.title.contains("test_discount"))
    );
}

#[test]
fn test_assertion_drop_ignores_unchanged_increased_or_newly_added_tests() {
    let rs_before = r"#[test]
fn keeps_assertions() {
    let v = 1;
    assert_eq!(v, 1);
}

#[test]
fn untouched_test() {
    assert!(true);
}
";
    let rs_after = r"// Header comment shifts lines down without weakening assertions.

#[test]
fn keeps_assertions() {
    let v = 2;
    assert_eq!(v, 2);
    assert!(v > 0);
}

#[test]
fn untouched_test() {
    assert!(true);
}

#[test]
fn brand_new_test() {
    assert_eq!(2 + 2, 4);
}
";

    let cs_new = r"using Xunit;

public class NewTests
{
    [Fact]
    public void Runs()
    {
        Assert.True(true);
    }
}
";

    let findings = analyze_tier2(
        vec![
            file_diff_from_versions("tests/orders.rs", Some(rs_before), rs_after),
            file_diff_from_versions("tests/NewTests.cs", None, cs_new),
        ],
        &Config::default(),
    );

    assert_eq!(
        findings_for(&findings, RuleId::TestAssertionDrop),
        Vec::<&Finding>::new()
    );
}

// ===========================================================================
// Rule 2: `err.swallowed-catch` (positive & negative across all 5 languages)
// ===========================================================================

fn swallowed_catch_positive_fixtures() -> Vec<FileDiff> {
    let cs_before = "using System;\npublic class Loader {\n    public string? Load(string path) { return path; }\n}\n";
    let cs_after = r"using System;
public class Loader {
    public string? Load(string path) {
        try { return path; }
        catch (Exception) { return null; }
    }
    public void Cleanup() {
        try { DoWork(); }
        catch { /* ignored */ }
    }
    private void DoWork() {}
}
";
    let ts_before = "export function load(): string | null { return 'ok'; }\n";
    let ts_after = "export function load(): string | null {\n    try { return fetchVal(); } catch (err) { return null; }\n}\nexport function clear(): void {\n    try { reset(); } catch (e) {}\n}\n";
    let rs_before = "pub fn parse(input: Result<i32, String>) -> Option<i32> { input.ok() }\n";
    let rs_after = "pub fn parse(input: Result<i32, String>) -> Option<i32> {\n    match input {\n        Ok(v) => Some(v),\n        Err(_) => None,\n    }\n}\npub fn run(res: Result<(), String>) {\n    if let Err(_) = res {}\n}\n";
    let go_before = "package svc\n\nfunc Run() error { return nil }\n";
    let go_after = "package svc\nfunc Load() *string {\n    v, err := fetch()\n    if err != nil { return nil }\n    return v\n}\nfunc Cleanup() {\n    if err := reset(); err != nil {}\n}\n";
    let py_before = "def load():\n    return 'ok'\n";
    let py_after = "def load():\n    try:\n        return fetch()\n    except Exception:\n        return None\n\ndef cleanup():\n    try:\n        reset()\n    except Exception:\n        pass\n";

    vec![
        file_diff_from_versions("src/Loader.cs", Some(cs_before), cs_after),
        file_diff_from_versions("web/loader.ts", Some(ts_before), ts_after),
        file_diff_from_versions("src/loader.rs", Some(rs_before), rs_after),
        file_diff_from_versions("pkg/loader.go", Some(go_before), go_after),
        file_diff_from_versions("app/loader.py", Some(py_before), py_after),
    ]
}

#[test]
fn err_swallowed_catch_flags_empty_and_silent_default_broad_catches_across_five_languages() {
    let findings = analyze_tier2(swallowed_catch_positive_fixtures(), &Config::default());

    let catches = findings_for(&findings, RuleId::ErrSwallowedCatch);
    assert_eq!(
        catches.len(),
        10,
        "expected 2 swallowed catches (1 silent default + 1 empty) per language: {catches:#?}"
    );
    for finding in &catches {
        assert_eq!(finding.severity, RuleSeverity::Warn);
        assert!(finding.hunk_id.is_some());
    }
}

fn swallowed_catch_negative_fixtures() -> Vec<FileDiff> {
    let cs_before = r#"using System;
public class SafeLoader {
    public string? ExistingSwallowed() {
        try { return "a"; }
        catch (Exception) { return null; }
    }
}
"#;
    let cs_after = r#"using System;
using System.Collections.Generic;
public class SafeLoader {
    public string? ExistingSwallowed() {
        try { return "a"; }
        catch (Exception) { return null; }
    }
    public string? NarrowCatch() {
        try { return "b"; }
        catch (KeyNotFoundException) { return null; }
    }
    public string? LoggedCatch() {
        try { return "c"; }
        catch (Exception ex) { _logger.LogError(ex, "load failed"); return null; }
    }
    public string? RethrowCatch() {
        try { return "d"; }
        catch (Exception) { throw; }
    }
    public string? FilteredCatch() {
        try { return "e"; }
        catch (Exception ex) when (ex.HResult == 1) { return null; }
    }
}
"#;
    let ts_after = r#"export function safeLoad(): string | null {
    try { return fetchData(); }
    catch (err) { console.error("failed", err); return null; }
}
export function rethrowLoad(): string {
    try { return fetchData(); }
    catch (err) { throw err; }
}
"#;
    let rs_after = r#"pub fn handle(res: Result<i32, AppError>) -> Option<i32> {
    match res {
        Ok(v) => Some(v),
        Err(AppError::NotFound) => None,
        Err(e) => { tracing::error!("unexpected: {e:?}"); None }
    }
}
pub fn propagate(res: Result<i32, AppError>) -> Result<i32, AppError> {
    match res { Ok(v) => Ok(v), Err(e) => return Err(e) }
}
"#;
    let go_after = r#"package svc
import "log"
func Propagate() (string, error) {
    v, err := fetch()
    if err != nil { return "", err }
    return v, nil
}
func Logged() *string {
    v, err := fetch()
    if err != nil { log.Printf("fetch failed: %v", err); return nil }
    return v
}
"#;
    let py_after = r#"import logging
logger = logging.getLogger(__name__)
def narrow():
    try:
        return lookup()
    except KeyError:
        return None
def logged():
    try:
        return lookup()
    except Exception as exc:
        logger.exception("lookup failed: %s", exc)
        return None
def reraised():
    try:
        return lookup()
    except Exception:
        raise
"#;

    vec![
        file_diff_from_versions("src/SafeLoader.cs", Some(cs_before), cs_after),
        file_diff_from_versions("web/safe.ts", None, ts_after),
        file_diff_from_versions("src/safe.rs", None, rs_after),
        file_diff_from_versions("pkg/safe.go", None, go_after),
        file_diff_from_versions("app/safe.py", None, py_after),
    ]
}

#[test]
fn err_swallowed_catch_ignores_logged_rethrown_narrow_and_preexisting_catches() {
    let findings = analyze_tier2(swallowed_catch_negative_fixtures(), &Config::default());

    assert_eq!(
        findings_for(&findings, RuleId::ErrSwallowedCatch),
        Vec::<&Finding>::new()
    );
}

// ===========================================================================
// Rule 3: `api.visibility-widened` (positive & negative across all 5 languages)
// ===========================================================================

#[test]
fn api_visibility_widened_flags_public_promotions_when_tests_are_modified() {
    let cs_before = r"internal class TaxCalculator
{
    private decimal ComputeRate(decimal amount) => amount * 0.1m;
}
";
    let cs_after = r"public class TaxCalculator
{
    public decimal ComputeRate(decimal amount) => amount * 0.1m;
}
";

    let ts_before = r"function formatTotal(n: number): string {
    return n.toFixed(2);
}

export class OrderService {
    private validate(n: number): boolean {
        return n > 0;
    }
}
";
    let ts_after = r"export function formatTotal(n: number): string {
    return n.toFixed(2);
}

export class OrderService {
    public validate(n: number): boolean {
        return n > 0;
    }
}
";

    // Rust with inline #[cfg(test)] mod tests modified in the SAME file!
    let rs_before = r"fn compute_fee(amount: u64) -> u64 {
    amount / 10
}

pub(crate) fn normalize_id(id: &str) -> String {
    id.trim().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn checks_fee() {
        assert_eq!(super::compute_fee(100), 10);
    }
}
";
    let rs_after = r"pub fn compute_fee(amount: u64) -> u64 {
    amount / 10
}

pub fn normalize_id(id: &str) -> String {
    id.trim().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn checks_fee() {
        assert_eq!(super::compute_fee(200), 20);
    }
}
";

    let go_before = "package billing\n\nfunc calcTax(v int) int {\n    return v / 10\n}\n";
    let go_after = "package billing\n\nfunc CalcTax(v int) int {\n    return v / 10\n}\n";

    let py_before = "def _compute_discount(x):\n    return x * 0.1\n";
    let py_after = "def compute_discount(x):\n    return x * 0.1\n";

    let findings = analyze_tier2(
        vec![
            file_diff_from_versions("src/TaxCalculator.cs", Some(cs_before), cs_after),
            file_diff_from_versions("web/order.ts", Some(ts_before), ts_after),
            file_diff_from_versions("src/fee.rs", Some(rs_before), rs_after),
            file_diff_from_versions("pkg/tax.go", Some(go_before), go_after),
            file_diff_from_versions("app/discount.py", Some(py_before), py_after),
        ],
        &Config::default(),
    );

    let widened = findings_for(&findings, RuleId::ApiVisibilityWidened);
    // C#: TaxCalculator + ComputeRate (2), TS: formatTotal + validate (2),
    // Rust: compute_fee + normalize_id (2), Go: CalcTax (1), Python: compute_discount (1) => 8
    assert_eq!(
        widened.len(),
        8,
        "unexpected widened findings: {widened:#?}"
    );
    for finding in &widened {
        assert_eq!(finding.severity, RuleSeverity::Info);
    }
}

#[test]
fn api_visibility_widened_ignores_diffs_without_tests_narrowing_internal_and_new_symbols() {
    // 1. No tests modified in diff -> must NOT fire even when private -> public!
    let rs_before = "fn helper() -> i32 { 1 }\n";
    let rs_after = "pub fn helper() -> i32 { 1 }\n";
    let no_test_findings = analyze_tier2(
        vec![file_diff_from_versions(
            "src/lib.rs",
            Some(rs_before),
            rs_after,
        )],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&no_test_findings, RuleId::ApiVisibilityWidened),
        Vec::<&Finding>::new()
    );

    // 2. Tests ARE modified, but symbols are narrowed, kept internal (`pub(crate)` / `internal`),
    //    newly added, or inside `#[cfg(test)]` -> must NOT fire!
    let rs_before_2 = r"pub fn narrowed() -> i32 { 1 }
fn crate_only() -> i32 { 2 }

#[cfg(test)]
mod tests {
    fn test_helper() {}
    #[test]
    fn runs() {
        assert_eq!(1, 1);
    }
}
";
    let rs_after_2 = r"pub(crate) fn narrowed() -> i32 { 1 }
pub(crate) fn crate_only() -> i32 { 2 }
pub fn brand_new_api() -> i32 { 3 }

#[cfg(test)]
mod tests {
    pub fn test_helper() {}
    #[test]
    fn runs() {
        assert_eq!(2, 2);
    }
}
";

    let cs_before_2 = r"public class Service
{
    private void Step() {}
    public void Legacy() {}
}
";
    let cs_after_2 = r"public class Service
{
    internal void Step() {}
    private void Legacy() {}
    public void BrandNew() {}
}
";

    let findings = analyze_tier2(
        vec![
            file_diff_from_versions("src/service.rs", Some(rs_before_2), rs_after_2),
            file_diff_from_versions("src/Service.cs", Some(cs_before_2), cs_after_2),
        ],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&findings, RuleId::ApiVisibilityWidened),
        Vec::<&Finding>::new()
    );
}

// ===========================================================================
// Rule 4: `code.complexity-spike` (positive, negative, & TOML config thresholds)
// ===========================================================================

fn deep_nesting_fixtures() -> Vec<FileDiff> {
    let cs_after = "public class Engine {\n    public int DeepCheck(bool a, bool b, bool c, bool d, bool e) {\n        if (a) { if (b) { for (var i = 0; i < 3; i++) { while (c) { if (d && e) { return i; } } } } }\n        return 0;\n    }\n}\n";
    let ts_after = "export function deepProcess(a: boolean, b: boolean, items: number[], c: boolean, d: boolean): number {\n    if (a) { if (b) { for (const x of items) { while (c) { if (d) { return x; } } } } }\n    return 0;\n}\n";
    let rs_after = "pub fn deep_eval(a: bool, b: bool, items: &[i32], c: bool, d: bool) -> i32 {\n    if a { if b { for &x in items { while c { if d { return x; } } } } }\n    0\n}\n";
    let go_after = "package engine\nfunc DeepEval(a, b, c, d bool, items []int) int {\n    if a { if b { for _, x := range items { for c { if d { return x } } } } }\n    return 0\n}\n";
    let py_after = "def deep_eval(a, b, items, c, d):\n    if a:\n        if b:\n            for x in items:\n                while c:\n                    if d:\n                        return x\n    return 0\n";

    vec![
        file_diff_from_versions("src/Engine.cs", None, cs_after),
        file_diff_from_versions("web/engine.ts", None, ts_after),
        file_diff_from_versions("src/engine.rs", None, rs_after),
        file_diff_from_versions("pkg/engine.go", None, go_after),
        file_diff_from_versions("app/engine.py", None, py_after),
    ]
}

#[test]
fn code_complexity_spike_flags_deep_nesting_and_long_newly_added_functions_across_languages() {
    let findings = analyze_tier2(deep_nesting_fixtures(), &Config::default());

    let spikes = findings_for(&findings, RuleId::CodeComplexitySpike);
    assert_eq!(
        spikes.len(),
        5,
        "expected 1 complexity spike per language: {spikes:#?}"
    );
    for finding in &spikes {
        assert_eq!(finding.severity, RuleSeverity::Info);
        assert!(
            finding.title.contains("nesting 5 > 4"),
            "title: {}",
            finding.title
        );
    }
}

#[test]
fn code_complexity_spike_respects_toml_thresholds_and_ignores_else_if_chains_and_existing_fns() {
    // 1. Flat `if / else if` chains must have nesting == 1 (NOT 5), and editing an existing
    //    deeply nested legacy function must NOT fire `code.complexity-spike`.
    let rs_before = r"pub fn legacy_deep(a: bool, b: bool, c: bool, d: bool, e: bool) -> i32 {
    if a {
        if b {
            if c {
                if d {
                    if e {
                        return 1;
                    }
                }
            }
        }
    }
    0
}
";
    let rs_after = r"pub fn legacy_deep(a: bool, b: bool, c: bool, d: bool, e: bool) -> i32 {
    if a {
        if b {
            if c {
                if d {
                    if e {
                        return 2;
                    }
                }
            }
        }
    }
    0
}

pub fn flat_chain(x: i32) -> i32 {
    if x == 1 {
        1
    } else if x == 2 {
        2
    } else if x == 3 {
        3
    } else if x == 4 {
        4
    } else if x == 5 {
        5
    } else {
        0
    }
}
";

    let default_findings = analyze_tier2(
        vec![file_diff_from_versions(
            "src/flat.rs",
            Some(rs_before),
            rs_after,
        )],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&default_findings, RuleId::CodeComplexitySpike),
        Vec::<&Finding>::new()
    );

    // 2. Layered TOML config overrides `max_lines`, `max_nesting`, `max_cyclomatic`, and severity.
    let custom_cfg = load_repo_toml(
        r#"
[rules]
"code.complexity-spike" = { severity = "warn", max_lines = 10, max_nesting = 2, max_cyclomatic = 4 }
"#,
    )
    .expect("custom complexity config loads");

    let ts_after = r"export function mediumFn(x: number): number {
    let acc = 0;
    acc += x;
    acc += 1;
    acc += 2;
    acc += 3;
    acc += 4;
    acc += 5;
    acc += 6;
    acc += 7;
    return acc;
}
";

    let custom_findings = analyze_tier2(
        vec![file_diff_from_versions("web/medium.ts", None, ts_after)],
        &custom_cfg,
    );
    let spikes = findings_for(&custom_findings, RuleId::CodeComplexitySpike);
    assert_eq!(spikes.len(), 1);
    assert_eq!(spikes[0].severity, RuleSeverity::Warn);
    assert!(
        spikes[0].title.contains("12 lines > 10"),
        "{}",
        spikes[0].title
    );
}

// ===========================================================================
// Rule 5: `code.duplicate-block` (positive, negative, & TOML config thresholds)
// ===========================================================================

fn duplicate_block_fixtures() -> Vec<FileDiff> {
    let cs_before = r"public class Pricing {
    public decimal CalculateOrderDiscount(decimal price, int tier) {
        var baseDiscount = tier > 2 ? price * 0.2m : price * 0.1m;
        var capped = baseDiscount > 50m ? 50m : baseDiscount;
        var adjusted = price - capped;
        if (adjusted < 0m) { adjusted = 0m; }
        return decimal.Round(adjusted, 2);
    }
}
";
    let cs_after = format!(
        "{cs_before}\npublic class InvoicePricing {{\n    public decimal CalculateInvoiceDiscount(decimal amount, int level) {{\n        var baseOff = level > 2 ? amount * 0.2m : amount * 0.1m;\n        var limit = baseOff > 50m ? 50m : baseOff;\n        var net = amount - limit;\n        if (net < 0m) {{ net = 0m; }}\n        return decimal.Round(net, 2);\n    }}\n}}\n"
    );

    let ts_a = r#"export function normalizeOrder(order: any): any {
    const subtotal = order.items.reduce((acc: number, item: any) => acc + item.price * item.qty, 0);
    const discount = order.vip ? subtotal * 0.15 : subtotal * 0.05;
    const tax = (subtotal - discount) * 0.08;
    const total = Math.round((subtotal - discount + tax) * 100) / 100;
    return { subtotal: subtotal, discount: discount, tax: tax, total: total, status: "ready" };
}
"#;
    let ts_b = r#"export function normalizeInvoice(invoice: any): any {
    const sub = invoice.items.reduce((sum: number, line: any) => sum + line.price * line.qty, 0);
    const rebate = invoice.vip ? sub * 0.15 : sub * 0.05;
    const vat = (sub - rebate) * 0.08;
    const grand = Math.round((sub - rebate + vat) * 100) / 100;
    return { subtotal: sub, discount: rebate, tax: vat, total: grand, status: "confirmed" };
}
"#;

    let rs_before = r"pub fn score_order(price: f64, tier: u8) -> f64 {
    let base = if tier > 2 { price * 0.2 } else { price * 0.1 };
    let capped = base.min(50.0);
    let adjusted = (price - capped).max(0.0);
    let weighted = adjusted * 1.05;
    (weighted * 100.0).round() / 100.0
}
";
    let rs_after = format!(
        "{rs_before}\npub fn score_invoice(amount: f64, rank: u8) -> f64 {{\n    let initial = if rank > 2 {{ amount * 0.2 }} else {{ amount * 0.1 }};\n    let limited = initial.min(50.0);\n    let net = (amount - limited).max(0.0);\n    let scaled = net * 1.05;\n    (scaled * 100.0).round() / 100.0\n}}\n"
    );

    let go_before = r"package pricing
func ScoreOrder(price float64, tier int) float64 {
    base := price * 0.1
    if tier > 2 { base = price * 0.2 }
    if base > 50.0 { base = 50.0 }
    adjusted := price - base
    if adjusted < 0.0 { adjusted = 0.0 }
    return adjusted * 1.05
}
";
    let go_after = format!(
        "{go_before}\nfunc ScoreInvoice(amount float64, rank int) float64 {{\n    initial := amount * 0.1\n    if rank > 2 {{ initial = amount * 0.2 }}\n    if initial > 50.0 {{ initial = 50.0 }}\n    net := amount - initial\n    if net < 0.0 {{ net = 0.0 }}\n    return net * 1.05\n}}\n"
    );

    let py_before = r"def score_order(price, tier):
    base = price * 0.2 if tier > 2 else price * 0.1
    capped = min(base, 50.0)
    adjusted = max(price - capped, 0.0)
    weighted = adjusted * 1.05
    rounded = round(weighted * 100.0) / 100.0
    return rounded
";
    let py_after = format!(
        "{py_before}\ndef score_invoice(amount, rank):\n    initial = amount * 0.2 if rank > 2 else amount * 0.1\n    limited = min(initial, 50.0)\n    net = max(amount - limited, 0.0)\n    scaled = net * 1.05\n    final = round(scaled * 100.0) / 100.0\n    return final\n"
    );

    vec![
        file_diff_from_versions("src/Pricing.cs", Some(cs_before), &cs_after),
        file_diff_from_versions("web/a_order.ts", None, ts_a),
        file_diff_from_versions("web/b_invoice.ts", None, ts_b),
        file_diff_from_versions("src/score.rs", Some(rs_before), &rs_after),
        file_diff_from_versions("pkg/score.go", Some(go_before), &go_after),
        file_diff_from_versions("app/score.py", Some(py_before), &py_after),
    ]
}

#[test]
fn code_duplicate_block_flags_cloned_functions_across_languages_and_cross_file() {
    let findings = analyze_tier2(duplicate_block_fixtures(), &Config::default());

    let dups = findings_for(&findings, RuleId::CodeDuplicateBlock);
    assert_eq!(
        dups.len(),
        5,
        "expected 1 duplicate per language (C#, TS cross-file, Rust, Go, Python): {dups:#?}"
    );
    assert!(dups.iter().any(|f| f.path == Path::new("src/Pricing.cs")
        && f.title.contains("CalculateInvoiceDiscount")
        && f.title.contains("CalculateOrderDiscount")));
    assert!(
        dups.iter()
            .any(|f| f.path == Path::new("web/b_invoice.ts") && f.title.contains("a_order.ts"))
    );
    assert!(dups.iter().any(|f| f.path == Path::new("src/score.rs")
        && f.title.contains("score_invoice")
        && f.title.contains("score_order")));
    assert!(dups.iter().any(|f| f.path == Path::new("pkg/score.go")
        && f.title.contains("ScoreInvoice")
        && f.title.contains("ScoreOrder")));
    assert!(dups.iter().any(|f| f.path == Path::new("app/score.py")
        && f.title.contains("score_invoice")
        && f.title.contains("score_order")));
}

#[test]
fn code_duplicate_block_ignores_distinct_builders_short_blocks_and_respects_toml_thresholds() {
    // Distinct builder functions calling different methods must NOT collide.
    let rs_distinct = r#"pub fn build_user() -> User {
    let mut b = UserBuilder::new();
    b.set_name("alice");
    b.set_email("alice@example.com");
    b.set_role("admin");
    b.set_active(true);
    b.build()
}

pub fn build_product() -> Product {
    let mut b = ProductBuilder::new();
    b.set_title("widget");
    b.set_sku("SKU-123");
    b.set_category("hardware");
    b.set_in_stock(true);
    b.build()
}
"#;

    // Short 3-line duplicates are below default `min_lines = 6` / `min_tokens = 40`.
    let rs_short = r"pub fn add_one(x: i32) -> i32 {
    x + 1
}

pub fn inc_val(y: i32) -> i32 {
    y + 1
}
";

    let findings = analyze_tier2(
        vec![
            file_diff_from_versions("src/builders.rs", None, rs_distinct),
            file_diff_from_versions("src/short.rs", None, rs_short),
        ],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&findings, RuleId::CodeDuplicateBlock),
        Vec::<&Finding>::new()
    );

    // Raising `min_lines` via TOML suppresses duplicates shorter than the new threshold.
    let high_threshold_cfg = load_repo_toml(
        r#"
[rules]
"code.duplicate-block" = { severity = "warn", min_lines = 20, min_tokens = 200 }
"#,
    )
    .expect("duplicate threshold config loads");
    let rs_dup = r"pub fn calc_a(price: f64, tier: u8) -> f64 {
    let base = if tier > 2 { price * 0.2 } else { price * 0.1 };
    let capped = base.min(50.0);
    let adjusted = (price - capped).max(0.0);
    let weighted = adjusted * 1.05;
    (weighted * 100.0).round() / 100.0
}

pub fn calc_b(amount: f64, rank: u8) -> f64 {
    let initial = if rank > 2 { amount * 0.2 } else { amount * 0.1 };
    let limited = initial.min(50.0);
    let net = (amount - limited).max(0.0);
    let scaled = net * 1.05;
    (scaled * 100.0).round() / 100.0
}
";
    let suppressed = analyze_tier2(
        vec![file_diff_from_versions("src/calc.rs", None, rs_dup)],
        &high_threshold_cfg,
    );
    assert_eq!(
        findings_for(&suppressed, RuleId::CodeDuplicateBlock),
        Vec::<&Finding>::new()
    );
}

// ===========================================================================
// Graceful Degradation (unsupported extensions, binary, deleted, parse errors)
// ===========================================================================

#[test]
fn ast_runner_and_tier2_gracefully_skip_unsupported_binary_deleted_missing_and_syntax_error_files()
{
    let valid_rs = r"pub fn risky(res: Result<(), &str>) {
    if let Err(_) = res {}
}
";

    let files = vec![
        file_diff_from_versions("docs/notes.txt", None, "hello world\n"),
        FileDiff::new(
            PathBuf::from("assets/logo.png"),
            None,
            FileStatus::Binary,
            Vec::new(),
        ),
        FileDiff::new(
            PathBuf::from("src/removed.rs"),
            None,
            FileStatus::Deleted,
            Vec::new(),
        ),
        // Modified Rust file with no attached content (e.g., StdinPatch).
        FileDiff::new(
            PathBuf::from("src/no_content.rs"),
            None,
            FileStatus::Modified,
            vec![Hunk {
                id: HunkId::compute(Path::new("src/no_content.rs"), 1, 1, 1, 1, &[]),
                header: "@@ -1,1 +1,1 @@".to_owned(),
                section_header: None,
                old_start: 1,
                old_count: 1,
                new_start: 1,
                new_count: 1,
                lines: Vec::new(),
            }],
        ),
        // Syntax-broken Rust file must skip without crashing or emitting false positives.
        file_diff_from_versions("src/broken.rs", None, "pub fn broken( { { { ???\n"),
        // Valid sibling file must still be analyzed normally!
        file_diff_from_versions("src/valid.rs", None, valid_rs),
    ];

    let diff = DiffSet::new("degradation", None, files);
    let registry = LanguageRegistry::shared_defaults().expect("default registry");
    let ast = AstDiffRunner::new(registry).run(&diff);

    assert_eq!(ast.files.len(), 1);
    assert_eq!(ast.files[0].path, Path::new("src/valid.rs"));
    assert_eq!(ast.skipped.len(), 5);
    assert!(ast.skipped.contains(&(
        PathBuf::from("docs/notes.txt"),
        AstSkipReason::UnsupportedLanguage
    )));
    assert!(
        ast.skipped
            .contains(&(PathBuf::from("assets/logo.png"), AstSkipReason::BinaryFile))
    );
    assert!(
        ast.skipped
            .contains(&(PathBuf::from("src/removed.rs"), AstSkipReason::DeletedFile))
    );
    assert!(ast.skipped.contains(&(
        PathBuf::from("src/no_content.rs"),
        AstSkipReason::MissingContent
    )));
    assert!(
        ast.skipped
            .contains(&(PathBuf::from("src/broken.rs"), AstSkipReason::SyntaxErrors))
    );

    let findings = RuleEngine::with_tier2_defaults().analyze(&diff, &Config::default());
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].rule_id, RuleId::ErrSwallowedCatch);
    assert_eq!(findings[0].path, Path::new("src/valid.rs"));
}

// ===========================================================================
// Language Extensibility: custom LanguageSupport unlocks Tier 2 automatically
// ===========================================================================

#[test]
fn custom_language_pack_automatically_unlocks_tier2_rules_without_core_changes() {
    #[derive(Debug)]
    struct CustomDslPack;

    impl LanguageSupport for CustomDslPack {
        fn id(&self) -> &'static str {
            "custom-rust-dsl"
        }

        fn display_name(&self) -> &'static str {
            "Custom Rust DSL"
        }

        fn extensions(&self) -> &'static [&'static str] {
            &["rdsl"]
        }

        fn language(&self) -> Language {
            LanguageRegistry::shared_defaults()
                .expect("defaults")
                .get("rust")
                .expect("rust pack enabled")
                .language()
        }

        fn queries(&self) -> QueryPack {
            LanguageRegistry::shared_defaults()
                .expect("defaults")
                .get("rust")
                .expect("rust pack enabled")
                .queries()
        }
    }

    let mut registry = LanguageRegistry::new();
    registry
        .register(Box::new(CustomDslPack))
        .expect("custom pack registers");

    let before = r"#[test]
fn checks_custom() {
    assert_eq!(1, 1);
    assert!(true);
}
";
    let after = r"#[test]
fn checks_custom() {
    assert_eq!(1, 1);
}

pub fn swallows(r: Result<(), i32>) {
    if let Err(_) = r {}
}
";

    let diff = DiffSet::new(
        "custom-lang",
        None,
        vec![file_diff_from_versions(
            "dsl/spec.rdsl",
            Some(before),
            after,
        )],
    );
    let engine = RuleEngine::with_tier2_defaults().with_language_registry(registry);
    let findings = engine.analyze(&diff, &Config::default());

    assert_eq!(findings_for(&findings, RuleId::TestAssertionDrop).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::ErrSwallowedCatch).len(), 1);
}

// ===========================================================================
// Performance: Combined Tier 1 + Tier 2 < 250ms on 20-file / 1,000-LOC diff
// ===========================================================================

fn build_perf_fixture_file(idx: usize) -> (String, String, String) {
    match idx % 5 {
        0 => {
            let mut before =
                format!("using System;\nnamespace App.Mod{idx};\npublic class Service{idx}\n{{\n");
            for m in 0..10 {
                let _ = write!(
                    before,
                    "    public int Compute{m}(int x)\n    {{\n        var v = x + {m};\n        return v * 2;\n    }}\n"
                );
            }
            before.push_str("}\n");

            let mut after = before.clone();
            let _ = write!(
                after,
                "public class Extra{idx}\n{{\n    public string? TryLoad(string p)\n    {{\n        try {{ return p; }} catch (Exception) {{ return null; }}\n    }}\n}}\n"
            );
            (format!("src/Service{idx}.cs"), before, after)
        }
        1 => {
            let mut before = String::new();
            for m in 0..10 {
                let _ = write!(
                    before,
                    "export function calc_{idx}_{m}(x: number): number {{\n    const base = x + {m};\n    return base * 2;\n}}\n\n"
                );
            }
            let mut after = before.clone();
            let _ = write!(
                after,
                "export function handle_{idx}(x: number): number | null {{\n    try {{ return x; }} catch (e) {{ return null; }}\n}}\n"
            );
            (format!("web/mod_{idx}.ts"), before, after)
        }
        2 => {
            let mut before = String::new();
            for m in 0..10 {
                let _ = write!(
                    before,
                    "pub fn step_{idx}_{m}(x: i32) -> i32 {{\n    let v = x + {m};\n    v * 2\n}}\n\n"
                );
            }
            let mut after = before.clone();
            let _ = write!(
                after,
                "pub fn ignore_{idx}(r: Result<i32, &str>) -> Option<i32> {{\n    match r {{ Ok(v) => Some(v), Err(_) => None }}\n}}\n"
            );
            (format!("src/mod_{idx}.rs"), before, after)
        }
        3 => {
            let mut before = format!("package mod{idx}\n\n");
            for m in 0..10 {
                let _ = write!(
                    before,
                    "func Step{idx}_{m}(x int) int {{\n    v := x + {m}\n    return v * 2\n}}\n\n"
                );
            }
            let mut after = before.clone();
            let _ = write!(
                after,
                "func Load{idx}() *int {{\n    v, err := fetch()\n    if err != nil {{ return nil }}\n    return v\n}}\n"
            );
            (format!("pkg/mod_{idx}.go"), before, after)
        }
        _ => {
            let mut before = String::new();
            for m in 0..10 {
                let _ = write!(
                    before,
                    "def step_{idx}_{m}(x):\n    val = x + {m}\n    return val * 2\n\n"
                );
            }
            let mut after = before.clone();
            let _ = write!(
                after,
                "def load_{idx}():\n    try:\n        return fetch()\n    except Exception:\n        return None\n"
            );
            (format!("app/mod_{idx}.py"), before, after)
        }
    }
}

#[test]
fn combined_tier1_and_tier2_analyzes_20_file_1000_loc_fixture_in_under_250ms() {
    // Ensure one-time grammar query compilation is initialized as in long-lived/CLI runs.
    let _ = LanguageRegistry::shared_defaults().expect("default registry");

    let mut files = Vec::with_capacity(20);
    let mut total_loc = 0usize;

    for idx in 0..20 {
        let (path, before, after) = build_perf_fixture_file(idx);
        total_loc += after.lines().count();
        files.push(file_diff_from_versions(&path, Some(&before), &after));
    }

    assert_eq!(files.len(), 20);
    assert!(
        total_loc >= 1_000,
        "fixture should be >= 1,000 LOC, got {total_loc}"
    );

    let diff = DiffSet::new("perf-20-files-1000-loc", None, files);
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    let start = Instant::now();
    let findings = engine.analyze(&diff, &config);
    let elapsed = start.elapsed();

    assert_eq!(findings_for(&findings, RuleId::ErrSwallowedCatch).len(), 20);
    assert!(
        elapsed.as_millis() < 250,
        "combined Tier 1 + Tier 2 analysis took {}ms (target < 250ms)",
        elapsed.as_millis()
    );
}

// ===========================================================================
// Additional Edge Cases: degraded catch, TS export clause, cyclomatic, ignore/off
// ===========================================================================

#[test]
fn tier2_handles_degraded_catch_ts_named_export_cyclomatic_and_config_suppression() {
    // 1. Degrading an existing logged catch into a silent-default catch fires `err.swallowed-catch`.
    let cs_before = r#"using System;
public class Repo {
    public string? Find(string id) {
        try { return id; }
        catch (Exception ex) {
            _logger.LogError(ex, "failed");
            return null;
        }
    }
}
"#;
    let cs_after = r"using System;
public class Repo {
    public string? Find(string id) {
        try { return id; }
        catch (Exception) {
            return null;
        }
    }
}
";
    let degraded = analyze_tier2(
        vec![file_diff_from_versions(
            "src/Repo.cs",
            Some(cs_before),
            cs_after,
        )],
        &Config::default(),
    );
    assert_eq!(findings_for(&degraded, RuleId::ErrSwallowedCatch).len(), 1);

    // 2. TypeScript named `export { helper }` and removing `private` on a class method fire
    //    `api.visibility-widened` alongside a test edit.
    let ts_before = r"function helper(x: number): number { return x + 1; }
export class Calc {
    private step(x: number): number { return x * 2; }
}
";
    let ts_after = r"function helper(x: number): number { return x + 1; }
export class Calc {
    step(x: number): number { return x * 2; }
}
export { helper };
";
    let ts_test = "it('works', () => { expect(1).toBe(1); });\n";
    let widened = analyze_tier2(
        vec![
            file_diff_from_versions("web/calc.ts", Some(ts_before), ts_after),
            file_diff_from_versions("web/calc.spec.ts", None, ts_test),
        ],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&widened, RuleId::ApiVisibilityWidened).len(),
        2
    );

    // 3. `max_cyclomatic`, `severity = "off"`, and `ignore` globs from layered TOML config.
    let cfg = load_repo_toml(
        r#"
[rules]
"test.assertion-drop" = "off"
"code.complexity-spike" = { severity = "error", max_lines = 100, max_nesting = 10, max_cyclomatic = 3, ignore = ["**/generated/**"] }
"#,
    )
    .expect("suppression config loads");
    let branchy_rs = r"pub fn route(a: bool, b: bool, c: bool) -> i32 {
    if a && b || c {
        1
    } else {
        0
    }
}
";
    let dropped_test_before = "#[test]\nfn t() {\n    assert!(true);\n    assert_eq!(1, 1);\n}\n";
    let dropped_test_after = "#[test]\nfn t() {\n    assert!(true);\n}\n";
    let findings = analyze_tier2(
        vec![
            file_diff_from_versions("src/router.rs", None, branchy_rs),
            file_diff_from_versions("src/generated/router.rs", None, branchy_rs),
            file_diff_from_versions("tests/t.rs", Some(dropped_test_before), dropped_test_after),
        ],
        &cfg,
    );
    assert_eq!(findings_for(&findings, RuleId::TestAssertionDrop).len(), 0);
    let spikes = findings_for(&findings, RuleId::CodeComplexitySpike);
    assert_eq!(spikes.len(), 1);
    assert_eq!(spikes[0].path, Path::new("src/router.rs"));
    assert_eq!(spikes[0].severity, RuleSeverity::Error);
    assert!(
        spikes[0].title.contains("cyclomatic 4 > 3"),
        "{}",
        spikes[0].title
    );
}

// ===========================================================================
// Regression Tests: pure-insertion hunk mapping, overloads, scoped dupes, TS re-exports
// ===========================================================================

#[test]
fn review_regressions_adjacent_catches_overloads_scoped_dupes_and_ts_reexports() {
    // 1. Newly inserted empty catch right next to an existing swallowed catch in the SAME hunk
    //    must still be flagged (pure insertion must not match the existing before catch).
    let ts_catch_before = r"export function run() {
    try { a(); } catch (e) { return null; }
}
";
    let ts_catch_after = r"export function run() {
    try { a(); } catch (e) { return null; }
    try { b(); } catch (e) {}
}
";
    let catch_findings = analyze_tier2(
        vec![file_diff_from_versions(
            "web/adjacent.ts",
            Some(ts_catch_before),
            ts_catch_after,
        )],
        &Config::default(),
    );
    let catches = findings_for(&catch_findings, RuleId::ErrSwallowedCatch);
    assert_eq!(
        catches.len(),
        1,
        "new adjacent catch must fire: {catches:#?}"
    );
    assert_eq!(catches[0].line_start, 3);

    // 2. Adding a same-named method in a NEW class inside a modified file must be detected
    //    as newly added and flagged by `code.duplicate-block` (scope-aware matching).
    let cs_scope_before = r"public class OrderService {
    public decimal Calculate(decimal price, int tier) {
        var baseDiscount = tier > 2 ? price * 0.2m : price * 0.1m;
        var capped = baseDiscount > 50m ? 50m : baseDiscount;
        var adjusted = price - capped;
        if (adjusted < 0m) { adjusted = 0m; }
        return decimal.Round(adjusted, 2);
    }
}
";
    let cs_scope_after = format!(
        "{cs_scope_before}\npublic class InvoiceService {{\n    public decimal Calculate(decimal amount, int level) {{\n        var baseOff = level > 2 ? amount * 0.2m : amount * 0.1m;\n        var limit = baseOff > 50m ? 50m : baseOff;\n        var net = amount - limit;\n        if (net < 0m) {{ net = 0m; }}\n        return decimal.Round(net, 2);\n    }}\n}}\n"
    );
    let dup_findings = analyze_tier2(
        vec![file_diff_from_versions(
            "src/Services.cs",
            Some(cs_scope_before),
            &cs_scope_after,
        )],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&dup_findings, RuleId::CodeDuplicateBlock).len(),
        1,
        "same-named method in new class must be flagged as duplicate"
    );

    // 3. Adding a deeply nested C# method overload with the same `(scope, name)` as an existing
    //    simple overload must still fire `code.complexity-spike` (1-to-1 matching).
    let cs_overload_before = r"public class Processor {
    public int Process(int x) { return x + 1; }
}
";
    let cs_overload_after = r"public class Processor {
    public int Process(int x) { return x + 1; }
    public int Process(int x, bool a, bool b, bool c, bool d, bool e) {
        if (a) { if (b) { if (c) { if (d) { if (e) { return x; } } } } }
        return 0;
    }
}
";
    let overload_findings = analyze_tier2(
        vec![file_diff_from_versions(
            "src/Processor.cs",
            Some(cs_overload_before),
            cs_overload_after,
        )],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&overload_findings, RuleId::CodeComplexitySpike).len(),
        1,
        "newly added complex overload must fire"
    );
}

#[test]
fn review_regressions_ts_reexports_and_nested_inner_fn_visibility() {
    // TypeScript re-export `export { helper } from "./other"` must NOT mark local `helper`
    // or nested inner `inner` as public.
    let ts_reexport_before = r"function helper(x: number): number { return x + 1; }
export function outer(): number {
    function inner(): number { return 1; }
    return helper(inner());
}
";
    let ts_reexport_after = r#"function helper(x: number): number { return x + 1; }
export function outer(): number {
    function inner(): number { return 2; }
    return helper(inner());
}
export { helper } from "./other";
export { inner };
"#;
    let ts_spec = "it('t', () => { expect(1).toBe(1); });\n";
    let reexport_findings = analyze_tier2(
        vec![
            file_diff_from_versions(
                "web/reexport.ts",
                Some(ts_reexport_before),
                ts_reexport_after,
            ),
            file_diff_from_versions("web/reexport.spec.ts", None, ts_spec),
        ],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&reexport_findings, RuleId::ApiVisibilityWidened),
        Vec::<&Finding>::new(),
        "re-export from another module and export matching nested inner fn must not falsely fire"
    );
}

#[test]
fn review_regressions_overload_ordering_for_visibility_and_short_overload_duplicates() {
    // 1. Adding a new `public` C# overload *above* an existing `private` overload alongside a
    //    test change must NOT falsely flag the new overload as widening the existing private one.
    let cs_vis_before = r"public class Billing {
    private decimal Compute(int count) {
        return count * 10m;
    }
}
";
    let cs_vis_after = r"public class Billing {
    public decimal Compute(decimal price, int count) {
        return price * count;
    }

    private decimal Compute(int count) {
        return count * 10m;
    }
}
";
    let cs_test = "using Xunit;\npublic class BillingTests {\n    [Fact] public void T() { Assert.True(true); }\n}\n";
    let vis_findings = analyze_tier2(
        vec![
            file_diff_from_versions("src/Billing.cs", Some(cs_vis_before), cs_vis_after),
            file_diff_from_versions("tests/BillingTests.cs", None, cs_test),
        ],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&vis_findings, RuleId::ApiVisibilityWidened),
        Vec::<&Finding>::new(),
        "new public overload above existing private overload must not falsely fire"
    );

    // 2. Adding a 10-line duplicated overload `Process(decimal, int)` when a short 3-line
    //    `Process(int)` overload already existed in `before` must still fire `code.duplicate-block`
    //    (the short overload must pair with itself rather than being stolen by the new overload).
    let cs_dup_before = r"public class Pipeline {
    public int Process(int x) { return x + 1; }

    public decimal Calculate(decimal price, int tier) {
        var baseDiscount = tier > 2 ? price * 0.2m : price * 0.1m;
        var capped = baseDiscount > 50m ? 50m : baseDiscount;
        var adjusted = price - capped;
        if (adjusted < 0m) { adjusted = 0m; }
        return decimal.Round(adjusted, 2);
    }
}
";
    let cs_dup_after = r"public class Pipeline {
    public int Process(int x) { return x + 1; }

    public decimal Calculate(decimal price, int tier) {
        var baseDiscount = tier > 2 ? price * 0.2m : price * 0.1m;
        var capped = baseDiscount > 50m ? 50m : baseDiscount;
        var adjusted = price - capped;
        if (adjusted < 0m) { adjusted = 0m; }
        return decimal.Round(adjusted, 2);
    }

    public decimal Process(decimal amount, int level) {
        var baseOff = level > 2 ? amount * 0.2m : amount * 0.1m;
        var limit = baseOff > 50m ? 50m : baseOff;
        var net = amount - limit;
        if (net < 0m) { net = 0m; }
        return decimal.Round(net, 2);
    }
}
";
    let dup_findings = analyze_tier2(
        vec![file_diff_from_versions(
            "src/Pipeline.cs",
            Some(cs_dup_before),
            cs_dup_after,
        )],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&dup_findings, RuleId::CodeDuplicateBlock).len(),
        1,
        "newly added long overload duplicating another method must fire even when a short overload existed"
    );
}

// ===========================================================================
// Wave 1 Languages: All 5 Tier 2 AST rules across Java, Kotlin, C/C++, Ruby, PHP, Swift
// ===========================================================================

fn assert_all_five_tier2_rules(
    label: &str,
    src_path: &str,
    src_before: &str,
    src_after: &str,
    test_path: &str,
    test_before: &str,
    test_after: &str,
) {
    let findings = analyze_tier2(
        vec![
            file_diff_from_versions(src_path, Some(src_before), src_after),
            file_diff_from_versions(test_path, Some(test_before), test_after),
        ],
        &Config::default(),
    );
    assert_eq!(
        findings_for(&findings, RuleId::TestAssertionDrop).len(),
        1,
        "{label} assertion-drop"
    );
    assert_eq!(
        findings_for(&findings, RuleId::ErrSwallowedCatch).len(),
        1,
        "{label} swallowed-catch"
    );
    assert_eq!(
        findings_for(&findings, RuleId::ApiVisibilityWidened).len(),
        1,
        "{label} visibility-widened"
    );
    assert_eq!(
        findings_for(&findings, RuleId::CodeComplexitySpike).len(),
        1,
        "{label} complexity-spike"
    );
    assert_eq!(
        findings_for(&findings, RuleId::CodeDuplicateBlock).len(),
        1,
        "{label} duplicate-block"
    );
}

#[test]
fn wave1_java_all_five_tier2_rules() {
    let before = r"public class Billing {
    private int helper(int x) {
        return x + 1;
    }

    public int calcOrder(int price, int tier) {
        int discount = tier > 2 ? price / 5 : price / 10;
        int capped = discount > 50 ? 50 : discount;
        int net = price - capped;
        if (net < 0) {
            net = 0;
        }
        return net + 1;
    }
}
";
    let after = r"public class Billing {
    public int helper(int x) {
        return x + 1;
    }

    public int calcOrder(int price, int tier) {
        int discount = tier > 2 ? price / 5 : price / 10;
        int capped = discount > 50 ? 50 : discount;
        int net = price - capped;
        if (net < 0) {
            net = 0;
        }
        return net + 1;
    }

    public int calcInvoice(int amount, int level) {
        int off = level > 2 ? amount / 5 : amount / 10;
        int limit = off > 50 ? 50 : off;
        int total = amount - limit;
        if (total < 0) {
            total = 0;
        }
        return total + 1;
    }

    public int swallowed(int x) {
        try { return x; } catch (Exception e) { return 0; }
    }

    public int narrowHandled(int x) {
        try { return x; } catch (IllegalArgumentException e) { return 0; }
    }

    public int nested(boolean a, boolean b, boolean c, boolean d, boolean e) {
        if (a) { if (b) { if (c) { if (d) { if (e) { return 1; } } } } }
        return 0;
    }
}
";
    assert_all_five_tier2_rules(
        "java",
        "src/Billing.java",
        before,
        after,
        "tests/BillingTest.java",
        "class BillingTest {\n    @Test void checks() {\n        Assertions.assertEquals(1, 1);\n        Assertions.assertTrue(true);\n    }\n}\n",
        "class BillingTest {\n    @Test void checks() {\n        Assertions.assertEquals(1, 1);\n    }\n}\n",
    );
}

#[test]
fn wave1_kotlin_all_five_tier2_rules() {
    let before = r"class Billing {
    private fun helper(x: Int): Int {
        return x + 1
    }

    fun calcOrder(price: Int, tier: Int): Int {
        val discount = if (tier > 2) price / 5 else price / 10
        val capped = if (discount > 50) 50 else discount
        var net = price - capped
        if (net < 0) {
            net = 0
        }
        return net + 1
    }
}
";
    let after = r"class Billing {
    public fun helper(x: Int): Int {
        return x + 1
    }

    fun calcOrder(price: Int, tier: Int): Int {
        val discount = if (tier > 2) price / 5 else price / 10
        val capped = if (discount > 50) 50 else discount
        var net = price - capped
        if (net < 0) {
            net = 0
        }
        return net + 1
    }

    fun calcInvoice(amount: Int, level: Int): Int {
        val off = if (level > 2) amount / 5 else amount / 10
        val limit = if (off > 50) 50 else off
        var total = amount - limit
        if (total < 0) {
            total = 0
        }
        return total + 1
    }

    fun swallowed(x: Int): Int {
        try { return x } catch (e: Exception) { return 0 }
    }

    fun narrowHandled(x: Int): Int {
        try { return x } catch (e: IllegalArgumentException) { return 0 }
    }

    fun nested(a: Boolean, b: Boolean, c: Boolean, d: Boolean, e: Boolean): Int {
        if (a) { if (b) { if (c) { if (d) { if (e) { return 1 } } } } }
        return 0
    }
}
";
    assert_all_five_tier2_rules(
        "kotlin",
        "src/Billing.kt",
        before,
        after,
        "tests/BillingTest.kt",
        "class BillingTest {\n    @Test fun checks() {\n        assertEquals(1, 1)\n        assertTrue(true)\n    }\n}\n",
        "class BillingTest {\n    @Test fun checks() {\n        assertEquals(1, 1)\n    }\n}\n",
    );
}

#[test]
fn wave1_cpp_all_five_tier2_rules() {
    let before = r"class Billing {
private:
    int helper(int x) {
        return x + 1;
    }
public:
    int calc_order(int price, int tier) {
        int discount = tier > 2 ? price / 5 : price / 10;
        int capped = discount > 50 ? 50 : discount;
        int net = price - capped;
        if (net < 0) {
            net = 0;
        }
        return net + 1;
    }
};
";
    let after = r"class Billing {
public:
    int helper(int x) {
        return x + 1;
    }
    int calc_order(int price, int tier) {
        int discount = tier > 2 ? price / 5 : price / 10;
        int capped = discount > 50 ? 50 : discount;
        int net = price - capped;
        if (net < 0) {
            net = 0;
        }
        return net + 1;
    }
    int calc_invoice(int amount, int level) {
        int off = level > 2 ? amount / 5 : amount / 10;
        int limit = off > 50 ? 50 : off;
        int total = amount - limit;
        if (total < 0) {
            total = 0;
        }
        return total + 1;
    }
    int swallowed(int x) {
        try { return x; } catch (const std::exception&) { return 0; }
    }
    int narrow_handled(int x) {
        try { return x; } catch (const CustomError&) { return 0; }
    }
    int nested(bool a, bool b, bool c, bool d, bool e) {
        if (a) { if (b) { if (c) { if (d) { if (e) { return 1; } } } } }
        return 0;
    }
};
";
    assert_all_five_tier2_rules(
        "cpp",
        "src/billing.cpp",
        before,
        after,
        "tests/billing_test.cpp",
        "TEST(BillingTest, Checks) {\n    EXPECT_EQ(1, 1);\n    ASSERT_TRUE(true);\n}\n",
        "TEST(BillingTest, Checks) {\n    EXPECT_EQ(1, 1);\n}\n",
    );
}

#[test]
fn wave1_ruby_all_five_tier2_rules() {
    let before = r"class Billing
  def calc_order(price, tier)
    discount = tier > 2 ? price / 5 : price / 10
    capped = discount > 50 ? 50 : discount
    net = price - capped
    tax = net > 100 ? net / 20 : 0
    if net < 0
      net = 0
    end
    net + tax + 1
  end

  private

  def helper(x)
    x + 1
  end
end
";
    let after = r"class Billing
  def calc_order(price, tier)
    discount = tier > 2 ? price / 5 : price / 10
    capped = discount > 50 ? 50 : discount
    net = price - capped
    tax = net > 100 ? net / 20 : 0
    if net < 0
      net = 0
    end
    net + tax + 1
  end

  def calc_invoice(amount, level)
    off = level > 2 ? amount / 5 : amount / 10
    limit = off > 50 ? 50 : off
    subtotal = amount - limit
    fee = subtotal > 100 ? subtotal / 20 : 0
    if subtotal < 0
      subtotal = 0
    end
    subtotal + fee + 1
  end

  def helper(x)
    x + 1
  end

  def swallowed(x)
    begin
      x
    rescue StandardError
      nil
    end
  end

  def narrow_handled(x)
    begin
      x
    rescue CustomError
      nil
    end
  end

  def nested(a, b, c, d, e)
    if a; if b; if c; if d; if e; return 1; end; end; end; end; end
    0
  end
end
";
    assert_all_five_tier2_rules(
        "ruby",
        "app/billing.rb",
        before,
        after,
        "spec/billing_spec.rb",
        "it 'checks' do\n  expect(1).to eq(1)\n  expect(true).to be(true)\nend\n",
        "it 'checks' do\n  expect(1).to eq(1)\nend\n",
    );
}

#[test]
fn wave1_php_all_five_tier2_rules() {
    let before = r"<?php
class Billing {
    private function helper(int $x): int {
        return $x + 1;
    }

    public function calcOrder(int $price, int $tier): int {
        $discount = $tier > 2 ? $price / 5 : $price / 10;
        $capped = $discount > 50 ? 50 : $discount;
        $net = $price - $capped;
        if ($net < 0) {
            $net = 0;
        }
        return $net + 1;
    }
}
";
    let after = r"<?php
class Billing {
    public function helper(int $x): int {
        return $x + 1;
    }

    public function calcOrder(int $price, int $tier): int {
        $discount = $tier > 2 ? $price / 5 : $price / 10;
        $capped = $discount > 50 ? 50 : $discount;
        $net = $price - $capped;
        if ($net < 0) {
            $net = 0;
        }
        return $net + 1;
    }

    public function calcInvoice(int $amount, int $level): int {
        $off = $level > 2 ? $amount / 5 : $amount / 10;
        $limit = $off > 50 ? 50 : $off;
        $total = $amount - $limit;
        if ($total < 0) {
            $total = 0;
        }
        return $total + 1;
    }

    public function swallowed(int $x): int {
        try { return $x; } catch (\Throwable $e) { return 0; }
    }

    public function narrowHandled(int $x): int {
        try { return $x; } catch (\DomainException $e) { return 0; }
    }

    public function nested(bool $a, bool $b, bool $c, bool $d, bool $e): int {
        if ($a) { if ($b) { if ($c) { if ($d) { if ($e) { return 1; } } } } }
        return 0;
    }
}
";
    assert_all_five_tier2_rules(
        "php",
        "src/Billing.php",
        before,
        after,
        "tests/BillingTest.php",
        "<?php\nclass BillingTest {\n    public function testChecks(): void {\n        $this->assertSame(1, 1);\n        $this->assertTrue(true);\n    }\n}\n",
        "<?php\nclass BillingTest {\n    public function testChecks(): void {\n        $this->assertSame(1, 1);\n    }\n}\n",
    );
}

#[test]
fn wave1_swift_all_five_tier2_rules() {
    let before = r"public class Billing {
    private func helper(_ x: Int) -> Int {
        return x + 1
    }

    public func calcOrder(_ price: Int, _ tier: Int) -> Int {
        let discount = tier > 2 ? price / 5 : price / 10
        let capped = discount > 50 ? 50 : discount
        var net = price - capped
        if net < 0 {
            net = 0
        }
        return net + 1
    }
}
";
    let after = r"public class Billing {
    public func helper(_ x: Int) -> Int {
        return x + 1
    }

    public func calcOrder(_ price: Int, _ tier: Int) -> Int {
        let discount = tier > 2 ? price / 5 : price / 10
        let capped = discount > 50 ? 50 : discount
        var net = price - capped
        if net < 0 {
            net = 0
        }
        return net + 1
    }

    public func calcInvoice(_ amount: Int, _ level: Int) -> Int {
        let off = level > 2 ? amount / 5 : amount / 10
        let limit = off > 50 ? 50 : off
        var total = amount - limit
        if total < 0 {
            total = 0
        }
        return total + 1
    }

    public func swallowed(_ x: Int) -> Int {
        do { return x } catch { return 0 }
    }

    public func narrowHandled(_ x: Int) -> Int {
        do { return x } catch BillingError.invalid { return 0 }
    }

    public func nested(_ a: Bool, _ b: Bool, _ c: Bool, _ d: Bool, _ e: Bool) -> Int {
        if a { if b { if c { if d { if e { return 1 } } } } }
        return 0
    }
}
";
    assert_all_five_tier2_rules(
        "swift",
        "Sources/Billing.swift",
        before,
        after,
        "Tests/BillingTests.swift",
        "class BillingTests {\n    func testChecks() {\n        XCTAssertEqual(1, 1)\n        XCTAssertTrue(true)\n    }\n}\n",
        "class BillingTests {\n    func testChecks() {\n        XCTAssertEqual(1, 1)\n    }\n}\n",
    );
}

// ===========================================================================
// Wave 2 Languages: All 5 Tier 2 AST rules across F#, Scala, Elixir, Dart, Zig, Lua
// ===========================================================================

#[test]
fn wave2_fsharp_all_five_tier2_rules() {
    let before = r"module Billing

let private helper x =
    x + 1

let calcOrder price tier =
    let discount = if tier > 2 then price / 5 else price / 10
    let capped = if discount > 50 then 50 else discount
    let net = price - capped
    let clamped = if net < 0 then 0 else net
    let fee = clamped / 20
    clamped + fee + 1
";
    let after = r"module Billing

let helper x =
    x + 1

let calcOrder price tier =
    let discount = if tier > 2 then price / 5 else price / 10
    let capped = if discount > 50 then 50 else discount
    let net = price - capped
    let clamped = if net < 0 then 0 else net
    let fee = clamped / 20
    clamped + fee + 1

let calcInvoice amount level =
    let off = if level > 2 then amount / 5 else amount / 10
    let limit = if off > 50 then 50 else off
    let total = amount - limit
    let floor = if total < 0 then 0 else total
    let tax = floor / 20
    floor + tax + 1

let swallowed x =
    try
        x + 1
    with
    | :? System.Exception -> 0

let narrowHandled x =
    try
        x + 1
    with
    | :? System.InvalidOperationException -> 0

let nested a b c d e =
    if a then
        if b then
            if c then
                if d then
                    if e then 1 else 0
                else 0
            else 0
        else 0
    else 0
";
    assert_all_five_tier2_rules(
        "fsharp",
        "src/Billing.fs",
        before,
        after,
        "tests/BillingTests.fs",
        "module BillingTests\n\n[<Fact>]\nlet checks () =\n    Assert.Equal(1, 1)\n    Assert.True(true)\n",
        "module BillingTests\n\n[<Fact>]\nlet checks () =\n    Assert.Equal(1, 1)\n",
    );
}

#[test]
fn wave2_scala_all_five_tier2_rules() {
    let before = r"class Billing {
  private def helper(x: Int): Int = {
    x + 1
  }

  def calcOrder(price: Int, tier: Int): Int = {
    val discount = if (tier > 2) price / 5 else price / 10
    val capped = if (discount > 50) 50 else discount
    val net = price - capped
    val clamped = if (net < 0) 0 else net
    val fee = clamped / 20
    clamped + fee + 1
  }
}
";
    let after = r"class Billing {
  def helper(x: Int): Int = {
    x + 1
  }

  def calcOrder(price: Int, tier: Int): Int = {
    val discount = if (tier > 2) price / 5 else price / 10
    val capped = if (discount > 50) 50 else discount
    val net = price - capped
    val clamped = if (net < 0) 0 else net
    val fee = clamped / 20
    clamped + fee + 1
  }

  def calcInvoice(amount: Int, level: Int): Int = {
    val off = if (level > 2) amount / 5 else amount / 10
    val limit = if (off > 50) 50 else off
    val total = amount - limit
    val floor = if (total < 0) 0 else total
    val tax = floor / 20
    floor + tax + 1
  }

  def swallowed(x: Int): Int = {
    try { x + 1 } catch { case _: Exception => 0 }
  }

  def narrowHandled(x: Int): Int = {
    try { x + 1 } catch { case _: IllegalArgumentException => 0 }
  }

  def nested(a: Boolean, b: Boolean, c: Boolean, d: Boolean, e: Boolean): Int = {
    if (a) { if (b) { if (c) { if (d) { if (e) { 1 } else 0 } else 0 } else 0 } else 0 } else 0
  }
}
";
    assert_all_five_tier2_rules(
        "scala",
        "src/Billing.scala",
        before,
        after,
        "tests/BillingSpec.scala",
        "class BillingSpec {\n  test(\"checks\") {\n    assertEquals(1, 1)\n    assert(true)\n  }\n}\n",
        "class BillingSpec {\n  test(\"checks\") {\n    assertEquals(1, 1)\n  }\n}\n",
    );
}

#[test]
fn wave2_elixir_all_five_tier2_rules() {
    let before = r"defmodule Billing do
  defp helper(x) do
    x + 1
  end

  def calc_order(price, tier) do
    discount = if tier > 2, do: div(price, 5), else: div(price, 10)
    capped = if discount > 50, do: 50, else: discount
    net = price - capped
    clamped = if net < 0, do: 0, else: net
    fee = div(clamped, 20)
    clamped + fee + 1
  end
end
";
    let after = r"defmodule Billing do
  def helper(x) do
    x + 1
  end

  def calc_order(price, tier) do
    discount = if tier > 2, do: div(price, 5), else: div(price, 10)
    capped = if discount > 50, do: 50, else: discount
    net = price - capped
    clamped = if net < 0, do: 0, else: net
    fee = div(clamped, 20)
    clamped + fee + 1
  end

  def calc_invoice(amount, level) do
    off = if level > 2, do: div(amount, 5), else: div(amount, 10)
    limit = if off > 50, do: 50, else: off
    total = amount - limit
    floor = if total < 0, do: 0, else: total
    tax = div(floor, 20)
    floor + tax + 1
  end

  def swallowed(x) do
    try do
      x + 1
    rescue
      _ -> 0
    end
  end

  def narrow_handled(x) do
    try do
      x + 1
    rescue
      ArgumentError -> 0
    end
  end

  def nested(a, b, c, d, e) do
    if a do
      if b do
        if c do
          if d do
            if e do
              1
            end
          end
        end
      end
    end
  end
end
";
    assert_all_five_tier2_rules(
        "elixir",
        "lib/billing.ex",
        before,
        after,
        "test/billing_test.exs",
        "defmodule BillingTest do\n  test \"checks\" do\n    assert 1 == 1\n    assert true\n  end\nend\n",
        "defmodule BillingTest do\n  test \"checks\" do\n    assert 1 == 1\n  end\nend\n",
    );
}

#[test]
fn wave2_dart_all_five_tier2_rules() {
    let before = r"class Billing {
  int _helper(int x) {
    return x + 1;
  }

  int calcOrder(int price, int tier) {
    final discount = tier > 2 ? price ~/ 5 : price ~/ 10;
    final capped = discount > 50 ? 50 : discount;
    var net = price - capped;
    if (net < 0) {
      net = 0;
    }
    return net + 1;
  }
}
";
    let after = r"class Billing {
  int helper(int x) {
    return x + 1;
  }

  int calcOrder(int price, int tier) {
    final discount = tier > 2 ? price ~/ 5 : price ~/ 10;
    final capped = discount > 50 ? 50 : discount;
    var net = price - capped;
    if (net < 0) {
      net = 0;
    }
    return net + 1;
  }

  int calcInvoice(int amount, int level) {
    final off = level > 2 ? amount ~/ 5 : amount ~/ 10;
    final limit = off > 50 ? 50 : off;
    var total = amount - limit;
    if (total < 0) {
      total = 0;
    }
    return total + 1;
  }

  int swallowed(int x) {
    try { return x + 1; } catch (e) { return 0; }
  }

  int narrowHandled(int x) {
    try { return x + 1; } on FormatException catch (e) { return 0; }
  }

  int nested(bool a, bool b, bool c, bool d, bool e) {
    if (a) { if (b) { if (c) { if (d) { if (e) { return 1; } } } } }
    return 0;
  }
}
";
    assert_all_five_tier2_rules(
        "dart",
        "lib/billing.dart",
        before,
        after,
        "test/billing_test.dart",
        "void main() {\n  test('checks', () {\n    expect(1, 1);\n    expect(true, isTrue);\n  });\n}\n",
        "void main() {\n  test('checks', () {\n    expect(1, 1);\n  });\n}\n",
    );
}

#[test]
fn wave2_zig_all_five_tier2_rules() {
    let before = r#"const std = @import("std");

fn helper(x: i32) i32 {
    return x + 1;
}

pub fn calcOrder(price: i32, tier: i32) i32 {
    const discount: i32 = if (tier > 2) @divTrunc(price, 5) else @divTrunc(price, 10);
    const capped: i32 = if (discount > 50) 50 else discount;
    var net: i32 = price - capped;
    if (net < 0) {
        net = 0;
    }
    return net + 1;
}
"#;
    let after = r#"const std = @import("std");

pub fn helper(x: i32) i32 {
    return x + 1;
}

pub fn calcOrder(price: i32, tier: i32) i32 {
    const discount: i32 = if (tier > 2) @divTrunc(price, 5) else @divTrunc(price, 10);
    const capped: i32 = if (discount > 50) 50 else discount;
    var net: i32 = price - capped;
    if (net < 0) {
        net = 0;
    }
    return net + 1;
}

pub fn calcInvoice(amount: i32, level: i32) i32 {
    const off: i32 = if (level > 2) @divTrunc(amount, 5) else @divTrunc(amount, 10);
    const limit: i32 = if (off > 50) 50 else off;
    var total: i32 = amount - limit;
    if (total < 0) {
        total = 0;
    }
    return total + 1;
}

pub fn swallowed(x: i32) i32 {
    const v = parse(x) catch 0;
    return v;
}

pub fn propagated(x: i32) !i32 {
    const v = parse(x) catch |err| return err;
    return v;
}

pub fn nested(a: bool, b: bool, c: bool, d: bool, e: bool) i32 {
    if (a) { if (b) { if (c) { if (d) { if (e) { return 1; } } } } }
    return 0;
}
"#;
    let test_before = r#"const std = @import("std");
test "checks" {
    try std.testing.expectEqual(@as(i32, 1), 1);
    try std.testing.expect(true);
}
"#;
    let test_after = r#"const std = @import("std");
test "checks" {
    try std.testing.expectEqual(@as(i32, 1), 1);
}
"#;
    assert_all_five_tier2_rules(
        "zig",
        "src/billing.zig",
        before,
        after,
        "tests/billing_test.zig",
        test_before,
        test_after,
    );
}

#[test]
fn wave2_lua_all_five_tier2_rules() {
    let before = r"local function helper(x)
  return x + 1
end

function calc_order(price, tier)
  local discount = tier > 2 and (price / 5) or (price / 10)
  local capped = discount > 50 and 50 or discount
  local net = price - capped
  if net < 0 then
    net = 0
  end
  return net + 1
end
";
    let after = r"function helper(x)
  return x + 1
end

function calc_order(price, tier)
  local discount = tier > 2 and (price / 5) or (price / 10)
  local capped = discount > 50 and 50 or discount
  local net = price - capped
  if net < 0 then
    net = 0
  end
  return net + 1
end

function calc_invoice(amount, level)
  local off = level > 2 and (amount / 5) or (amount / 10)
  local limit = off > 50 and 50 or off
  local total = amount - limit
  if total < 0 then
    total = 0
  end
  return total + 1
end

function swallowed(x)
  local ok, val = pcall(helper, x)
  if not ok then
    return 0
  end
  return val
end

function propagated(x)
  local ok, val = pcall(helper, x)
  if not ok then
    error(val)
  end
  return val
end

function nested(a, b, c, d, e)
  if a then
    if b then
      if c then
        if d then
          if e then
            return 1
          end
        end
      end
    end
  end
  return 0
end
";
    assert_all_five_tier2_rules(
        "lua",
        "lua/billing.lua",
        before,
        after,
        "spec/billing_spec.lua",
        "it(\"checks\", function()\n  assert.are.equal(1, 1)\n  assert(true)\nend)\n",
        "it(\"checks\", function()\n  assert.are.equal(1, 1)\nend)\n",
    );
}
