//! Integration tests for Issue #54:
//! - AST-aware orphan-delimiter hunk grouping across C#, TypeScript, Rust, Go, and Python
//! - Wrapped-block re-indented unchanged-interior collapsing (including Python indentation-sensitive safety)
//! - Difftastic-inspired AST slider boundary refinement
//! - `[mechanical].group_delimiter_hunks` & `[mechanical].collapse_reindented_lines` config toggles
//! - Exact 1-based line-number preservation for smell anchoring, comments, AIDLC prompts, and `--since-last` checkpoints
//! - `< 250ms` end-to-end performance budget on a 20-file multi-language diff.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use diffvet_core::{
    CheckpointDelta, CheckpointInput, CheckpointStore, CommentAnchor, Config, DiffLine,
    DiffLineKind, DiffScopeSummary, DiffSet, DiffSource, FileDiff, FileStatus, GateVerdict, Hunk,
    HunkId, KeyAction, PromptInput, ResolutionStatus, ReviewComment, RuleEngine, WorkingTree,
    apply_slider_shifts, compile_prompt, evaluate_checkpoint_resolution, starter_repo_config,
};

fn to_line_no(idx: usize) -> u32 {
    u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX)
}

fn to_count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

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
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in ops.iter().enumerate() {
        if line.kind == DiffLineKind::Context {
            continue;
        }
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = ranges.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        ranges.push((start, end));
    }

    ranges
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

fn file_diff_from_versions(path: &str, before: &str, after: &str) -> FileDiff {
    let path_buf = PathBuf::from(path);
    let ops = compute_lcs_ops(before, after);
    let hunks = group_ops_into_hunks(&path_buf, &ops, 3);
    FileDiff::new(path_buf, None, FileStatus::Modified, hunks).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    )
}

fn diff_set_from_versions(path: &str, before: &str, after: &str) -> DiffSet {
    DiffSet::new(
        "test",
        None,
        vec![file_diff_from_versions(path, before, after)],
    )
}

fn make_hunk(path: &str, old_start: u32, new_start: u32, lines: Vec<DiffLine>) -> Hunk {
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
    let id = HunkId::compute(
        Path::new(path),
        old_start,
        old_count,
        new_start,
        new_count,
        &lines,
    );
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
}

fn ctx(old: u32, new: u32, content: &str) -> DiffLine {
    DiffLine {
        kind: DiffLineKind::Context,
        old_line_no: Some(old),
        new_line_no: Some(new),
        content: content.to_owned(),
    }
}

fn add(new: u32, content: &str) -> DiffLine {
    DiffLine {
        kind: DiffLineKind::Added,
        old_line_no: None,
        new_line_no: Some(new),
        content: content.to_owned(),
    }
}

#[test]
fn wrapped_block_collapses_reindented_interior_in_csharp_typescript_and_rust() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // 1. C# (Allman brace style)
    let cs_before = "\
public class OrderService
{
    public void Process(Order order)
    {
        Validate(order);
        Charge(order);
        Notify(order);
    }
}
";
    let cs_after = "\
public class OrderService
{
    public void Process(Order order)
    {
        if (order.IsValid)
        {
            Validate(order);
            Charge(order);
            Notify(order);
        }
    }
}
";
    let cs_report = engine.analyze_report(
        &diff_set_from_versions("OrderService.cs", cs_before, cs_after),
        &config,
    );
    assert_eq!(cs_report.files[0].hunks[0].reindented_blocks.len(), 1);
    let cs_block = &cs_report.files[0].hunks[0].reindented_blocks[0];
    assert_eq!(cs_block.lines.len(), 3);
    assert_eq!(cs_block.old_line_span, Some((5, 7)));
    assert_eq!(cs_block.new_line_span, Some((7, 9)));

    // 2. TypeScript
    let ts_before = "\
export function handle(req: Request): void {
  parse(req);
  authorize(req);
  dispatch(req);
}
";
    let ts_after = "\
export function handle(req: Request): void {
  if (req.active) {
    parse(req);
    authorize(req);
    dispatch(req);
  }
}
";
    let ts_report = engine.analyze_report(
        &diff_set_from_versions("handler.ts", ts_before, ts_after),
        &config,
    );
    assert_eq!(ts_report.files[0].hunks[0].reindented_blocks.len(), 1);
    assert_eq!(
        ts_report.files[0].hunks[0].reindented_blocks[0].lines.len(),
        3
    );
    assert_eq!(
        ts_report.files[0].hunks[0].reindented_blocks[0].new_line_span,
        Some((3, 5))
    );

    // 3. Rust (including unwrapping!)
    let rs_before = "\
fn execute(flag: bool) {
    if flag {
        prepare();
        commit();
        cleanup();
    }
}
";
    let rs_after = "\
fn execute(flag: bool) {
    prepare();
    commit();
    cleanup();
}
";
    let rs_report = engine.analyze_report(
        &diff_set_from_versions("exec.rs", rs_before, rs_after),
        &config,
    );
    assert_eq!(rs_report.files[0].hunks[0].reindented_blocks.len(), 1);
    assert_eq!(
        rs_report.files[0].hunks[0].reindented_blocks[0].lines.len(),
        3
    );
    assert_eq!(
        rs_report.files[0].hunks[0].reindented_blocks[0].old_line_span,
        Some((3, 5))
    );
    assert_eq!(
        rs_report.files[0].hunks[0].reindented_blocks[0].new_line_span,
        Some((2, 4))
    );
}

