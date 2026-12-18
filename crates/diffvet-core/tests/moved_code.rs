//! Multi-file and multi-language integration tests for Issue #58:
//! - Exact intra-file moves (top <-> bottom relocation -> `MechanicalReason::MovedCode`)
//! - Exact cross-file moves (modified -> modified and deleted file -> added file)
//! - Re-indented and re-wrapped moves (top-level <-> nested `mod`/`impl`/`class`)
//! - Modified moves above `[mechanical].move_similarity_threshold` with accurate `edited_lines`
//!   and `unchanged_local_lines`/`edited_local_lines` delta coordinates
//! - Statement-block extraction into a newly named helper function
//! - Smell promotion safety (an exact moved block containing a smell still promotes to `Flagged`)
//! - Mixed-hunk safety (a moved block + substantive new code in the same hunk stays in `CoreLogic`)
//! - Negative boilerplate & in-place edit tests (no false positives on short getters/setters,
//!   unrelated scaffolding functions, or in-place rewrites)
//! - `[mechanical].collapse_moved_code` and `[mechanical].move_similarity_threshold` config validation
//! - Multi-language coverage across Rust, TypeScript, Python, C#, and Go.

use std::path::{Path, PathBuf};

use diffvet_core::{
    Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, FlagReason, Hunk, HunkId,
    MechanicalReason, MoveDirection, MoveKind, MovedBlockKind, ReviewLane, RuleEngine,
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

fn modified_file(path: &str, before: &str, after: &str) -> FileDiff {
    let pb = PathBuf::from(path);
    let ops = compute_lcs_ops(before, after);
    let hunks = group_ops_into_hunks(&pb, &ops, 3);
    FileDiff::new(pb, None, FileStatus::Modified, hunks).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    )
}

fn added_file(path: &str, after: &str) -> FileDiff {
    let pb = PathBuf::from(path);
    let lines: Vec<DiffLine> = after
        .lines()
        .enumerate()
        .map(|(idx, content)| DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(to_line_no(idx)),
            content: content.to_owned(),
        })
        .collect();
    let new_count = to_count(lines.len());
    let id = HunkId::compute(&pb, 0, 0, 1, new_count, &lines);
    let hunk = Hunk {
        id,
        header: format!("@@ -0,0 +1,{new_count} @@"),
        section_header: None,
        old_start: 0,
        old_count: 0,
        new_start: 1,
        new_count,
        lines,
    };
    FileDiff::new(pb, None, FileStatus::Added, vec![hunk])
        .with_contents(None, Some(after.as_bytes().to_vec()))
}

fn deleted_file(path: &str, before: &str) -> FileDiff {
    let pb = PathBuf::from(path);
    let lines: Vec<DiffLine> = before
        .lines()
        .enumerate()
        .map(|(idx, content)| DiffLine {
            kind: DiffLineKind::Removed,
            old_line_no: Some(to_line_no(idx)),
            new_line_no: None,
            content: content.to_owned(),
        })
        .collect();
    let old_count = to_count(lines.len());
    let id = HunkId::compute(&pb, 1, old_count, 0, 0, &lines);
    let hunk = Hunk {
        id,
        header: format!("@@ -1,{old_count} +0,0 @@"),
        section_header: None,
        old_start: 1,
        old_count,
        new_start: 0,
        new_count: 0,
        lines,
    };
    FileDiff::new(pb, None, FileStatus::Deleted, vec![hunk])
        .with_contents(Some(before.as_bytes().to_vec()), None)
}

#[test]
fn detects_exact_intra_file_move_as_mechanical_moved_code() {
    let before = "\
fn compute_invoice_tax(subtotal: f64, rate: f64, discount: f64) -> f64 {
    let net = (subtotal - discount).max(0.0);
    let clamped = rate.clamp(0.0, 1.0);
    let tax = net * clamped;
    (tax * 100.0).round() / 100.0
}

fn alpha_anchor(x: i32) -> i32 {
    x + 1
}

fn beta_anchor(x: i32) -> i32 {
    x + 2
}

fn gamma_anchor(x: i32) -> i32 {
    x + 3
}

