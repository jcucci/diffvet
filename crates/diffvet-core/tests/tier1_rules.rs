//! Integration and fixture tests for the `diffvet-core` smell rule engine and all 7 Tier 1 rules.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use diffvet_core::{
    AnalysisContext, CodePattern, CommentDirective, Config, DiffSet, Finding, LanguageHeuristics,
    LockfileSpec, Rule, RuleCategory, RuleEngine, RuleId, RuleSeverity, parse_unified_diff,
    tier1_rules,
};

fn build_file_diff(path: &str, hunks: &[(u32, u32, &str, &[&str])]) -> String {
    build_file_diff_with_mode(path, FilePatchMode::Modified, hunks)
}

#[derive(Clone, Copy)]
enum FilePatchMode {
    Added,
    Modified,
    Deleted,
}

fn build_file_diff_with_mode(
    path: &str,
    mode: FilePatchMode,
    hunks: &[(u32, u32, &str, &[&str])],
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "diff --git a/{path} b/{path}");
    match mode {
        FilePatchMode::Added => {
            let _ = writeln!(out, "new file mode 100644");
            let _ = writeln!(out, "--- /dev/null");
            let _ = writeln!(out, "+++ b/{path}");
        }
        FilePatchMode::Modified => {
            let _ = writeln!(out, "--- a/{path}");
            let _ = writeln!(out, "+++ b/{path}");
        }
        FilePatchMode::Deleted => {
            let _ = writeln!(out, "deleted file mode 100644");
            let _ = writeln!(out, "--- a/{path}");
            let _ = writeln!(out, "+++ /dev/null");
        }
    }

    for &(old_start, new_start, section, lines) in hunks {
        let old_count = lines
            .iter()
            .filter(|l| l.starts_with(' ') || l.starts_with('-'))
            .count();
        let new_count = lines
            .iter()
            .filter(|l| l.starts_with(' ') || l.starts_with('+'))
            .count();
        if section.is_empty() {
            let _ = writeln!(
                out,
                "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
            );
        } else {
            let _ = writeln!(
                out,
                "@@ -{old_start},{old_count} +{new_start},{new_count} @@ {section}"
            );
        }
        for line in lines {
            let _ = writeln!(out, "{line}");
        }
    }

    out
}

#[cfg(test)]
fn analyze_patch(patch: &str, config: &Config) -> Vec<Finding> {
    let files = parse_unified_diff(patch.as_bytes()).expect("fixture patch must parse");
    let diff = DiffSet::new("fixture", None, files);
    RuleEngine::with_tier1_defaults().analyze(&diff, config)
}

fn findings_for(findings: &[Finding], rule_id: RuleId) -> Vec<&Finding> {
    findings.iter().filter(|f| f.rule_id == rule_id).collect()
}

// ---------------------------------------------------------------------------
// 1. sec.env-or-secret
// ---------------------------------------------------------------------------