#[test]
fn wrapped_block_collapses_reindented_interior_in_go_and_python() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // 4. Go
    let go_before = "\
package worker

func Run(ok bool) {
\tstepOne()
\tstepTwo()
\tstepThree()
}
";
    let go_after = "\
package worker

func Run(ok bool) {
\tif ok {
\t\tstepOne()
\t\tstepTwo()
\t\tstepThree()
\t}
}
";
    let go_report = engine.analyze_report(
        &diff_set_from_versions("worker.go", go_before, go_after),
        &config,
    );
    assert_eq!(go_report.files[0].hunks[0].reindented_blocks.len(), 1);
    assert_eq!(
        go_report.files[0].hunks[0].reindented_blocks[0].lines.len(),
        3
    );

    // 5. Python (wrapped inside a newly added `if` guard with nested `for` loop!)
    let py_before = "\
def sync(records):
    for rec in records:
        validate(rec)
        save(rec)
    emit_done()
";
    let py_after = "\
def sync(records):
    if records:
        for rec in records:
            validate(rec)
            save(rec)
        emit_done()
";
    let py_report = engine.analyze_report(
        &diff_set_from_versions("sync.py", py_before, py_after),
        &config,
    );
    assert_eq!(py_report.files[0].hunks[0].reindented_blocks.len(), 1);
    assert_eq!(
        py_report.files[0].hunks[0].reindented_blocks[0].lines.len(),
        4
    );
    assert_eq!(
        py_report.files[0].hunks[0].reindented_blocks[0].new_line_span,
        Some((3, 6))
    );
}

#[test]
fn python_indentation_sensitive_semantic_changes_are_never_collapsed() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // Case 1: Indenting a line into an existing `for` loop changes semantics.
    let before_loop = "\
def run(items):
    for item in items:
        process(item)
    finalize(items)
";
    let after_loop = "\
def run(items):
    for item in items:
        process(item)
        finalize(items)
";
    let r1 = engine.analyze_report(
        &diff_set_from_versions("loop.py", before_loop, after_loop),
        &config,
    );
    assert!(
        r1.files[0].hunks[0].reindented_blocks.is_empty(),
        "Moving finalize() into existing for loop must NOT collapse"
    );

    // Case 2: Dedenting `return` out of an existing `if` block changes semantics.
    let before_if = "\
def check(x):
    if x > 0:
        log(x)
        return x
    return 0
";
    let after_if = "\
def check(x):
    if x > 0:
        log(x)
    return x
    return 0
";
    let r2 = engine.analyze_report(
        &diff_set_from_versions("branch.py", before_if, after_if),
        &config,
    );
    assert!(
        r2.files[0].hunks[0].reindented_blocks.is_empty(),
        "Dedenting return out of existing if block must NOT collapse"
    );

    // Case 3: Re-attaching `else:` from inner `if` to outer `if` changes semantics.
    let before_else = "\
def choose(a, b):
    if a:
        if b:
            first()
        else:
            second()
";
    let after_else = "\
def choose(a, b):
    if a:
        if b:
            first()
    else:
        second()
";
    let r3 = engine.analyze_report(
        &diff_set_from_versions("else_shift.py", before_else, after_else),
        &config,
    );
    assert!(
        r3.files[0].hunks[0].reindented_blocks.is_empty(),
        "Re-attaching else: across nested ifs must NOT collapse"
    );

    // Case 4: Triple-quoted multi-line string literal interior indentation changes runtime value.
    let before_str = "\
def banner():
    text = \"\"\"