fn delta_anchor(x: i32) -> i32 {
    x + 4
}
";
    let after = "\
fn alpha_anchor(x: i32) -> i32 {
    x + 1
}

fn beta_anchor(x: i32) -> i32 {
    x + 2
}

fn gamma_anchor(x: i32) -> i32 {
    x + 3
}

fn delta_anchor(x: i32) -> i32 {
    x + 4
}

fn compute_invoice_tax(subtotal: f64, rate: f64, discount: f64) -> f64 {
    let net = (subtotal - discount).max(0.0);
    let clamped = rate.clamp(0.0, 1.0);
    let tax = net * clamped;
    (tax * 100.0).round() / 100.0
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![modified_file("src/billing.rs", before, after)],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    assert_eq!(report.moved_blocks.len(), 1);
    let rec = &report.moved_blocks[0];
    assert_eq!(rec.kind, MoveKind::Exact);
    assert_eq!(rec.block_kind, MovedBlockKind::Function);
    assert!(!rec.is_cross_file);
    assert_eq!(rec.symbol_name.as_deref(), Some("compute_invoice_tax"));
    assert_eq!(rec.source_line_start, 1);
    assert_eq!(rec.source_line_end, 6);
    assert_eq!(rec.target_line_start, 17);
    assert_eq!(rec.target_line_end, 22);
    assert_eq!(rec.edited_lines, 0);

    let file = report.file_by_path(Path::new("src/billing.rs")).unwrap();
    assert_eq!(file.lane, ReviewLane::Mechanical);
    assert_eq!(file.mechanical_reason, Some(MechanicalReason::MovedCode));
    assert_eq!(file.hunks.len(), 2);
    assert!(file.hunks.iter().all(|h| {
        h.lane == ReviewLane::Mechanical && h.mechanical_reason == Some(MechanicalReason::MovedCode)
    }));
    assert_eq!(
        file.hunks[0].move_provenance[0].direction,
        MoveDirection::MovedTo
    );
    assert_eq!(
        file.hunks[0].move_provenance[0].badge_label(),
        "Moved to src/billing.rs:L17-L22 (unchanged)"
    );
    assert_eq!(
        file.hunks[1].move_provenance[0].direction,
        MoveDirection::MovedFrom
    );
    assert_eq!(
        file.hunks[1].move_provenance[0].badge_label(),
        "Moved from src/billing.rs:L1-L6 (unchanged)"
    );
}

#[test]
fn detects_exact_cross_file_move_including_deleted_to_added_file() {
    let moved_fn = "\
fn normalize_ledger_entries(entries: &[f64], floor: f64) -> Vec<f64> {
    let mut normalized = Vec::with_capacity(entries.len());
    for value in entries {
        let clamped = if *value < floor { floor } else { *value };
        normalized.push((clamped * 100.0).round() / 100.0);
    }
    normalized
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            deleted_file("src/legacy_ledger.rs", moved_fn),
            added_file("src/ledger/normalize.rs", moved_fn),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    assert_eq!(report.moved_blocks.len(), 1);
    let rec = &report.moved_blocks[0];
    assert_eq!(rec.kind, MoveKind::Exact);
    assert!(rec.is_cross_file);
    assert_eq!(rec.moved_from_anchor(), "src/legacy_ledger.rs:L1-L8");
    assert_eq!(rec.moved_to_anchor(), "src/ledger/normalize.rs:L1-L8");

    let old_file = report
        .file_by_path(Path::new("src/legacy_ledger.rs"))
        .unwrap();
    let new_file = report
        .file_by_path(Path::new("src/ledger/normalize.rs"))
        .unwrap();
    assert_eq!(old_file.lane, ReviewLane::Mechanical);
    assert_eq!(
        old_file.mechanical_reason,
        Some(MechanicalReason::MovedCode)
    );
    assert_eq!(new_file.lane, ReviewLane::Mechanical);
    assert_eq!(
        new_file.mechanical_reason,
        Some(MechanicalReason::MovedCode)
    );
    assert_eq!(
        new_file.hunks[0].move_provenance[0].badge_label(),
        "Moved from src/legacy_ledger.rs:L1-L8 (unchanged)"
    );
}