#[test]
fn sec_env_or_secret_flags_env_files_and_secret_patterns() {
    let aws_key = concat!("AKIA", "0123456789ABCDEF");
    let gh_token = concat!("ghp_", "9876543210abcdefghij9876543210abcd");
    let stripe_key = concat!("sk_live_", "1234567890abcdef1234567890");
    let pem_header = concat!("-----BEGIN ", "RSA PRIVATE KEY-----");

    let aws_line = format!("+const awsKey = \"{aws_key}\";");
    let gh_line = format!("+const ghToken = \"{gh_token}\";");
    let stripe_line = format!("+const stripe = \"{stripe_key}\";");
    let pem_line = format!("+{pem_header}");

    let patch = [
        build_file_diff_with_mode(
            ".env.local",
            FilePatchMode::Added,
            &[(0, 1, "", &["+APP_ENV=local", "+FEATURE_FLAG=true"])],
        ),
        build_file_diff(
            "src/config.ts",
            &[(
                1,
                1,
                "",
                &[
                    " export const region = \"us-east-1\";",
                    aws_line.as_str(),
                    gh_line.as_str(),
                    stripe_line.as_str(),
                    "+const dbUrl = \"postgres://admin:S3cr3tP4ssw0rd@db.internal:5432/app\";",
                    "+const apiSecret: string = \"LiveSecretValue98765\";",
                ],
            )],
        ),
        build_file_diff_with_mode(
            "certs/dev.pem",
            FilePatchMode::Added,
            &[(0, 1, "", &[pem_line.as_str(), "+MIIEpAIBAAKCAQEA"])],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let sec = findings_for(&findings, RuleId::SecEnvOrSecret);

    assert_eq!(
        sec.len(),
        7,
        "expected .env.local + 5 config secrets + 1 PEM key, got: {sec:#?}"
    );
    assert!(sec.iter().all(|f| f.severity == RuleSeverity::Error));
    assert!(sec.iter().all(|f| !f.remediation_hint.is_empty()));
    assert!(sec.iter().all(|f| f.hunk_id.is_some()));

    assert!(
        sec.iter()
            .any(|f| f.path == Path::new(".env.local") && f.line_start == 1)
    );
    assert!(
        sec.iter()
            .any(|f| f.path == Path::new("src/config.ts") && f.line_start == 2)
    );
    assert!(
        sec.iter()
            .any(|f| f.path == Path::new("src/config.ts") && f.line_start == 3)
    );
    assert!(
        sec.iter()
            .any(|f| f.path == Path::new("src/config.ts") && f.line_start == 4)
    );
    assert!(
        sec.iter()
            .any(|f| f.path == Path::new("src/config.ts") && f.line_start == 5)
    );
    assert!(
        sec.iter()
            .any(|f| f.path == Path::new("src/config.ts") && f.line_start == 6)
    );
    assert!(
        sec.iter()
            .any(|f| f.path == Path::new("certs/dev.pem") && f.line_start == 1)
    );
}

#[test]
fn sec_env_or_secret_allows_templates_placeholders_env_lookups_and_env_deletions() {
    let patch = [
        build_file_diff(
            ".env.example",
            &[(
                1,
                1,
                "",
                &[
                    " APP_ENV=development",
                    "+API_KEY=<YOUR_API_KEY>",
                    "+DATABASE_URL=postgres://user:changeme@localhost:5432/app",
                ],
            )],
        ),
        build_file_diff_with_mode(
            ".env",
            FilePatchMode::Deleted,
            &[(
                1,
                0,
                "",
                &["-API_KEY=old_removed_secret", "-DB_PASS=removed"],
            )],
        ),
        build_file_diff(
            "src/auth.ts",
            &[(
                1,
                1,
                "",
                &[
                    " export function loadAuth() {",
                    "+  const apiKey = process.env.API_KEY;",
                    "+  const passwordError = \"Password is required\";",
                    "+  const apiKeyPlaceholder = \"your_api_key_here\";",
                    "+  const password = \"\";",
                    "+  const secret = \"${APP_SECRET}\";",
                    "   return { apiKey };",
                    " }",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let sec = findings_for(&findings, RuleId::SecEnvOrSecret);
    assert!(sec.is_empty(), "unexpected secret findings: {sec:#?}");
}

// ---------------------------------------------------------------------------
// 2. deps.unexpected-lockfile
// ---------------------------------------------------------------------------

#[test]
fn deps_unexpected_lockfile_flags_all_six_unpaired_lockfiles_and_disjoint_siblings() {
    let patch = [
        build_file_diff(
            "Cargo.lock",
            &[(1, 1, "", &[" version = 4", "+checksum = \"abc\""])],
        ),
        build_file_diff(
            "web/package-lock.json",
            &[(1, 1, "", &[" {", "+  \"lockfileVersion\": 3", " }"])],
        ),
        // Manifest in a disjoint sibling directory must NOT suppress `web/package-lock.json`.
        build_file_diff(
            "api/package.json",
            &[(1, 1, "", &[" {", "+  \"version\": \"1.0.1\"", " }"])],
        ),
        build_file_diff(
            "frontend/pnpm-lock.yaml",
            &[(1, 1, "", &[" lockfileVersion: '9.0'", "+importers: {}"])],
        ),
        build_file_diff(
            "dotnet/packages.lock.json",
            &[(1, 1, "", &[" {", "+  \"version\": 1", " }"])],
        ),
        build_file_diff(
            "py/poetry.lock",
            &[(1, 1, "", &[" [[package]]", "+name = \"httpx\""])],
        ),
        build_file_diff(
            "svc/go.sum",
            &[(
                1,
                1,
                "",
                &[
                    " example.com/a v1.0.0 h1:aaa=",
                    "+example.com/b v1.0.0 h1:bbb=",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let deps = findings_for(&findings, RuleId::DepsUnexpectedLockfile);

    assert_eq!(
        deps.len(),
        6,
        "all 6 unpaired lockfiles must fire: {deps:#?}"
    );
    assert!(deps.iter().all(|f| f.severity == RuleSeverity::Warn));
    let paths: Vec<&Path> = deps.iter().map(|f| f.path.as_path()).collect();
    assert!(paths.contains(&Path::new("Cargo.lock")));
    assert!(paths.contains(&Path::new("web/package-lock.json")));
    assert!(paths.contains(&Path::new("frontend/pnpm-lock.yaml")));
    assert!(paths.contains(&Path::new("dotnet/packages.lock.json")));
    assert!(paths.contains(&Path::new("py/poetry.lock")));
    assert!(paths.contains(&Path::new("svc/go.sum")));
}

#[test]
fn deps_unexpected_lockfile_allows_paired_manifests_and_workspaces() {
    let patch = [
        build_file_diff(
            "Cargo.lock",
            &[(1, 1, "", &[" version = 4", "+name = \"serde\""])],
        ),
        build_file_diff(
            "crates/app/Cargo.toml",
            &[(1, 1, "", &[" [dependencies]", "+serde = \"1\""])],
        ),
        build_file_diff(
            "web/package-lock.json",
            &[(1, 1, "", &[" {", "+  \"lockfileVersion\": 3", " }"])],
        ),
        build_file_diff(
            "web/package.json",
            &[(1, 1, "", &[" {", "+  \"dependencies\": {}", " }"])],
        ),
        build_file_diff(
            "pnpm-lock.yaml",
            &[(1, 1, "", &[" lockfileVersion: '9.0'", "+importers: {}"])],
        ),
        build_file_diff(
            "src/MyApp/packages.lock.json",
            &[(1, 1, "", &[" {", "+  \"version\": 1", " }"])],
        ),
        build_file_diff(
            "Directory.Packages.props",
            &[(
                1,
                1,
                "",
                &[
                    " <Project>",
                    "+  <PackageVersion Include=\"Serilog\" Version=\"4.0.0\" />",
                    " </Project>",
                ],
            )],
        ),
        build_file_diff(
            "py/poetry.lock",
            &[(1, 1, "", &[" [[package]]", "+name = \"pydantic\""])],
        ),
        build_file_diff(
            "py/pyproject.toml",
            &[(
                1,
                1,
                "",
                &[" [tool.poetry.dependencies]", "+pydantic = \"^2.0\""],
            )],
        ),
        build_file_diff(
            "svc/go.sum",
            &[(
                1,
                1,
                "",
                &[
                    " example.com/a v1.0.0 h1:aaa=",
                    "+example.com/b v1.0.0 h1:bbb=",
                ],
            )],
        ),
        build_file_diff(
            "svc/go.mod",
            &[(
                1,
                1,
                "",
                &[" module example.com/svc", "+require example.com/b v1.0.0"],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let deps = findings_for(&findings, RuleId::DepsUnexpectedLockfile);
    assert!(deps.is_empty(), "paired lockfiles must not fire: {deps:#?}");
}

// ---------------------------------------------------------------------------
// 3. log.removed-logging
// ---------------------------------------------------------------------------

#[test]
fn log_removed_logging_flags_deleted_structured_loggers_across_languages() {
    let patch = [
        build_file_diff(
            "src/OrderService.cs",
            &[(
                10,
                10,
                "public class OrderService",
                &[
                    "     public void Process(int id)",
                    "     {",
                    "-        _logger.LogError(\"Order {Id} failed\", id);",
                    "         Handle(id);",
                    "     }",
                ],
            )],
        ),
        build_file_diff(
            "src/billing.ts",
            &[(
                4,
                4,
                "export function charge(userId: string) {",
                &[
                    "-  logger.warn({ userId }, \"charge retry\");",
                    "   return submit(userId);",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "src/worker.rs",
            &[(
                20,
                20,
                "pub fn run() {",
                &[
                    "-    tracing::error!(job_id = 42, \"job crashed\");",
                    "     cleanup();",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "app/sync.py",
            &[(
                8,
                8,
                "def sync():",
                &["-    logging.error(\"sync failed\")", "     return False"],
            )],
        ),
        build_file_diff(
            "pkg/server.go",
            &[(
                15,
                15,
                "func serve() {",
                &["-    slog.Error(\"listener stopped\")", "     return", " }"],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let removed = findings_for(&findings, RuleId::LogRemovedLogging);

    assert_eq!(
        removed.len(),
        5,
        "expected 5 removed logging findings: {removed:#?}"
    );
    assert!(removed.iter().all(|f| f.severity == RuleSeverity::Warn));
    assert!(removed.iter().all(|f| f.hunk_id.is_some()));
}

#[test]
fn log_removed_logging_ignores_replacements_debug_prints_tests_comments_and_deleted_files() {
    let patch = [
        build_file_diff(
            "src/billing.ts",
            &[(
                4,
                4,
                "export function charge(userId: string) {",
                &[
                    "-  logger.info(\"charging user\");",
                    "+  logger.info({ userId }, \"charging user\");",
                    "-  console.log(\"temp debug\");",
                    "-  // logger.error(\"commented out\");",
                    "   return submit(userId);",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "src/billing.test.ts",
            &[(
                1,
                1,
                "",
                &[
                    "-logger.info(\"test helper log\");",
                    " expect(true).toBe(true);",
                ],
            )],
        ),
        build_file_diff_with_mode(
            "src/old_worker.rs",
            FilePatchMode::Deleted,
            &[(
                1,
                0,
                "",
                &[
                    "-pub fn legacy() {",
                    "-    tracing::info!(\"shutting down\");",
                    "-}",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let removed = findings_for(&findings, RuleId::LogRemovedLogging);
    assert!(
        removed.is_empty(),
        "unexpected removed-logging findings: {removed:#?}"
    );
}

// ---------------------------------------------------------------------------
// 4. log.verbose-debug
// ---------------------------------------------------------------------------

#[test]
fn log_verbose_debug_flags_bursts_in_hunks_and_across_file_and_respects_threshold() {
    let patch = [
        build_file_diff(
            "src/checkout.ts",
            &[(
                10,
                10,
                "export function checkout(cart: Cart) {",
                &[
                    "+  console.log(\"step 1\", cart.id);",
                    "+  console.log(\"step 2\", cart.items.length);",
                    "+  console.debug(\"step 3\", cart.total);",
                    "   return finalize(cart);",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "src/parser.rs",
            &[
                (1, 1, "", &[" pub fn a() {", "+    dbg!(1);", " }"]),
                (
                    20,
                    21,
                    "",
                    &[" pub fn b() {", "+    println!(\"b\");", " }"],
                ),
                (
                    40,
                    42,
                    "",
                    &[" pub fn c() {", "+    println!(\"c\");", " }"],
                ),
            ],
        ),
        build_file_diff(
            "src/Service.cs",
            &[(
                5,
                5,
                "public class Service {",
                &[
                    "+    Debug.WriteLine(\"a\");",
                    "+    Debug.WriteLine(\"b\");",
                    "+    Debug.WriteLine(\"c\");",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "app/etl.py",
            &[(
                1,
                1,
                "",
                &[
                    " def run():",
                    "+    print(\"start\")",
                    "+    print(\"middle\")",
                    "+    print(\"end\")",
                    "     return True",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let verbose = findings_for(&findings, RuleId::LogVerboseDebug);

    assert_eq!(
        verbose.len(),
        4,
        "expected 4 verbose-debug bursts: {verbose:#?}"
    );
    assert!(verbose.iter().all(|f| f.severity == RuleSeverity::Warn));
    let checkout = verbose
        .iter()
        .find(|f| f.path == Path::new("src/checkout.ts"))
        .expect("checkout burst finding");
    assert_eq!(checkout.line_start, 10);
    assert_eq!(checkout.line_end, 12);

    // Raising min_added_calls to 4 suppresses all 3-call bursts.
    let higher_cfg = Config::from_toml_str(
        r#"
[rules]
"log.verbose-debug" = { severity = "warn", min_added_calls = 4 }
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    let higher_findings = analyze_patch(&patch, &higher_cfg);
    assert_eq!(
        findings_for(&higher_findings, RuleId::LogVerboseDebug),
        Vec::<&Finding>::new()
    );
}

#[test]
fn log_verbose_debug_ignores_below_threshold_tests_cfg_test_docs_and_non_print_idents() {
    let patch = [
        build_file_diff(
            "src/small.ts",
            &[(
                1,
                1,
                "",
                &[
                    " export function small() {",
                    "+  console.log(\"one\");",
                    "+  console.log(\"two\");",
                    "   return 1;",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "src/small.test.ts",
            &[(
                1,
                1,
                "",
                &[
                    " test(\"debug\", () => {",
                    "+  console.log(1);",
                    "+  console.log(2);",
                    "+  console.log(3);",
                    "+  console.log(4);",
                    " });",
                ],
            )],
        ),
        build_file_diff(
            "src/lib.rs",
            &[(
                50,
                50,
                "",
                &[
                    "+#[cfg(test)]",
                    " mod tests {",
                    "+    println!(\"a\");",
                    "+    println!(\"b\");",
                    "+    dbg!(3);",
                    " }",
                ],
            )],
        ),
        build_file_diff(
            "app/helpers.py",
            &[(
                1,
                1,
                "",
                &[
                    "+def print(x):",
                    "+    return x",
                    "+fingerprint(1)",
                    "+writer.print(2)",
                    "+imprint(3)",
                ],
            )],
        ),
        build_file_diff(
            "README.md",
            &[(
                1,
                1,
                "",
                &[
                    " # Docs",
                    "+console.log(1)",
                    "+console.log(2)",
                    "+console.log(3)",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let verbose = findings_for(&findings, RuleId::LogVerboseDebug);
    assert!(
        verbose.is_empty(),
        "unexpected verbose-debug findings: {verbose:#?}"
    );
}

// ---------------------------------------------------------------------------
// 5. lint.suppression-added
// ---------------------------------------------------------------------------

#[test]
fn lint_suppression_added_flags_all_supported_suppression_markers() {
    let patch = [
        build_file_diff(
            "src/App.cs",
            &[(
                1,
                1,
                "",
                &[
                    "+#pragma warning disable CS0168",
                    "+[SuppressMessage(\"Style\", \"IDE0059\")]",
                    " public class App {}",
                ],
            )],
        ),
        build_file_diff(
            "src/app.ts",
            &[(
                1,
                1,
                "",
                &[
                    "+// @ts-ignore",
                    "+// @ts-expect-error legacy type mismatch",
                    "+// eslint-disable-next-line @typescript-eslint/no-explicit-any",
                    " export const value = 1;",
                ],
            )],
        ),
        build_file_diff(
            "src/lib.rs",
            &[(
                1,
                1,
                "",
                &[
                    "+#![allow(missing_docs)]",
                    "+#[allow(clippy::too_many_arguments)]",
                    " pub fn run() {}",
                ],
            )],
        ),
        build_file_diff(
            "app/main.py",
            &[(1, 1, "", &["+import os  # noqa: F401", " x = 1"])],
        ),
        build_file_diff(
            "pkg/main.go",
            &[(
                1,
                1,
                "",
                &["+var unused = 1 //nolint:unused", " func main() {}"],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let lint = findings_for(&findings, RuleId::LintSuppressionAdded);

    assert_eq!(
        lint.len(),
        9,
        "expected 9 lint suppression findings: {lint:#?}"
    );
    assert!(lint.iter().all(|f| f.severity == RuleSeverity::Warn));
}

#[test]
fn lint_suppression_added_ignores_expect_reindent_docs_and_plain_identifiers() {
    let patch = [
        build_file_diff(
            "src/lib.rs",
            &[(
                1,
                1,
                "",
                &[
                    "+#[expect(clippy::cast_possible_truncation, reason = \"bounded\")]",
                    "-#[allow(dead_code)]",
                    "+    #[allow(dead_code)]",
                    " pub fn keep() {}",
                ],
            )],
        ),
        build_file_diff(
            "src/app.ts",
            &[(
                1,
                1,
                "",
                &[
                    "+/* eslint-enable no-console */",
                    "+const label = \"do not use eslint-disable here\";",
                    "+const noqaCount = 0;",
                ],
            )],
        ),
        build_file_diff(
            "docs/guide.md",
            &[(
                1,
                1,
                "",
                &[" # Guide", "+Avoid `#[allow(dead_code)]` and `//nolint`."],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let lint = findings_for(&findings, RuleId::LintSuppressionAdded);
    assert!(
        lint.is_empty(),
        "unexpected lint-suppression findings: {lint:#?}"
    );
}

// ---------------------------------------------------------------------------
// 6. code.stub-or-sleep
// ---------------------------------------------------------------------------

#[test]
fn code_stub_or_sleep_flags_stubs_and_sleep_hacks() {
    let patch = [
        build_file_diff(
            "src/Worker.cs",
            &[(
                1,
                1,
                "",
                &[
                    "+// TODO: handle retry backoff",
                    "+throw new NotImplementedException();",
                    "+await Task.Delay(500);",
                    "+Thread.Sleep(250);",
                ],
            )],
        ),
        build_file_diff(
            "src/lib.rs",
            &[(
                1,
                1,
                "",
                &["+// FIXME race condition", "+todo!(\"implement parser\")"],
            )],
        ),
        build_file_diff("app/retry.py", &[(1, 1, "", &["+time.sleep(1.5)"])]),
        build_file_diff(
            "web/poll.ts",
            &[(1, 1, "", &["+setTimeout(() => refresh(), 1000);"])],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let stubs = findings_for(&findings, RuleId::CodeStubOrSleep);

    assert_eq!(stubs.len(), 8, "expected 8 stub/sleep findings: {stubs:#?}");
    assert!(stubs.iter().all(|f| f.severity == RuleSeverity::Warn));
}

#[test]
fn code_stub_or_sleep_ignores_domain_identifiers_reindents_comments_and_docs() {
    let patch = [
        build_file_diff(
            "src/todos.rs",
            &[(
                1,
                1,
                "",
                &[
                    "+// Handle todo items cleanly",
                    "+// Never call Thread.Sleep(100) or todo!() here",
                    "+pub struct TodoItem { pub title: String }",
                    "-// TODO: existing item",
                    "+    // TODO: existing item",
                ],
            )],
        ),
        build_file_diff(
            "README.md",
            &[(1, 1, "", &[" # Notes", "+TODO: document Task.Delay"])],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let stubs = findings_for(&findings, RuleId::CodeStubOrSleep);
    assert!(
        stubs.is_empty(),
        "unexpected stub/sleep findings: {stubs:#?}"
    );
}

// ---------------------------------------------------------------------------
// 7. test.skipped-or-disabled
// ---------------------------------------------------------------------------

#[test]
fn test_skipped_or_disabled_flags_all_language_skip_markers() {
    let patch = [
        build_file_diff(
            "tests/OrderTests.cs",
            &[(
                1,
                1,
                "",
                &[
                    "+[Fact(Skip = \"flaky on CI\")]",
                    "+[Ignore(\"pending migration\")]",
                    " public void ProcessesOrder() {}",
                ],
            )],
        ),
        build_file_diff(
            "tests/app.test.ts",
            &[(
                1,
                1,
                "",
                &[
                    "+it.skip(\"renders modal\", () => {});",
                    "+describe.skip(\"checkout\", () => {});",
                    "+xit(\"handles refund\", () => {});",
                ],
            )],
        ),
        build_file_diff(
            "src/lib.rs",
            &[(
                10,
                10,
                "",
                &["+#[ignore = \"slow\"]", " #[test]", " fn runs_check() {}"],
            )],
        ),
        build_file_diff(
            "tests/test_api.py",
            &[(
                1,
                1,
                "",
                &[
                    "+@pytest.mark.skip(reason=\"broken\")",
                    " def test_health():",
                    "     assert True",
                ],
            )],
        ),
        build_file_diff(
            "pkg/api_test.go",
            &[(
                1,
                1,
                "",
                &[
                    " func TestApi(t *testing.T) {",
                    "+    t.Skip(\"temporarily disabled\")",
                    " }",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let skipped = findings_for(&findings, RuleId::TestSkippedOrDisabled);

    assert_eq!(
        skipped.len(),
        8,
        "expected 8 skipped-test findings: {skipped:#?}"
    );
    assert!(skipped.iter().all(|f| f.severity == RuleSeverity::Error));
}

#[test]
fn test_skipped_or_disabled_ignores_pagination_iterators_comments_reindents_and_docs() {
    let patch = [
        build_file_diff(
            "src/Query.cs",
            &[(
                1,
                1,
                "",
                &["+var page = new PageRequest { Skip = 20, Take = 10 };"],
            )],
        ),
        build_file_diff(
            "src/iter.rs",
            &[(
                1,
                1,
                "",
                &[
                    "+let tail: Vec<_> = items.iter().skip(2).collect();",
                    "+// Do not add #[ignore] on flaky tests",
                    "-#[ignore]",
                    "+    #[ignore]",
                ],
            )],
        ),
        build_file_diff(
            "docs/testing.md",
            &[(
                1,
                1,
                "",
                &[
                    " # Testing",
                    "+Never commit `it.skip(...)` or `@pytest.mark.skip`.",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let skipped = findings_for(&findings, RuleId::TestSkippedOrDisabled);
    assert!(
        skipped.is_empty(),
        "unexpected skipped-test findings: {skipped:#?}"
    );
}

// ---------------------------------------------------------------------------
// Config overrides, `off` disabling, per-rule ignore globs, & RuleEngine API
// ---------------------------------------------------------------------------

#[test]
fn engine_respects_toml_severity_overrides_off_disabling_and_path_ignore_globs() {
    let patch = [
        build_file_diff(
            "scripts/debug.ts",
            &[(
                1,
                1,
                "",
                &[
                    "+console.log(1);",
                    "+console.log(2);",
                    "+console.log(3);",
                    "+// TODO: clean up script",
                ],
            )],
        ),
        build_file_diff(
            "src/app.ts",
            &[(
                1,
                1,
                "",
                &[
                    "+console.log(1);",
                    "+console.log(2);",
                    "+console.log(3);",
                    "+// TODO: fix production bug",
                ],
            )],
        ),
        build_file_diff(
            "tests/app.test.ts",
            &[(1, 1, "", &["+it.skip(\"disabled test\", () => {});"])],
        ),
    ]
    .concat();

    let config = Config::from_toml_str(
        r#"
[rules]
"log.verbose-debug" = { severity = "error", ignore = ["scripts/**"] }
"code.stub-or-sleep" = { severity = "info", ignore = ["scripts/**"] }
"test.skipped-or-disabled" = "off"
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("config must parse");

    let findings = analyze_patch(&patch, &config);

    // `test.skipped-or-disabled` is off -> zero findings.
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled),
        Vec::<&Finding>::new()
    );

    // `scripts/debug.ts` is suppressed by `ignore = ["scripts/**"]`.
    assert!(
        findings
            .iter()
            .all(|f| f.path != Path::new("scripts/debug.ts"))
    );

    // `src/app.ts` retains findings with overridden severities.
    let verbose = findings_for(&findings, RuleId::LogVerboseDebug);
    assert_eq!(verbose.len(), 1);
    assert_eq!(verbose[0].path, Path::new("src/app.ts"));
    assert_eq!(verbose[0].severity, RuleSeverity::Error);

    let stubs = findings_for(&findings, RuleId::CodeStubOrSleep);
    assert_eq!(stubs.len(), 1);
    assert_eq!(stubs[0].path, Path::new("src/app.ts"));
    assert_eq!(stubs[0].severity, RuleSeverity::Info);
}

#[test]
fn engine_registers_custom_rules_and_enforces_ignore_globs_centrally() {
    struct DummyRule;

    impl Rule for DummyRule {
        fn id(&self) -> RuleId {
            RuleId::CodeStubOrSleep
        }

        fn category(&self) -> RuleCategory {
            RuleCategory::Shortcut
        }

        fn default_remediation_hint(&self) -> &'static str {
            "Fix dummy finding."
        }

        fn analyze(&self, _ctx: &AnalysisContext<'_>) -> Vec<Finding> {
            vec![
                Finding {
                    rule_id: self.id().into(),
                    severity: RuleSeverity::Warn,
                    path: PathBuf::from("ignored/file.rs"),
                    line_start: 1,
                    line_end: 1,
                    title: "Ignored".to_owned(),
                    explanation: "Should be filtered by engine".to_owned(),
                    remediation_hint: self.default_remediation_hint().to_owned(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
                Finding {
                    rule_id: self.id().into(),
                    severity: RuleSeverity::Warn,
                    path: PathBuf::from("src/kept.rs"),
                    line_start: 5,
                    line_end: 5,
                    title: "Kept".to_owned(),
                    explanation: "Should be preserved".to_owned(),
                    remediation_hint: self.default_remediation_hint().to_owned(),
                    hunk_id: None,
                    analyzer: None,
                    category: None,
                },
            ]
        }
    }

    let config = Config::from_toml_str(
        r#"
[rules]
"code.stub-or-sleep" = { severity = "error", ignore = ["ignored/**"] }
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");

    let mut engine = RuleEngine::new(Vec::new());
    engine.register(Box::new(DummyRule));
    let findings = engine.analyze(&DiffSet::new("empty", None, Vec::new()), &config);

    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].path, Path::new("src/kept.rs"));
    assert_eq!(findings[0].severity, RuleSeverity::Error);
}

#[test]
fn all_tier1_rules_expose_unique_ids_categories_and_remediation_hints() {
    let rules = tier1_rules();
    assert_eq!(rules.len(), 7);
    for rule in &rules {
        assert_ne!(rule.default_remediation_hint().trim(), "");
        assert_ne!(rule.category().as_str(), "");
        assert_ne!(rule.default_severity(), RuleSeverity::Off);
    }
}

// ---------------------------------------------------------------------------
// Performance target: < 50ms on a 20-file / 1,000-LOC fixture diff
// ---------------------------------------------------------------------------

#[test]
fn analyzes_20_file_1000_loc_fixture_diff_in_under_50ms() {
    let mut patch = String::with_capacity(64 * 1024);
    let extensions = ["rs", "ts", "cs", "py", "go"];

    for file_idx in 0..20 {
        let ext = extensions[file_idx % extensions.len()];
        let file_path = format!("src/module_{file_idx:02}/service_{file_idx:02}.{ext}");
        let _ = writeln!(patch, "diff --git a/{file_path} b/{file_path}");
        let _ = writeln!(patch, "--- a/{file_path}");
        let _ = writeln!(patch, "+++ b/{file_path}");
        let _ = writeln!(patch, "@@ -1,5 +1,55 @@");
        for ctx_line in 0..5 {
            let _ = writeln!(patch, " // context line {ctx_line}");
        }
        for line_idx in 0..50 {
            match (file_idx, line_idx) {
                (0, 10) => {
                    let _ = writeln!(patch, "+// TODO: optimize batching");
                }
                (1, 10..=12) => {
                    let _ = writeln!(patch, "+console.log(\"trace {line_idx}\");");
                }
                (2, 10) => {
                    let _ = writeln!(patch, "+#pragma warning disable CS0168");
                }
                _ => {
                    let _ = writeln!(
                        patch,
                        "+let computed_value_{file_idx}_{line_idx} = process_record({file_idx}, {line_idx});"
                    );
                }
            }
        }
    }

    let files = parse_unified_diff(patch.as_bytes()).expect("perf patch parses");
    let diff = DiffSet::new("perf-fixture", None, files);
    assert_eq!(diff.file_count(), 20);
    assert_eq!(diff.total_additions(), 1_000);

    let engine = RuleEngine::with_tier1_defaults();
    let config = Config::default();

    let start = Instant::now();
    let findings = engine.analyze(&diff, &config);
    let elapsed = start.elapsed();

    assert!(
        findings.len() >= 3,
        "expected seeded findings across 20-file fixture, got {}",
        findings.len()
    );
    assert!(
        elapsed.as_millis() < 50,
        "expected < 50ms analysis on 20-file / 1,000-LOC diff, took {elapsed:?}"
    );
}

// ---------------------------------------------------------------------------
// Review-fix regression tests
// ---------------------------------------------------------------------------

#[test]
fn single_quoted_strings_and_inline_block_comments_do_not_break_rules() {
    let patch = [
        build_file_diff(
            "app/check.py",
            &[(1, 1, "", &["+msg = 'hello # world'  # noqa: E501"])],
        ),
        build_file_diff(
            "web/client.ts",
            &[(
                1,
                1,
                "",
                &[
                    "+fetch('https://example.com/TODO'); setTimeout(() => retry(), 500);",
                    "+const safeUrl = 'https://example.com/TODO';",
                    "+/* flaky */ it.skip('retries request', () => {});",
                ],
            )],
        ),
        build_file_diff(
            "src/Worker.cs",
            &[(1, 1, "", &["+/* hack */ Thread.Sleep(250);"])],
        ),
        build_file_diff(
            "src/service.ts",
            &[(
                1,
                1,
                "",
                &[
                    "-/* audit */ logger.error('payment failed');",
                    " processPayment();",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());

    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        1
    );
    let stubs = findings_for(&findings, RuleId::CodeStubOrSleep);
    assert_eq!(
        stubs.len(),
        2,
        "expected setTimeout + Thread.Sleep, no URL TODO: {stubs:#?}"
    );
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        1
    );
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 1);
}

#[test]
fn sec_env_or_secret_catches_namespaced_lhs_unquoted_configs_and_ignores_sk_slugs() {
    let patch = [
        build_file_diff(
            "src/config.rs",
            &[(
                1,
                1,
                "",
                &[
                    "+Config::api_key = \"LiveSecretValue98765\";",
                    "+let x = Config::new(); api_key = \"AnotherLiveSecret99\";",
                    "+let slug = \"sk-localization-provider-config\";",
                ],
            )],
        ),
        build_file_diff(
            ".env.example",
            &[(
                1,
                1,
                "",
                &[
                    "+DB_PASSWORD=RealProdPass99!",
                    "+SAFE_PASSWORD=<YOUR_PASSWORD>",
                ],
            )],
        ),
        build_file_diff(
            "config/app.yaml",
            &[(
                1,
                1,
                "",
                &[
                    "+api_secret: RealProdSecret99!",
                    "+api_key: your_api_key_here",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    let sec = findings_for(&findings, RuleId::SecEnvOrSecret);
    assert_eq!(
        sec.len(),
        4,
        "expected 2 Rust + 1 .env.example + 1 YAML secrets: {sec:#?}"
    );
}

#[test]
fn multi_attribute_lines_and_production_stems_ending_in_tests_are_handled() {
    let patch = [
        build_file_diff(
            "src/lib.rs",
            &[(
                1,
                1,
                "",
                &[
                    "+#[inline] #[allow(dead_code)]",
                    "+#[test] #[ignore]",
                    " fn demo() {}",
                ],
            )],
        ),
        build_file_diff(
            "tests/Suite.cs",
            &[(
                1,
                1,
                "",
                &[
                    "+[Test, Ignore(\"flaky\")]",
                    "+[Test] [Ignore]",
                    " public void Runs() {}",
                ],
            )],
        ),
        build_file_diff(
            "src/contests.ts",
            &[(
                1,
                1,
                "",
                &["+console.log(1);", "+console.log(2);", "+console.log(3);"],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        1
    );
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        3
    );
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 1);
}

#[test]
fn top_of_file_cfg_test_use_does_not_suppress_production_rust_rules() {
    let patch = build_file_diff(
        "src/engine.rs",
        &[
            (1, 1, "", &["+#[cfg(test)]", "+use crate::mock::FakeClock;"]),
            (
                20,
                22,
                "pub fn execute() {",
                &[
                    "-    tracing::error!(\"execution failed\");",
                    "+    println!(\"a\");",
                    "+    println!(\"b\");",
                    "+    println!(\"c\");",
                    " }",
                ],
            ),
        ],
    );

    let mut files = parse_unified_diff(patch.as_bytes()).expect("patch parses");
    let mut after = String::from("#[cfg(test)]\nuse crate::mock::FakeClock;\n");
    for _ in 0..25 {
        after.push_str("// prod line\n");
    }
    after.push_str("#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n");
    files[0].set_contents(None, Some(after.into_bytes()));

    let diff = DiffSet::new("fixture", None, files);
    let findings = RuleEngine::with_tier1_defaults().analyze(&diff, &Config::default());

    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 1);
}

#[test]
fn root_anchored_ignore_glob_does_not_suppress_nested_files() {
    let patch = [
        build_file_diff("root.ts", &[(1, 1, "", &["+// TODO: root"])]),
        build_file_diff("src/root.ts", &[(1, 1, "", &["+// TODO: nested"])]),
    ]
    .concat();

    let config = Config::from_toml_str(
        r#"
[rules]
"code.stub-or-sleep" = { severity = "warn", ignore = ["/*.ts"] }
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");

    let findings = analyze_patch(&patch, &config);
    let stubs = findings_for(&findings, RuleId::CodeStubOrSleep);
    assert_eq!(stubs.len(), 1);
    assert_eq!(stubs[0].path, Path::new("src/root.ts"));
}

// ---------------------------------------------------------------------------
// Extensibility: custom LanguageHeuristics, LockfileSpec, isolation, & replace
// ---------------------------------------------------------------------------

#[test]
fn registering_custom_language_profile_and_lockfile_extends_all_tier1_rules() {
    const RUBY_DEBUG: &[CodePattern] = &[
        CodePattern::leading("puts", "puts "),
        CodePattern::leading("pp", "pp "),
    ];
    const RUBY_SUPPRESSIONS: &[CommentDirective] = &[CommentDirective::leading(
        "rubocop:disable",
        "#",
        "rubocop:disable",
    )];
    const RUBY_SLEEPS: &[CodePattern] = &[CodePattern::leading("sleep", "sleep(")];
    const RUBY_SKIPS: &[CodePattern] = &[CodePattern::call_or_member("xit", "xit")];

    let ruby_profile = LanguageHeuristics::new("ruby", &["rb", "rake"])
        .with_filenames(&["Rakefile"])
        .with_debug_logs(RUBY_DEBUG)
        .with_comment_suppressions(RUBY_SUPPRESSIONS)
        .with_sleeps(RUBY_SLEEPS)
        .with_test_skips(RUBY_SKIPS);

    let gemfile_lock = LockfileSpec {
        lockfile_name: "Gemfile.lock",
        expected_manifests_description: "`Gemfile` or `*.gemspec`",
        manifest_names: &["Gemfile"],
        manifest_extensions: &["gemspec"],
        ancestor_manifests: &[],
        allow_descendant_manifests: true,
    };

    let patch = [
        build_file_diff(
            "app/billing.rb",
            &[(
                1,
                1,
                "",
                &[
                    "-Rails.logger.error('charge failed')",
                    "+puts 'step 1'",
                    "+puts 'step 2'",
                    "+pp payload",
                    "+x = 1 # rubocop:disable Metrics/AbcSize",
                    "+sleep(0.5)",
                ],
            )],
        ),
        build_file_diff(
            "spec/billing_spec.rb",
            &[(1, 1, "", &["+xit('retries payment') do; end"])],
        ),
        build_file_diff("Gemfile.lock", &[(1, 1, "", &[" GEM", "+  specs:"])]),
    ]
    .concat();

    let files = parse_unified_diff(patch.as_bytes()).expect("patch parses");
    let diff = DiffSet::new("ruby-fixture", None, files);

    let mut engine = RuleEngine::with_tier1_defaults();
    engine.register_language(ruby_profile);
    engine.register_lockfile(gemfile_lock);

    let findings = engine.analyze(&diff, &Config::default());

    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 1);
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        1
    );
    assert_eq!(findings_for(&findings, RuleId::CodeStubOrSleep).len(), 1);
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        1
    );
    assert_eq!(
        findings_for(&findings, RuleId::DepsUnexpectedLockfile).len(),
        1
    );

    // Pairing with a `.gemspec` suppresses `Gemfile.lock`.
    let paired_patch = [
        build_file_diff("Gemfile.lock", &[(1, 1, "", &[" GEM", "+  specs:"])]),
        build_file_diff(
            "billing.gemspec",
            &[(
                1,
                1,
                "",
                &[" s.version = '1.0'", "+s.add_dependency 'rack'"],
            )],
        ),
    ]
    .concat();
    let paired_files = parse_unified_diff(paired_patch.as_bytes()).expect("paired patch parses");
    let paired_diff = DiffSet::new("ruby-paired", None, paired_files);
    let paired_findings = engine.analyze(&paired_diff, &Config::default());
    assert_eq!(
        findings_for(&paired_findings, RuleId::DepsUnexpectedLockfile),
        Vec::<&Finding>::new()
    );
}

#[test]
fn language_specific_heuristics_are_scoped_to_matching_language_extensions() {
    // Patterns belonging to another language do not leak across extensions:
    // - `t.Skip("x")` is Go, not Python
    // - `#[allow(dead_code)]` is Rust, not Python
    // - `Skip = "x"` is C#, not TypeScript
    let patch = [
        build_file_diff(
            "app/helper.py",
            &[(1, 1, "", &["+t.Skip(\"not go\")", "+# #[allow(dead_code)]"])],
        ),
        build_file_diff(
            "web/pagination.ts",
            &[(1, 1, "", &["+const Skip = \"cursor\";"])],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(findings, Vec::<Finding>::new());
}

#[test]
fn engine_replace_upgrades_existing_rule_without_duplicating() {
    struct CustomStubRule;

    impl Rule for CustomStubRule {
        fn id(&self) -> RuleId {
            RuleId::CodeStubOrSleep
        }

        fn category(&self) -> RuleCategory {
            RuleCategory::Shortcut
        }

        fn default_remediation_hint(&self) -> &'static str {
            "Custom AST remediation."
        }

        fn analyze(&self, _ctx: &AnalysisContext<'_>) -> Vec<Finding> {
            vec![Finding {
                rule_id: self.id().into(),
                severity: RuleSeverity::Warn,
                path: PathBuf::from("src/lib.rs"),
                line_start: 1,
                line_end: 1,
                title: "Custom AST stub finding".to_owned(),
                explanation: "Emitted by replacement rule".to_owned(),
                remediation_hint: self.default_remediation_hint().to_owned(),
                hunk_id: None,
                analyzer: None,
                category: None,
            }]
        }
    }

    let mut engine = RuleEngine::with_tier1_defaults();
    engine.register(Box::new(diffvet_core::CodeStubOrSleepRule));
    assert_eq!(engine.rules().len(), 8);
    engine.replace(Box::new(CustomStubRule));
    assert_eq!(engine.rules().len(), 7);

    let patch = build_file_diff("src/lib.rs", &[(1, 1, "", &["+// TODO: heuristic stub"])]);
    let files = parse_unified_diff(patch.as_bytes()).expect("patch parses");
    let diff = DiffSet::new("replace-test", None, files);
    let findings = engine.analyze(&diff, &Config::default());

    let stubs = findings_for(&findings, RuleId::CodeStubOrSleep);
    assert_eq!(stubs.len(), 1);
    assert_eq!(stubs[0].title, "Custom AST stub finding");
}

#[test]
fn builtin_profiles_cover_cpp_and_vue_svelte_files() {
    let patch = [
        build_file_diff(
            "native/render.cpp",
            &[(
                1,
                1,
                "",
                &[
                    "+#pragma warning disable 4100",
                    "+int x = 0; // NOLINT(bugprone-unused)",
                ],
            )],
        ),
        build_file_diff(
            "web/Card.vue",
            &[(
                1,
                1,
                "",
                &[
                    "+// @ts-ignore",
                    "+console.log(1);",
                    "+console.log(2);",
                    "+console.log(3);",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        3
    );
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 1);
}

#[test]
fn bash_heuristics_flag_shellcheck_disable_set_plus_e_sleep_and_echo_burst_including_shebangs() {
    let sh_patch = build_file_diff(
        "scripts/deploy.sh",
        &[(
            1,
            1,
            "",
            &[
                "-logger -t deploy \"starting\"",
                "+# shellcheck disable=SC2086",
                "+set +e",
                "+set +o errexit",
                "+sleep 5",
                "+echo \"debug: step 1\"",
                "+echo \"debug: step 2\" >&2",
                "+echo \"debug: step 3\"",
            ],
        )],
    );

    let findings = analyze_patch(&sh_patch, &Config::default());
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        3,
        "expected shellcheck disable, set +e, and set +o errexit: {findings:?}"
    );
    assert_eq!(findings_for(&findings, RuleId::CodeStubOrSleep).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 1);

    // Extensionless script resolved via `#!/usr/bin/env bash` shebang receives the same Tier 1 rules.
    let shebang_patch = build_file_diff(
        "bin/release",
        &[(
            1,
            1,
            "",
            &[
                " #!/usr/bin/env bash",
                "+# shellcheck source=./lib.sh disable=SC1091",
                "+sleep 2",
            ],
        )],
    );
    let mut files = parse_unified_diff(shebang_patch.as_bytes()).expect("patch parses");
    files[0].set_contents(
        Some(b"#!/usr/bin/env bash\n".to_vec()),
        Some(
            b"#!/usr/bin/env bash\n# shellcheck source=./lib.sh disable=SC1091\nsleep 2\n".to_vec(),
        ),
    );
    let diff = DiffSet::new("shebang-bash", None, files);
    let shebang_findings = RuleEngine::with_tier1_defaults().analyze(&diff, &Config::default());
    assert_eq!(
        findings_for(&shebang_findings, RuleId::LintSuppressionAdded).len(),
        1
    );
    assert_eq!(
        findings_for(&shebang_findings, RuleId::CodeStubOrSleep).len(),
        1
    );
}

#[test]
fn bash_heuristics_avoid_false_positives_on_safe_shell_constructs() {
    let patch = build_file_diff(
        "scripts/clean.sh",
        &[(
            1,
            1,
            "",
            &[
                "+#!/usr/bin/env bash",
                "+set -euo pipefail",
                "+set -o errexit",
                "+set +x",
                "+# shellcheck source=./lib.sh",
                "+# shellcheck shell=bash",
                "+# Explain why shellcheck disable=SC2086 is forbidden here",
                "+sleep_seconds=5",
                "+sleep() { return 0; }",
                "+function sleep { return 0; }",
                "+echo \"going to sleep 5\" | tr a-z A-Z",
                "+echo \"set +e\" > /tmp/example.txt",
                "+val=$(echo \"$HOME\")",
                "+echo \"only one status line\"",
                "+echo \"only two status lines\"",
                "+grep sleep README.md",
            ],
        )],
    );

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(
        findings,
        Vec::<Finding>::new(),
        "clean shell script must not produce false positives: {findings:?}"
    );
}

#[test]
fn wave1_jvm_heuristics_detect_suppressions_skips_logging_and_debug_bursts() {
    let patch = [
        build_file_diff(
            "src/OrderService.java",
            &[(
                1,
                1,
                "",
                &[
                    "-logger.severe(\"order failed\");",
                    "+@SuppressWarnings(\"unchecked\")",
                    "+System.out.println(\"a\");",
                    "+System.out.println(\"b\");",
                    "+System.out.println(\"c\");",
                ],
            )],
        ),
        build_file_diff(
            "src/OrderServiceTest.java",
            &[(1, 1, "", &["+@Disabled(\"flaky\")"])],
        ),
        build_file_diff(
            "src/Billing.kt",
            &[(
                1,
                1,
                "",
                &[
                    "+@Suppress(\"UNUSED_PARAMETER\")",
                    "+println(\"k1\")",
                    "+println(\"k2\")",
                    "+print(\"k3\")",
                    "+TODO(\"implement\")",
                ],
            )],
        ),
        build_file_diff("src/BillingTest.kt", &[(1, 1, "", &["+@Ignore"])]),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 2);
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        2
    );
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        2
    );
    assert_eq!(findings_for(&findings, RuleId::CodeStubOrSleep).len(), 1);
}

#[test]
fn wave1_cpp_heuristics_detect_suppressions_skips_logging_and_debug_bursts() {
    let patch = [
        build_file_diff(
            "src/engine.cpp",
            &[(
                1,
                1,
                "",
                &[
                    "-SPDLOG_ERROR(\"engine failed\");",
                    "+#pragma GCC diagnostic ignored \"-Wunused-variable\"",
                    "+int x = 1; // NOLINTNEXTLINE",
                    "+printf(\"1\");",
                    "+std::cout << 2;",
                    "+std::cout << 3;",
                ],
            )],
        ),
        build_file_diff(
            "tests/engine_test.cpp",
            &[(
                1,
                1,
                "",
                &[
                    "+TEST(Engine, DISABLED_SlowPath) {",
                    "+  GTEST_SKIP() << \"skipping\";",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 1);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 1);
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        2
    );
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        2
    );
}

#[test]
fn wave1_ruby_php_and_swift_heuristics_detect_suppressions_skips_logging_and_debug_bursts() {
    let patch = [
        build_file_diff(
            "app/orders.rb",
            &[(
                1,
                1,
                "",
                &[
                    "-Rails.logger.error \"failed\"",
                    "+x = 1 # rubocop:disable Metrics/AbcSize",
                    "+puts \"r1\"",
                    "+p payload",
                    "+binding.pry",
                ],
            )],
        ),
        build_file_diff(
            "spec/orders_spec.rb",
            &[(1, 1, "", &["+skip \"flaky\"", "+xit \"works\" do"])],
        ),
        build_file_diff(
            "src/Orders.php",
            &[(
                1,
                1,
                "",
                &[
                    "-$this->logger->error('failed');",
                    "+// @phpstan-ignore-next-line",
                    "+// @psalm-suppress MixedAssignment",
                    "+// phpcs:ignore",
                    "+var_dump($a);",
                    "+dd($b);",
                    "+print_r($c);",
                ],
            )],
        ),
        build_file_diff(
            "tests/OrdersTest.php",
            &[(1, 1, "", &["+$this->markTestSkipped('flaky');"])],
        ),
        build_file_diff(
            "Sources/Orders.swift",
            &[(
                1,
                1,
                "",
                &[
                    "-logger.fault(\"failed\")",
                    "+// swiftlint:disable force_cast",
                    "+print(\"s1\")",
                    "+print(\"s2\")",
                    "+debugPrint(\"s3\")",
                ],
            )],
        ),
        build_file_diff(
            "Tests/OrdersTests.swift",
            &[(1, 1, "", &["+throw XCTSkip(\"flaky\")"])],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 3);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 3);
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        5
    );
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        4
    );
}

#[test]
fn wave1_heuristics_avoid_false_positives_on_clean_code() {
    let patch = [
        build_file_diff(
            "app/clean.rb",
            &[(
                1,
                1,
                "",
                &[
                    "+p = 1",
                    "+result = p + 2",
                    "+items.skip_empty",
                    "+def skip_header; end",
                    "+msg1 = \"use p value\"",
                    "+msg2 = \"another p item\"",
                    "+msg3 = 'third p arg'",
                    "+err = \"skip 'item'\"",
                    "+note = 'skip \"this\"'",
                    "+# rubocop note about style",
                ],
            )],
        ),
        build_file_diff(
            "src/clean.cpp",
            &[(
                1,
                1,
                "",
                &[
                    "+#define DISABLED_FEATURE 1",
                    "+enum Mode { DISABLED_STATE = 0 };",
                    "+int count = 1'000'000; // comment",
                    "+snprintf(buf, sizeof(buf), \"%d\", count);",
                ],
            )],
        ),
        build_file_diff(
            "Sources/Clean.swift",
            &[(
                1,
                1,
                "",
                &["+func print(_ msg: String) {}", "+obj.print(1)"],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(
        findings,
        Vec::<Finding>::new(),
        "clean Wave 1 code should not trigger false positives: {findings:?}"
    );
}

#[test]
fn wave1_lockfiles_flag_unpaired_and_collapse_when_manifest_is_present() {
    let cases = [
        ("gradle.lockfile", "build.gradle.kts"),
        ("gradle.lockfile", "pom.xml"),
        ("Gemfile.lock", "Gemfile"),
        ("composer.lock", "composer.json"),
        ("Package.resolved", "Package.swift"),
    ];

    for (lockfile, manifest) in cases {
        let unpaired_patch = build_file_diff(lockfile, &[(1, 1, "", &[" old", "+new"])]);
        let unpaired = analyze_patch(&unpaired_patch, &Config::default());
        assert_eq!(
            findings_for(&unpaired, RuleId::DepsUnexpectedLockfile).len(),
            1,
            "unpaired `{lockfile}` should fire deps.unexpected-lockfile"
        );

        let paired_patch = [
            build_file_diff(lockfile, &[(1, 1, "", &[" old", "+new"])]),
            build_file_diff(manifest, &[(1, 1, "", &[" dep1", "+dep2"])]),
        ]
        .concat();
        let paired = analyze_patch(&paired_patch, &Config::default());
        assert_eq!(
            findings_for(&paired, RuleId::DepsUnexpectedLockfile).len(),
            0,
            "`{lockfile}` paired with `{manifest}` should not fire"
        );
    }
}

#[test]
fn wave2_fsharp_scala_and_elixir_heuristics_detect_suppressions_skips_stubs_sleeps_and_logs() {
    let patch = [
        build_file_diff(
            "src/Billing.fs",
            &[(
                1,
                1,
                "",
                &[
                    "-logger.LogError(\"charge failed\")",
                    "+#nowarn \"0044\"",
                    "+[<SuppressMessage(\"Category\", \"Rule\")>]",
                    "+printfn \"step 1\"",
                    "+printfn \"step 2\"",
                    "+eprintfn \"step 3\"",
                    "+Async.Sleep 500 |> ignore",
                ],
            )],
        ),
        build_file_diff(
            "tests/BillingTests.fs",
            &[(
                1,
                1,
                "",
                &[
                    "+[<Fact(Skip = \"flaky\")>]",
                    "+[<Ignore(\"wip\")>]",
                    "+ptestCase \"skipped\" <| fun () -> ()",
                ],
            )],
        ),
        build_file_diff(
            "src/Billing.scala",
            &[(
                1,
                1,
                "",
                &[
                    "-logger.error(\"charge failed\")",
                    "+@nowarn",
                    "+val x = 1 // scalafix:off",
                    "+println(\"s1\")",
                    "+println(\"s2\")",
                    "+print(\"s3\")",
                    "+def todoImpl: Int = ???",
                    "+Thread.sleep(200)",
                ],
            )],
        ),
        build_file_diff(
            "src/BillingSpec.scala",
            &[(1, 1, "", &["+ignore(\"flaky test\") {}"])],
        ),
        build_file_diff(
            "lib/billing.ex",
            &[(
                1,
                1,
                "",
                &[
                    "-Logger.error(\"charge failed\")",
                    "+# credo:disable-for-next-line",
                    "+@dialyzer {:nowarn_function, charge: 1}",
                    "+IO.inspect(amount)",
                    "+IO.puts(\"step\")",
                    "+dbg(result)",
                    "+Process.sleep(100)",
                ],
            )],
        ),
        build_file_diff("test/billing_test.exs", &[(1, 1, "", &["+@tag :skip"])]),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 3);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 3);
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        6
    );
    assert_eq!(findings_for(&findings, RuleId::CodeStubOrSleep).len(), 4);
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        5
    );
}

#[test]
fn wave2_dart_zig_and_lua_heuristics_detect_suppressions_skips_stubs_sleeps_and_logs() {
    let patch = [
        build_file_diff(
            "lib/billing.dart",
            &[(
                1,
                1,
                "",
                &[
                    "-developer.log('charge failed');",
                    "+// ignore: avoid_print",
                    "+print('d1');",
                    "+print('d2');",
                    "+debugPrint('d3');",
                    "+throw UnimplementedError();",
                    "+await Future.delayed(Duration(seconds: 1));",
                ],
            )],
        ),
        build_file_diff(
            "test/billing_test.dart",
            &[(1, 1, "", &["+test('flaky', () {}, skip: true);"])],
        ),
        build_file_diff(
            "src/billing.zig",
            &[(
                1,
                1,
                "",
                &[
                    "-std.log.err(\"charge failed\", .{});",
                    "+// zig-lint:disable",
                    "+std.debug.print(\"z1\", .{});",
                    "+std.debug.print(\"z2\", .{});",
                    "+std.debug.print(\"z3\", .{});",
                    "+return error.NotImplemented;",
                    "+std.Thread.sleep(100);",
                ],
            )],
        ),
        build_file_diff(
            "src/billing_test.zig",
            &[(1, 1, "", &["+return error.SkipZigTest;"])],
        ),
        build_file_diff(
            "lua/billing.lua",
            &[(
                1,
                1,
                "",
                &[
                    "-ngx.log(ngx.ERR, 'failed')",
                    "+---@diagnostic disable-next-line: unused-local",
                    "+print('l1')",
                    "+print('l2')",
                    "+print('l3')",
                    "+socket.sleep(0.5)",
                ],
            )],
        ),
        build_file_diff(
            "spec/billing_spec.lua",
            &[(1, 1, "", &["+pending('flaky lua test', function() end)"])],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(findings_for(&findings, RuleId::LogRemovedLogging).len(), 3);
    assert_eq!(findings_for(&findings, RuleId::LogVerboseDebug).len(), 3);
    assert_eq!(
        findings_for(&findings, RuleId::LintSuppressionAdded).len(),
        3
    );
    assert_eq!(findings_for(&findings, RuleId::CodeStubOrSleep).len(), 5);
    assert_eq!(
        findings_for(&findings, RuleId::TestSkippedOrDisabled).len(),
        3
    );
}

#[test]
fn wave2_heuristics_avoid_false_positives_on_clean_code() {
    let patch = [
        build_file_diff(
            "src/Clean.fs",
            &[(
                1,
                1,
                "",
                &[
                    "+let identity (x: 'a) = x // safe generic type parameter",
                    "+let skip = 10",
                ],
            )],
        ),
        build_file_diff(
            "lib/clean.dart",
            &[(
                1,
                1,
                "",
                &[
                    "+// ignore this edge case in prose",
                    "+// List of keys to ignore: foo, bar",
                    "+obj.print(1);",
                ],
            )],
        ),
        build_file_diff(
            "lib/clean.ex",
            &[(1, 1, "", &["+def nowarn_function(x), do: x"])],
        ),
        build_file_diff(
            "lua/clean.lua",
            &[(
                1,
                1,
                "",
                &[
                    "+-- plain lua comment",
                    "+local pending = 0",
                    "+obj.print('not bare')",
                ],
            )],
        ),
    ]
    .concat();

    let findings = analyze_patch(&patch, &Config::default());
    assert_eq!(
        findings,
        Vec::<Finding>::new(),
        "clean Wave 2 code must not produce false positives: {findings:?}"
    );
}

#[test]
fn wave2_lockfiles_flag_unpaired_and_collapse_when_manifest_is_present() {
    let cases = [
        ("paket.lock", "paket.dependencies"),
        ("paket.lock", "src/App.fsproj"),
        ("packages.lock.json", "src/App.fsproj"),
        ("mix.lock", "mix.exs"),
        ("pubspec.lock", "pubspec.yaml"),
        ("build.zig.zon", "build.zig"),
    ];

    for (lockfile, manifest) in cases {
        let unpaired_patch = build_file_diff(lockfile, &[(1, 1, "", &[" old", "+new"])]);
        let unpaired = analyze_patch(&unpaired_patch, &Config::default());
        assert_eq!(
            findings_for(&unpaired, RuleId::DepsUnexpectedLockfile).len(),
            1,
            "unpaired `{lockfile}` should fire deps.unexpected-lockfile"
        );

        let paired_patch = [
            build_file_diff(lockfile, &[(1, 1, "", &[" old", "+new"])]),
            build_file_diff(manifest, &[(1, 1, "", &[" dep1", "+dep2"])]),
        ]
        .concat();
        let paired = analyze_patch(&paired_patch, &Config::default());
        assert_eq!(
            findings_for(&paired, RuleId::DepsUnexpectedLockfile).len(),
            0,
            "`{lockfile}` paired with `{manifest}` should not fire"
        );
    }
}