line one
line two
\"\"\"
    return text
";
    let after_str = "\
def banner():
    if True:
        text = \"\"\"
        line one
        line two
        \"\"\"
        return text
";
    let r4 = engine.analyze_report(
        &diff_set_from_versions("banner.py", before_str, after_str),
        &config,
    );
    let collapsed_lines: Vec<u32> = r4.files[0].hunks[0]
        .reindented_blocks
        .iter()
        .flat_map(|b| b.lines.iter().filter_map(|p| p.new_line_no))
        .collect();
    assert!(!collapsed_lines.contains(&4));
    assert!(!collapsed_lines.contains(&5));
    assert_eq!(collapsed_lines, vec![7]);
}

#[test]
fn orphan_delimiter_hunks_group_in_csharp_and_typescript() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // 1. C#: split `if (enabled) {` ... `}` across 2 hunks.
    let cs_before = "\
class Runner {
    void Execute(bool enabled) {
        Step1();
        Step2();
        Step3();
        Step4();
        Step5();
        Step6();
        Step7();
        Step8();
    }
}
";
    let cs_after = "\
class Runner {
    void Execute(bool enabled) {
        if (enabled) {
        Step1();
        Step2();
        Step3();
        Step4();
        Step5();
        Step6();
        Step7();
        Step8();
        }
    }
}
";
    let cs_rep = engine.analyze_report(
        &diff_set_from_versions("Runner.cs", cs_before, cs_after),
        &config,
    );
    assert_eq!(cs_rep.files[0].hunks.len(), 2);
    assert_eq!(
        cs_rep.files[0].hunks[0].grouped_member_hunk_indices,
        vec![1]
    );
    assert_eq!(cs_rep.files[0].hunks[1].grouped_with_hunk_index, Some(0));
    assert_eq!(
        cs_rep.files[0].hunks[0].group_enclosing_kind.as_deref(),
        Some("if_statement")
    );

    // 2. TypeScript: split `run(() => {` ... `});` callback wrapper across 2 hunks.
    let ts_before = "\
function boot() {
  init1();
  init2();
  init3();
  init4();
  init5();
  init6();
  init7();
  init8();
}
";
    let ts_after = "\
function boot() {
  run(() => {
  init1();
  init2();
  init3();
  init4();
  init5();
  init6();
  init7();
  init8();
  });
}
";
    let ts_rep = engine.analyze_report(
        &diff_set_from_versions("boot.ts", ts_before, ts_after),
        &config,
    );
    assert_eq!(ts_rep.files[0].hunks.len(), 2);
    assert_eq!(
        ts_rep.files[0].hunks[0].grouped_member_hunk_indices,
        vec![1]
    );
    assert_eq!(ts_rep.files[0].hunks[1].grouped_with_hunk_index, Some(0));
}

#[test]
fn orphan_delimiter_hunks_group_in_go_and_rust_and_reject_balanced_negatives() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // 3. Go: split `if ok {` ... `}` across 2 hunks.
    let go_before = "\
package app

func Start(ok bool) {
\ta()
\tb()
\tc()
\td()
\te()
\tf()
\tg()
\th()
}
";
    let go_after = "\
package app

func Start(ok bool) {
\tif ok {
\ta()
\tb()
\tc()
\td()
\te()
\tf()
\tg()
\th()
\t}
}
";
    let go_rep = engine.analyze_report(
        &diff_set_from_versions("start.go", go_before, go_after),
        &config,
    );
    assert_eq!(go_rep.files[0].hunks.len(), 2);
    assert_eq!(
        go_rep.files[0].hunks[0].grouped_member_hunk_indices,
        vec![1]
    );
    assert_eq!(go_rep.files[0].hunks[1].grouped_with_hunk_index, Some(0));

    // 4. Rust: removing a wrapper (unwrapping) groups deleted `}` with deleted `if ok {`.
    let rs_before = "\
fn run(ok: bool) {
    if ok {
    a();
    b();
    c();
    d();
    e();
    f();
    g();
    h();
    }
}
";
    let rs_after = "\
fn run(ok: bool) {
    a();
    b();
    c();
    d();
    e();
    f();
    g();
    h();
}
";
    let rs_rep = engine.analyze_report(
        &diff_set_from_versions("unwrap.rs", rs_before, rs_after),
        &config,
    );
    assert_eq!(rs_rep.files[0].hunks.len(), 2);
    assert_eq!(
        rs_rep.files[0].hunks[0].grouped_member_hunk_indices,
        vec![1]
    );
    assert_eq!(rs_rep.files[0].hunks[1].grouped_with_hunk_index, Some(0));
}