#[test]
fn detects_reindented_and_rewrapped_cross_file_move_as_exact() {
    let old_before = "\
fn keep_existing() -> usize {
    42
}

fn calculate_shipping(weight_kg: f64, distance_km: f64, express: bool) -> f64 {
    let base = weight_kg * 1.25 + distance_km * 0.08;
    let multiplier = if express { 1.75 } else { 1.0 };
    (base * multiplier * 100.0).round() / 100.0
}
";
    let old_after = "\
fn keep_existing() -> usize {
    42
}
";
    let new_before = "\
pub struct ShippingCalculator;

impl ShippingCalculator {
    pub fn label(&self) -> &'static str {
        \"standard\"
    }
}
";
    let new_after = "\
pub struct ShippingCalculator;

impl ShippingCalculator {
    pub fn label(&self) -> &'static str {
        \"standard\"
    }

    fn calculate_shipping(
        weight_kg: f64,
        distance_km: f64,
        express: bool,
    ) -> f64 {
        let base = weight_kg * 1.25 + distance_km * 0.08;
        let multiplier = if express { 1.75 } else { 1.0 };
        (base * multiplier * 100.0).round() / 100.0
    }
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/old.rs", old_before, old_after),
            modified_file("src/shipping.rs", new_before, new_after),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    assert_eq!(report.moved_blocks.len(), 1);
    assert_eq!(report.moved_blocks[0].kind, MoveKind::Exact);
    assert_eq!(report.moved_blocks[0].edited_lines, 0);

    let shipping = report.file_by_path(Path::new("src/shipping.rs")).unwrap();
    assert_eq!(shipping.lane, ReviewLane::Mechanical);
    assert_eq!(
        shipping.mechanical_reason,
        Some(MechanicalReason::MovedCode)
    );
    assert_eq!(
        shipping.hunks[0].move_provenance[0].badge_label(),
        "Moved from src/old.rs:L5-L9 (unchanged)"
    );
}

#[test]
fn modified_move_stays_core_logic_and_reports_exact_intra_move_delta() {
    let old_before = "\
fn keep_anchor() -> usize {
    1
}

fn process_payment_batch(amounts: &[f64], fee_rate: f64, cap: f64) -> f64 {
    let mut total = 0.0;
    for amount in amounts {
        if *amount > 0.0 {
            let fee = (*amount * fee_rate).min(cap);
            total += *amount - fee;
        }
    }
    let rounded = (total * 100.0).round() / 100.0;
    rounded.max(0.0)
}
";
    let old_after = "\
fn keep_anchor() -> usize {
    1
}
";
    let new_before = "\
fn existing_target() -> usize {
    2
}
";
    let new_after = "\
fn existing_target() -> usize {
    2
}

fn process_payment_batch(amounts: &[f64], fee_rate: f64, cap: f64) -> f64 {
    let mut total = 0.0;
    for amount in amounts {
        if *amount > 0.0 {
            let fee = (*amount * fee_rate).min(cap * 2.0);
            total += *amount - fee;
        }
    }
    let rounded = (total * 100.0).ceil() / 100.0;
    rounded.max(0.0)
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/old.rs", old_before, old_after),
            modified_file("src/payments.rs", new_before, new_after),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    assert_eq!(report.moved_blocks.len(), 1);
    let rec = &report.moved_blocks[0];
    assert_eq!(rec.kind, MoveKind::Modified);
    assert_eq!(rec.edited_lines, 2);
    assert!(rec.similarity() >= 0.80);

    let payments = report.file_by_path(Path::new("src/payments.rs")).unwrap();
    assert_eq!(payments.lane, ReviewLane::CoreLogic);
    assert_eq!(payments.mechanical_reason, None);
    let prov = &payments.hunks[0].move_provenance[0];
    assert_eq!(prov.kind, MoveKind::Modified);
    assert_eq!(prov.edited_lines, 2);
    assert_eq!(
        prov.badge_label(),
        "Moved from src/old.rs:L5-L15 (2 lines edited)"
    );
    // Lines 9 and 13 in src/payments.rs are the 2 edited lines; the rest are unchanged!
    assert_eq!(prov.edited_local_lines, vec![9, 13]);
    assert!(prov.unchanged_local_lines.contains(&5));
    assert!(prov.unchanged_local_lines.contains(&14));
}

#[test]
fn detects_extracted_statement_block_into_new_helper_function() {
    let old_before = "\
fn render_summary(values: &[i64], threshold: i64) -> i64 {
    let mut acc = 0;
    for value in values {
        if *value >= threshold {
            let weighted = value.saturating_mul(3);
            acc = acc.saturating_add(weighted);
        }
    }
    acc
}
";
    let old_after = "\
fn render_summary(values: &[i64], threshold: i64) -> i64 {
    accumulate_weighted_values(values, threshold)
}
";
    let helper_before = "\
fn existing_helper() -> i64 {
    0
}
";
    let helper_after = "\
fn existing_helper() -> i64 {
    0
}

fn accumulate_weighted_values(values: &[i64], threshold: i64) -> i64 {
    let mut acc = 0;
    for value in values {
        if *value >= threshold {
            let weighted = value.saturating_mul(3);
            acc = acc.saturating_add(weighted);
        }
    }
    acc
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/report.rs", old_before, old_after),
            modified_file("src/helpers.rs", helper_before, helper_after),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    assert_eq!(
        report.moved_blocks.len(),
        1,
        "expected extracted loop/block to be detected: {:?}",
        report.moved_blocks
    );
    let rec = &report.moved_blocks[0];
    assert_eq!(rec.source_path, PathBuf::from("src/report.rs"));
    assert_eq!(rec.target_path, PathBuf::from("src/helpers.rs"));
}

#[test]
fn exact_move_with_smell_finding_still_promotes_to_flagged() {
    let old_before = "\
fn keep_old() -> usize {
    1
}

fn run_sync_job(items: &[String], retries: usize) -> usize {
    let mut processed = 0;
    for item in items {
        if !item.is_empty() && retries > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            processed += 1;
        }
    }
    processed
}
";
    let old_after = "\
fn keep_old() -> usize {
    1
}
";
    let new_before = "\
fn keep_new() -> usize {
    2
}
";
    let new_after = "\
fn keep_new() -> usize {
    2
}

fn run_sync_job(items: &[String], retries: usize) -> usize {
    let mut processed = 0;
    for item in items {
        if !item.is_empty() && retries > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            processed += 1;
        }
    }
    processed
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/old_worker.rs", old_before, old_after),
            modified_file("src/new_worker.rs", new_before, new_after),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    let new_file = report.file_by_path(Path::new("src/new_worker.rs")).unwrap();
    assert_eq!(
        new_file.lane,
        ReviewLane::Flagged,
        "moved block containing sleep smell MUST promote to Flagged"
    );
    assert!(new_file.flag_reasons.contains(&FlagReason::SmellFinding));
    // Mechanical reason and move provenance are still preserved for reviewer transparency.
    assert_eq!(
        new_file.hunks[0].mechanical_reason,
        Some(MechanicalReason::MovedCode)
    );
    assert_eq!(new_file.hunks[0].move_provenance.len(), 1);
}