#[test]
fn balanced_empty_block_in_separate_hunk_is_not_grouped_as_orphan_delimiter() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    let neg_before = "\
fn run(ok: bool) {
    if ok {
        a();
    }
    b();
    c();
    d();
    e();
    f();
    g();
    h();
}
";
    let neg_after = "\
fn run(ok: bool) {
    if !ok {
        a();
    }
    b();
    c();
    d();
    e();
    f();
    g();
    h();
    {}
}
";
    let neg_rep = engine.analyze_report(
        &diff_set_from_versions("neg.rs", neg_before, neg_after),
        &config,
    );
    assert_eq!(neg_rep.files[0].hunks.len(), 2);
    assert_eq!(
        neg_rep.files[0].hunks[0].grouped_member_hunk_indices,
        Vec::<usize>::new()
    );
    assert_eq!(neg_rep.files[0].hunks[1].grouped_with_hunk_index, None);
}

#[test]
fn slider_refinement_aligns_ambiguous_blank_and_brace_boundaries_across_languages() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    // Misaligned Myers-style diff in TypeScript adding `second()` after `first()`.
    let before = "function first() {\n  a();\n}\n\nfunction third() {\n  c();\n}\n";
    let after = "function first() {\n  a();\n}\n\nfunction second() {\n  b();\n}\n\nfunction third() {\n  c();\n}\n";
    let hunk = make_hunk(
        "funcs.ts",
        1,
        1,
        vec![
            ctx(1, 1, "function first() {"),
            ctx(2, 2, "  a();"),
            add(3, "}"),
            add(4, ""),
            add(5, "function second() {"),
            add(6, "  b();"),
            ctx(3, 7, "}"),
            ctx(4, 8, ""),
            ctx(5, 9, "function third() {"),
        ],
    );
    let file = FileDiff::new(
        PathBuf::from("funcs.ts"),
        None,
        FileStatus::Modified,
        vec![hunk.clone()],
    )
    .with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("slider", None, vec![file]);
    let report = engine.analyze_report(&diff, &config);

    let shifts = &report.files[0].hunks[0].slider_shifts;
    assert_eq!(shifts.len(), 1);
    assert_eq!(shifts[0].delta, 1);

    let refined = apply_slider_shifts(&hunk, shifts);
    assert_eq!(refined[2].kind, DiffLineKind::Context);
    assert_eq!(refined[2].content, "}");
    assert_eq!(refined[2].old_line_no, Some(3));
    assert_eq!(refined[2].new_line_no, Some(3));
    assert_eq!(refined[4].kind, DiffLineKind::Added);
    assert_eq!(refined[4].content, "function second() {");
    assert_eq!(refined[4].new_line_no, Some(5));
    assert_eq!(refined[6].kind, DiffLineKind::Added);
    assert_eq!(refined[6].content, "}");
    assert_eq!(refined[6].new_line_no, Some(7));
}

#[test]
fn config_flags_independently_control_grouping_and_collapsing_and_starter_config_parses() {
    let starter = Config::from_toml_str(starter_repo_config(), Path::new(".diffvet.toml")).unwrap();
    assert!(starter.mechanical.group_delimiter_hunks);
    assert!(starter.mechanical.collapse_reindented_lines);
    assert_eq!(
        starter
            .keybindings
            .get(KeyAction::ToggleRawDiff)
            .to_string(),
        "R"
    );

    let engine = RuleEngine::with_all_defaults();
    let before = "\
fn run(ok: bool) {
    a();
    b();
    c();
    d();
    e();
    f();
    g();
    h();
}
";
    let after = "\
fn run(ok: bool) {
    if ok {
    a();
    b();
    c();
    d();
    e();
    f();
    g();
    h();
    }
}
";
    let diff = diff_set_from_versions("split.rs", before, after);

    let cfg_no_group = Config::from_toml_str(
        "[mechanical]\ngroup_delimiter_hunks = false\n",
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let rep_no_group = engine.analyze_report(&diff, &cfg_no_group);
    assert_eq!(
        rep_no_group.files[0].hunks[0].grouped_member_hunk_indices,
        Vec::<usize>::new()
    );
    assert_eq!(rep_no_group.files[0].hunks[1].grouped_with_hunk_index, None);

    let wrap_before = "fn f(ok: bool) {\n    a();\n    b();\n    c();\n}\n";
    let wrap_after =
        "fn f(ok: bool) {\n    if ok {\n        a();\n        b();\n        c();\n    }\n}\n";
    let wrap_diff = diff_set_from_versions("wrap.rs", wrap_before, wrap_after);

    let cfg_no_collapse = Config::from_toml_str(
        "[mechanical]\ncollapse_reindented_lines = false\n",
        Path::new(".diffvet.toml"),
    )
    .unwrap();
    let rep_no_collapse = engine.analyze_report(&wrap_diff, &cfg_no_collapse);
    assert_eq!(
        rep_no_collapse.files[0].hunks[0].reindented_blocks,
        Vec::new()
    );
}