#[test]
fn mixed_hunk_with_moved_function_and_new_code_stays_core_logic() {
    let old_before = "\
fn anchor() -> i32 { 0 }

fn compute_fee(amount: f64, bps: f64) -> f64 {
    let rate = bps / 10_000.0;
    let raw = amount * rate;
    (raw * 100.0).round() / 100.0
}
";
    let old_after = "fn anchor() -> i32 { 0 }\n";
    let new_before = "fn existing() -> i32 { 1 }\n";
    let new_after = "\
fn existing() -> i32 { 1 }

fn compute_fee(amount: f64, bps: f64) -> f64 {
    let rate = bps / 10_000.0;
    let raw = amount * rate;
    (raw * 100.0).round() / 100.0
}

fn brand_new_business_logic(x: i32) -> i32 {
    x * 42 + 7
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/old.rs", old_before, old_after),
            modified_file("src/new.rs", new_before, new_after),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    let new_file = report.file_by_path(Path::new("src/new.rs")).unwrap();
    assert_eq!(new_file.lane, ReviewLane::CoreLogic);
    assert_eq!(new_file.hunks[0].mechanical_reason, None);
    assert_eq!(new_file.hunks[0].move_provenance.len(), 1);
}

#[test]
fn avoids_false_positives_on_short_boilerplate_getters() {
    let boiler_old_before = "\
struct A { id: u64, name: String }
impl A {
    fn get_id(&self) -> u64 {
        self.id
    }
    fn set_name(&mut self, name: String) {
        self.name = name;
    }
}
";
    let boiler_old_after = "struct A { id: u64, name: String }\nimpl A {}\n";
    let boiler_new_before = "struct B { id: u64, name: String }\nimpl B {}\n";
    let boiler_new_after = "\
struct B { id: u64, name: String }
impl B {
    fn get_id(&self) -> u64 {
        self.id
    }
    fn set_name(&mut self, name: String) {
        self.name = name;
    }
}
";
    let diff_short = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/a.rs", boiler_old_before, boiler_old_after),
            modified_file("src/b.rs", boiler_new_before, boiler_new_after),
        ],
    );
    let report_short =
        RuleEngine::with_all_defaults().analyze_report(&diff_short, &Config::default());
    assert!(
        report_short.moved_blocks.is_empty(),
        "short boilerplate getters/setters must not trigger moved code: {:?}",
        report_short.moved_blocks
    );
}

#[test]
fn avoids_false_positives_on_unrelated_scaffolding_functions() {
    let scaff_old_before = "\
fn anchor() {}

fn load_customer_profile(db: &Database, customer_id: u64) -> Result<String, String> {
    if customer_id == 0 {
        return Err(String::from(\"missing customer\"));
    }
    let record = db.fetch_customer(customer_id)?;
    Ok(record.display_name.trim().to_owned())
}
";
    let scaff_old_after = "fn anchor() {}\n";
    let scaff_new_before = "fn anchor() {}\n";
    let scaff_new_after = "\
fn anchor() {}

fn archive_invoice_receipt(store: &Ledger, invoice_no: u64) -> Result<String, String> {
    if invoice_no == 0 {
        return Err(String::from(\"missing invoice\"));
    }
    let receipt = store.fetch_receipt(invoice_no)?;
    Ok(receipt.serial_code.trim().to_owned())
}
";
    let diff_scaff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file("src/customers.rs", scaff_old_before, scaff_old_after),
            modified_file("src/invoices.rs", scaff_new_before, scaff_new_after),
        ],
    );
    let report_scaff =
        RuleEngine::with_all_defaults().analyze_report(&diff_scaff, &Config::default());
    assert!(
        report_scaff.moved_blocks.is_empty(),
        "unrelated functions sharing boilerplate control flow must not match: {:?}",
        report_scaff.moved_blocks
    );
}

#[test]
fn avoids_false_positives_on_in_place_edits() {
    let inplace_before = "\
fn compute_score(values: &[i64], weight: i64, bonus: i64) -> i64 {
    let mut sum = 0;
    for value in values {
        sum += *value * weight;
    }
    sum + bonus
}
";
    let inplace_after = "\
fn compute_score(values: &[i64], weight: i64, bonus: i64) -> i64 {
    let mut sum = 1;
    for value in values {
        sum += *value * weight + 1;
    }
    sum + bonus * 2
}
";
    let diff_inplace = DiffSet::new(
        "test",
        None,
        vec![modified_file("src/score.rs", inplace_before, inplace_after)],
    );
    let report_inplace =
        RuleEngine::with_all_defaults().analyze_report(&diff_inplace, &Config::default());
    assert!(
        report_inplace.moved_blocks.is_empty(),
        "in-place edit must not be reported as an intra-file move: {:?}",
        report_inplace.moved_blocks
    );
}

#[test]
fn respects_mechanical_move_config_toggles_and_validation() {
    let moved_fn = "\
fn compute_shipping_fee(weight: f64, zone: u32, insured: bool) -> f64 {
    let base = weight * 2.5 + f64::from(zone) * 1.1;
    let surcharge = if insured { 4.5 } else { 0.0 };
    (base + surcharge).max(1.0)
}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            deleted_file("src/old.rs", moved_fn),
            added_file("src/new.rs", moved_fn),
        ],
    );

    let disabled_cfg = Config::from_toml_str(
        "[mechanical]\ncollapse_moved_code = false\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid config");
    assert!(!disabled_cfg.mechanical.collapse_moved_code);

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &disabled_cfg);
    // Provenance is still detected, but lane stays CoreLogic when collapse_moved_code = false.
    assert_eq!(report.moved_blocks.len(), 1);
    let new_file = report.file_by_path(Path::new("src/new.rs")).unwrap();
    assert_eq!(new_file.lane, ReviewLane::CoreLogic);
    assert_eq!(new_file.mechanical_reason, None);
    assert_eq!(new_file.hunks[0].move_provenance.len(), 1);

    // Invalid similarity thresholds are rejected cleanly.
    assert!(
        Config::from_toml_str(
            "[mechanical]\nmove_similarity_threshold = 0.25\n",
            Path::new(".diffvet.toml")
        )
        .is_err()
    );
    assert!(
        Config::from_toml_str(
            "[mechanical]\nmove_similarity_threshold = 1.2\n",
            Path::new(".diffvet.toml")
        )
        .is_err()
    );
    let custom_thresh = Config::from_toml_str(
        "[mechanical]\nmove_similarity_threshold = 0.90\n",
        Path::new(".diffvet.toml"),
    )
    .expect("valid threshold");
    assert!((custom_thresh.mechanical.move_similarity_threshold() - 0.90).abs() < 1e-6);
}

#[test]
fn detects_cross_file_moves_across_typescript_python_csharp_and_go() {
    let ts_fn = "\
function calculateDiscountedTotal(prices: number[], couponPct: number): number {
  const clamped = Math.min(Math.max(couponPct, 0), 0.5);
  let subtotal = 0;
  for (const price of prices) {
    subtotal += Math.max(price, 0);
  }
  return Math.round(subtotal * (1 - clamped) * 100) / 100;
}
";
    let py_fn = "\
def calculate_discounted_total(prices, coupon_pct):
    clamped = min(max(coupon_pct, 0.0), 0.5)
    subtotal = 0.0
    for price in prices:
        if price > 0.0:
            subtotal += price
    return round(subtotal * (1.0 - clamped), 2)
";
    let cs_fn = "\
class BillingHelper {
    decimal CalculateDiscountedTotal(decimal[] prices, decimal couponPct) {
        var clamped = Math.Clamp(couponPct, 0m, 0.5m);
        decimal subtotal = 0m;
        foreach (var price in prices) {
            if (price > 0m) subtotal += price;
        }
        return Math.Round(subtotal * (1m - clamped), 2);
    }
}
";
    let go_header = "package billing\n\nfunc keep() int {\n\treturn 1\n}\n";
    let go_with_fn = "\
package billing

func keep() int {
	return 1
}

func calculateDiscountedTotal(prices []float64, couponPct float64) float64 {
	if couponPct < 0 {
		couponPct = 0
	}
	if couponPct > 0.5 {
		couponPct = 0.5
	}
	subtotal := 0.0
	for _, price := range prices {
		if price > 0 {
			subtotal += price
		}
	}
	return subtotal * (1.0 - couponPct)
}
";

    let diff = DiffSet::new(
        "test",
        None,
        vec![
            deleted_file("web/old.ts", ts_fn),
            added_file("web/pricing.ts", ts_fn),
            deleted_file("py/old.py", py_fn),
            added_file("py/pricing.py", py_fn),
            deleted_file("dotnet/Old.cs", cs_fn),
            added_file("dotnet/Pricing.cs", cs_fn),
            modified_file("go/old.go", go_with_fn, go_header),
            modified_file("go/pricing.go", go_header, go_with_fn),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());

    assert_eq!(report.moved_blocks.len(), 4);
    for target in [
        "web/pricing.ts",
        "py/pricing.py",
        "dotnet/Pricing.cs",
        "go/pricing.go",
    ] {
        let file = report.file_by_path(Path::new(target)).unwrap();
        assert_eq!(
            file.lane,
            ReviewLane::Mechanical,
            "expected {target} to collapse to Mechanical"
        );
        assert_eq!(file.mechanical_reason, Some(MechanicalReason::MovedCode));
    }
}