#[cfg(test)]
fn init_temp_git_repo(prefix: &str) -> std::io::Result<PathBuf> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "diffvet-issue54-{prefix}-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Diffvet Test"],
        &["config", "user.email", "test@diffvet.local"],
        &["config", "commit.gpgsign", "false"],
    ] {
        let out = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()?;
        assert!(out.status.success(), "git {args:?} failed");
    }
    Ok(dir)
}

#[test]
fn smells_comments_prompt_and_since_last_checkpoints_preserve_exact_line_numbers() {
    let dir = init_temp_git_repo("cp").unwrap();

    let base_src =
        "fn process(ok: bool) {\n    step_one();\n    step_two();\n    step_three();\n}\n";
    fs::write(dir.join("service.rs"), base_src).unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "initial"]] {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    // Round 1: wrap interior in `if ok { ... }` AND add a `todo!()` smell on line 6.
    let round1_src = "fn process(ok: bool) {\n    if ok {\n        step_one();\n        step_two();\n        step_three();\n        todo!(\"finish handler\");\n    }\n}\n";
    fs::write(dir.join("service.rs"), round1_src).unwrap();

    let config = Config::default();
    let engine = RuleEngine::with_all_defaults();
    let diff_r1 = WorkingTree::new(&dir).load().unwrap();
    let report_r1 = engine.analyze_report(&diff_r1, &config);

    // Re-indented interior lines 3..=5 collapse cleanly, while the `todo!()` finding stays anchored to exact line 6!
    assert_eq!(report_r1.files[0].hunks[0].reindented_blocks.len(), 1);
    assert_eq!(
        report_r1.files[0].hunks[0].reindented_blocks[0].new_line_span,
        Some((3, 5))
    );
    let todo_finding = report_r1
        .findings
        .iter()
        .find(|f| f.line_start == 6)
        .expect("todo! smell must remain anchored to exact line 6");
    assert_eq!(
        todo_finding.hunk_id.as_ref(),
        Some(&diff_r1.files[0].hunks[0].id)
    );

    // Compile AIDLC prompt with a comment on line 4 (an interior re-indented line) and verify exact `service.rs:L4`.
    let comment = ReviewComment {
        anchor: CommentAnchor::LineRange {
            path: PathBuf::from("service.rs"),
            line_start: 4,
            line_end: 4,
        },
        body: "Double-check idempotency of step_two".to_owned(),
        snippet: None,
    };
    let compiled = compile_prompt(
        &PromptInput {
            verdict: GateVerdict::RequestChanges,
            scope_label: diff_r1.source_label.clone(),
            diff_summary: Some(DiffScopeSummary::from_report(&report_r1)),
            findings: vec![todo_finding.clone()],
            comments: vec![comment.clone()],
            remediation_overrides: std::collections::BTreeMap::new(),
        },
        &config.aidlc,
    );
    assert!(compiled.markdown.contains("service.rs:L4"));
    assert!(compiled.markdown.contains("service.rs:L6"));

    // Save Round-1 checkpoint, fix `todo!()` in Round 2, and verify `--since-last` marks it Resolved!
    let store = CheckpointStore::resolve(&dir).unwrap();
    let cp = store
        .save(
            &CheckpointInput::new(diff_r1.source_label.clone())
                .with_findings(vec![todo_finding.clone()])
                .with_comments(vec![comment]),
        )
        .unwrap();

    let round2_src = "\
fn process(ok: bool) {
    if ok {
        step_one();
        step_two();
        step_three();
        complete_handler();
    }
}
";
    fs::write(dir.join("service.rs"), round2_src).unwrap();

    let delta = CheckpointDelta::for_checkpoint(&dir, &cp.id)
        .load()
        .unwrap();
    let resolution = evaluate_checkpoint_resolution(&dir, &cp, &delta, &config, &engine).unwrap();
    assert_eq!(resolution.findings.len(), 1);
    assert_eq!(resolution.findings[0].status, ResolutionStatus::Resolved);
    assert_eq!(resolution.comments.len(), 1);
    assert_eq!(resolution.comments[0].current_line_span, Some((4, 4)));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn analyzes_20_file_multilanguage_wrapped_and_grouped_diff_under_250ms() {
    let engine = RuleEngine::with_all_defaults();
    let config = Config::default();

    let mut files = Vec::with_capacity(20);
    for idx in 0..20 {
        let (path, before, after) = match idx % 5 {
            0 => {
                let mut b =
                    format!("public class Svc{idx}\n{{\n    public void Run(bool ok)\n    {{\n");
                let mut a = format!(
                    "public class Svc{idx}\n{{\n    public void Run(bool ok)\n    {{\n        if (ok)\n        {{\n"
                );
                for step in 0..12 {
                    let _ = writeln!(b, "        Step{step}();");
                    let _ = writeln!(a, "            Step{step}();");
                }
                b.push_str("    }\n}\n");
                a.push_str("        }\n    }\n}\n");
                (format!("src/Svc{idx}.cs"), b, a)
            }
            1 => {
                let mut b = format!("export function run{idx}(ok: boolean) {{\n");
                let mut a = format!("export function run{idx}(ok: boolean) {{\n  if (ok) {{\n");
                for step in 0..12 {
                    let _ = writeln!(b, "  step{step}();");
                    let _ = writeln!(a, "    step{step}();");
                }
                b.push_str("}\n");
                a.push_str("  }\n}\n");
                (format!("src/mod_{idx}.ts"), b, a)
            }
            2 => {
                let mut b = format!("fn handle_{idx}(ok: bool) {{\n");
                let mut a = format!("fn handle_{idx}(ok: bool) {{\n    if ok {{\n");
                for step in 0..12 {
                    let _ = writeln!(b, "    step_{step}();");
                    let _ = writeln!(a, "        step_{step}();");
                }
                b.push_str("}\n");
                a.push_str("    }\n}\n");
                (format!("src/handler_{idx}.rs"), b, a)
            }
            3 => {
                let mut b = format!("package svc\n\nfunc Run{idx}(ok bool) {{\n");
                let mut a = format!("package svc\n\nfunc Run{idx}(ok bool) {{\n\tif ok {{\n");
                for step in 0..12 {
                    let _ = writeln!(b, "\tstep{step}()");
                    let _ = writeln!(a, "\t\tstep{step}()");
                }
                b.push_str("}\n");
                a.push_str("\t}\n}\n");
                (format!("pkg/svc_{idx}.go"), b, a)
            }
            _ => {
                let mut b = format!("def process_{idx}(ok):\n");
                let mut a = format!("def process_{idx}(ok):\n    if ok:\n");
                for step in 0..12 {
                    let _ = writeln!(b, "    step_{step}()");
                    let _ = writeln!(a, "        step_{step}()");
                }
                (format!("py/worker_{idx}.py"), b, a)
            }
        };
        files.push(file_diff_from_versions(&path, &before, &after));
    }

    let diff = DiffSet::new("perf-20-files", None, files);

    // Warm the shared Tree-sitter query cache once (mirrors real CLI startup).
    let _ = engine.analyze_report(&diff, &config);

    let start = Instant::now();
    let report = engine.analyze_report(&diff, &config);
    let elapsed = start.elapsed();

    assert_eq!(report.files.len(), 20);
    for file in &report.files {
        assert_eq!(
            file.hunks[0].reindented_blocks.len(),
            1,
            "file {} should detect wrapped re-indented interior",
            file.path.display()
        );
        assert_eq!(file.hunks[0].reindented_blocks[0].lines.len(), 12);
    }
    assert!(
        elapsed.as_millis() < 250,
        "20-file AST grouping & re-indentation analysis took {}ms (budget < 250ms)",
        elapsed.as_millis()
    );
}