#[test]
fn detects_intra_file_impl_type_move_within_single_merged_hunk() {
    let before = "\
struct Calculator;

impl Calculator {
    fn compute_total(&self, subtotal: f64, tax_rate: f64) -> f64 {
        let clamped = tax_rate.clamp(0.0, 1.0);
        let tax = subtotal * clamped;
        (subtotal + tax).round()
    }
}

fn anchor_between(a: i32, b: i32) -> i32 {
    let step_one = a + 1;
    let step_two = b + 2;
    let step_three = step_one + step_two;
    let step_four = step_three * 2;
    let step_five = step_four - 1;
    let step_six = step_five + a;
    step_six + b
}
";
    let after = "\
struct Calculator;

fn anchor_between(a: i32, b: i32) -> i32 {
    let step_one = a + 1;
    let step_two = b + 2;
    let step_three = step_one + step_two;
    let step_four = step_three * 2;
    let step_five = step_four - 1;
    let step_six = step_five + a;
    step_six + b
}

impl Calculator {
    fn compute_total(&self, subtotal: f64, tax_rate: f64) -> f64 {
        let clamped = tax_rate.clamp(0.0, 1.0);
        let tax = subtotal * clamped;
        (subtotal + tax).round()
    }
}
";
    let pb = PathBuf::from("src/calc.rs");
    let ops = compute_lcs_ops(before, after);
    // Use context = 6 so both the deletion and insertion of `impl Calculator` merge into one hunk.
    let hunks = group_ops_into_hunks(&pb, &ops, 6);
    assert_eq!(hunks.len(), 1);
    let file = FileDiff::new(pb, None, FileStatus::Modified, hunks).with_contents(
        Some(before.as_bytes().to_vec()),
        Some(after.as_bytes().to_vec()),
    );
    let diff = DiffSet::new("test", None, vec![file]);

    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());
    assert_eq!(
        report.moved_blocks.len(),
        1,
        "intra-file impl move inside a single merged hunk must be detected"
    );
    assert_eq!(report.moved_blocks[0].kind, MoveKind::Exact);
    assert_eq!(report.moved_blocks[0].block_kind, MovedBlockKind::Type);
    let file = report.file_by_path(Path::new("src/calc.rs")).unwrap();
    assert_eq!(file.lane, ReviewLane::Mechanical);
    assert_eq!(file.mechanical_reason, Some(MechanicalReason::MovedCode));
}

#[test]
fn blank_line_padded_short_function_cannot_bypass_min_lines() {
    let padded_fn = "\
fn tiny_padded(alpha: i32, beta: i32, gamma: i32, delta: i32) -> i32 {

    alpha + beta + gamma + delta

}
";
    let diff = DiffSet::new(
        "test",
        None,
        vec![
            deleted_file("src/old_pad.rs", padded_fn),
            added_file("src/new_pad.rs", padded_fn),
        ],
    );
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &Config::default());
    assert!(
        report.moved_blocks.is_empty(),
        "blank-line-padded block with <4 non-empty lines must be rejected on added/deleted files: {:?}",
        report.moved_blocks
    );

    let mod_diff = DiffSet::new(
        "test",
        None,
        vec![
            modified_file(
                "src/old_pad.rs",
                &format!("fn keep() {{}}\n\n{padded_fn}"),
                "fn keep() {}\n",
            ),
            modified_file(
                "src/new_pad.rs",
                "fn keep() {}\n",
                &format!("fn keep() {{}}\n\n{padded_fn}"),
            ),
        ],
    );
    let mod_report = RuleEngine::with_all_defaults().analyze_report(&mod_diff, &Config::default());
    assert!(
        mod_report.moved_blocks.is_empty(),
        "blank-line-padded block with <4 non-empty lines must be rejected: {:?}",
        mod_report.moved_blocks
    );
}
