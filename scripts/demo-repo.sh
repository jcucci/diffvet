#!/usr/bin/env bash
set -euo pipefail

# Generates a disposable local git repository in /tmp for manual interactive QA
# of `diffvet review` (Ratatui TUI) and `diffvet check`, covering all three risk
# lanes (Flagged, Core Logic, Mechanical), multi-hunk scrolling, AST-aware
# orphan-delimiter hunk grouping & wrapped-block re-indentation collapsing,
# themes, custom keybindings, and optional `diffvet-roslyn` (C#) + `diffvet-rust` (Rust) deep
# semantic analyzers without touching ~/.config/diffvet/config.toml.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

DEMO_DIR="/tmp/diffvet-demo"
THEME_PRESET="ansi"
LINE_NUMBERS="hybrid"
BORDER_STYLE="rounded"
MODE="working-tree"
CUSTOM_KEYS=0
ENABLE_ROSLYN="auto"
ENABLE_RUST="auto"
RUN_TUI=1

usage() {
  cat <<'EOF'
Usage: scripts/demo-repo.sh [OPTIONS]

Creates a fresh disposable local git repository populated with Flagged,
Core Logic, and Mechanical changes across multiple languages (including Rust
changes triggering `diffvet-rust` breaking public APIs with cross-crate caller
impact, Clippy panic/unsafe/lock hazards, and unused symbols, plus C# changes
for `diffvet-roslyn`), then launches `diffvet review` with an isolated
XDG_CONFIG_HOME.

Options:
  --dir <path>            Target directory for the demo repo (default: /tmp/diffvet-demo)
  --mode <mode>           Diff source to review: working-tree | staged | range (default: working-tree)
  --theme <preset>        Theme preset: ansi | dark | light | catppuccin | tokyo-night (default: ansi)
  --line-numbers <mode>   Line-number gutter: hybrid | absolute | relative | off (default: hybrid)
  --border-style <style>  Pane border style: rounded | plain | double | thick (default: rounded)
  --custom-keys           Enable sample custom [keybindings] (ctrl+n/ctrl+p, f1 help, ctrl+q quit, space m)
  --roslyn                Require building and enabling the `diffvet-roslyn` C# deep analyzer sidecar
  --no-roslyn             Disable the `diffvet-roslyn` deep analyzer sidecar
  --rust                  Require building and enabling the `diffvet-rust` Rust deep analyzer sidecar
  --no-rust               Disable the `diffvet-rust` deep analyzer sidecar
  --no-run                Generate the demo repo and print launch commands without starting the TUI
  -h, --help              Show this help message

Examples:
  scripts/demo-repo.sh
  scripts/demo-repo.sh --theme catppuccin --custom-keys
  scripts/demo-repo.sh --mode staged --line-numbers absolute
  scripts/demo-repo.sh --rust --no-roslyn --no-run
  scripts/demo-repo.sh --no-run
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dir)
      DEMO_DIR="${2:?missing value for --dir}"
      shift 2
      ;;
    --mode)
      MODE="${2:?missing value for --mode}"
      shift 2
      ;;
    --theme)
      THEME_PRESET="${2:?missing value for --theme}"
      shift 2
      ;;
    --line-numbers)
      LINE_NUMBERS="${2:?missing value for --line-numbers}"
      shift 2
      ;;
    --border-style)
      BORDER_STYLE="${2:?missing value for --border-style}"
      shift 2
      ;;
    --custom-keys)
      CUSTOM_KEYS=1
      shift
      ;;
    --roslyn)
      ENABLE_ROSLYN="on"
      shift
      ;;
    --no-roslyn)
      ENABLE_ROSLYN="off"
      shift
      ;;
    --rust)
      ENABLE_RUST="on"
      shift
      ;;
    --no-rust)
      ENABLE_RUST="off"
      shift
      ;;
    --no-run)
      RUN_TUI=0
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "${MODE}" in
  working-tree|staged|range) ;;
  *)
    echo "Invalid --mode '${MODE}'; expected working-tree, staged, or range" >&2
    exit 2
    ;;
esac

case "${THEME_PRESET}" in
  ansi|dark|light|catppuccin|tokyo-night) ;;
  *)
    echo "Invalid --theme '${THEME_PRESET}'; expected ansi, dark, light, catppuccin, or tokyo-night" >&2
    exit 2
    ;;
esac

case "${LINE_NUMBERS}" in
  hybrid|absolute|relative|off) ;;
  *)
    echo "Invalid --line-numbers '${LINE_NUMBERS}'; expected hybrid, absolute, relative, or off" >&2
    exit 2
    ;;
esac

case "${BORDER_STYLE}" in
  rounded|plain|double|thick) ;;
  *)
    echo "Invalid --border-style '${BORDER_STYLE}'; expected rounded, plain, double, or thick" >&2
    exit 2
    ;;
esac

DEMO_DIR="${DEMO_DIR%/}"
case "${DEMO_DIR}" in
  ""|"/"|"."|".."|"${HOME%/}"|"${REPO_ROOT%/}")
    echo "Refusing to use unsafe directory: '${DEMO_DIR}'" >&2
    exit 2
    ;;
esac

XDG_DIR="${DEMO_DIR}/.demo-xdg"
WORK_DIR="${DEMO_DIR}/repo"

# Only reset the managed subdirectories so unrelated files in a user-chosen parent are never deleted.
rm -rf "${XDG_DIR}" "${WORK_DIR}"
mkdir -p "${XDG_DIR}/diffvet" "${WORK_DIR}"

# Write isolated user config so real ~/.config/diffvet/config.toml is never touched.
cat > "${XDG_DIR}/diffvet/config.toml" <<EOF
[ui]
line_numbers = "${LINE_NUMBERS}"
syntax_highlighting = true
border_style = "${BORDER_STYLE}"

[theme]
preset = "${THEME_PRESET}"
EOF

if [[ "${CUSTOM_KEYS}" -eq 1 ]]; then
  cat >> "${XDG_DIR}/diffvet/config.toml" <<'EOF'

[keybindings]
next_hunk = "ctrl+n"
prev_hunk = "ctrl+p"
help = "f1"
quit = "ctrl+q"
toggle_mechanical = "space m"
next_unreviewed = "enter"
EOF
fi

ROSLYN_ACTIVE=0
ROSLYN_PROJ="${REPO_ROOT}/analyzers/diffvet-roslyn/src/Diffvet.Roslyn/Diffvet.Roslyn.csproj"
ROSLYN_BIN="${REPO_ROOT}/analyzers/diffvet-roslyn/src/Diffvet.Roslyn/bin/Debug/net10.0/diffvet-roslyn"

if [[ "${ENABLE_ROSLYN}" != "off" ]] && [[ -f "${ROSLYN_PROJ}" ]]; then
  if command -v dotnet >/dev/null 2>&1; then
    if [[ ! -x "${ROSLYN_BIN}" ]]; then
      echo "Building diffvet-roslyn sidecar..."
      if ! dotnet build --nologo -v q "${ROSLYN_PROJ}"; then
        if [[ "${ENABLE_ROSLYN}" == "on" ]]; then
          echo "Failed to build diffvet-roslyn sidecar (--roslyn was requested)" >&2
          exit 1
        fi
        echo "Warning: diffvet-roslyn build failed; continuing without Roslyn sidecar" >&2
      fi
    fi

    if [[ -x "${ROSLYN_BIN}" ]]; then
      ROSLYN_ACTIVE=1
      cat >> "${XDG_DIR}/diffvet/config.toml" <<EOF

[[analyzers]]
name = "roslyn"
command = ["${ROSLYN_BIN}", "--stdio"]
extensions = ["cs"]
timeout_ms = 20000
ignore = ["**/*.g.cs", "**/*.Designer.cs"]
EOF
    fi
  elif [[ "${ENABLE_ROSLYN}" == "on" ]]; then
    echo "Error: --roslyn requested, but 'dotnet' SDK was not found on PATH" >&2
    exit 1
  fi
fi

RUST_ACTIVE=0
RUST_MANIFEST="${REPO_ROOT}/analyzers/diffvet-rust/Cargo.toml"
RUST_BIN="${REPO_ROOT}/analyzers/diffvet-rust/target/debug/diffvet-rust"

if [[ "${ENABLE_RUST}" != "off" ]] && [[ -f "${RUST_MANIFEST}" ]]; then
  if command -v cargo >/dev/null 2>&1; then
    echo "Building diffvet-rust sidecar..."
    if ! cargo build -q --locked --manifest-path "${RUST_MANIFEST}"; then
      if [[ "${ENABLE_RUST}" == "on" ]]; then
        echo "Failed to build diffvet-rust sidecar (--rust was requested)" >&2
        exit 1
      fi
      echo "Warning: diffvet-rust build failed; continuing without Rust sidecar" >&2
    fi

    if [[ -x "${RUST_BIN}" ]]; then
      RUST_ACTIVE=1
      cat >> "${XDG_DIR}/diffvet/config.toml" <<EOF

[[analyzers]]
name = "rust"
command = ["${RUST_BIN}", "--stdio"]
extensions = ["rs"]
timeout_ms = 25000
ignore = ["**/target/**"]
options = { hunk_scoped = true, caller_impact = true, check_clippy = true }
EOF
    fi
  elif [[ "${ENABLE_RUST}" == "on" ]]; then
    echo "Error: --rust requested, but 'cargo' was not found on PATH" >&2
    exit 1
  fi
fi

git -C "${WORK_DIR}" init -q -b main
git -C "${WORK_DIR}" config user.name "Demo Reviewer"
git -C "${WORK_DIR}" config user.email "reviewer@example.com"
git -C "${WORK_DIR}" config commit.gpgsign false
git -C "${WORK_DIR}" config core.autocrlf false

cat > "${WORK_DIR}/.gitignore" <<'EOF'
bin/
obj/
target/
EOF

mkdir -p \
  "${WORK_DIR}/src/Orders" \
  "${WORK_DIR}/src/Generated" \
  "${WORK_DIR}/crates/demo-cli/src" \
  "${WORK_DIR}/tests"

# --- Baseline commit ---
cat > "${WORK_DIR}/Cargo.toml" <<'EOF'
[workspace]
resolver = "3"
members = [".", "crates/demo-cli"]

[package]
name = "diffvet-demo"
version = "0.1.0"
edition = "2024"
EOF

cat > "${WORK_DIR}/src/lib.rs" <<'EOF'
pub mod auth;
pub mod billing;
pub mod formatting;
pub mod processor;
EOF

cat > "${WORK_DIR}/src/billing.rs" <<'EOF'
//! Rust billing domain module for manual QA of `diffvet-rust` deep analysis.

#[must_use]
pub fn compute_tax(amount_cents: u64) -> u64 {
    amount_cents / 12
}

pub struct Invoice {
    pub id: u64,
    pub amount_cents: i64,
}

pub enum BillingStatus {
    Pending,
    Paid(u64),
}

pub trait PaymentProcessor {
    fn charge(&self, amount_cents: i64) -> bool;
}

pub fn calculate_invoice(id: u64, amount_cents: i64) -> Invoice {
    Invoice { id, amount_cents }
}

pub fn untouched_legacy_unwrap(value: Option<i64>) -> i64 {
    // Pre-existing untouched line: hunk-scoped `diffvet-rust` must keep this quiet.
    value.unwrap()
}
EOF

cat > "${WORK_DIR}/crates/demo-cli/Cargo.toml" <<'EOF'
[package]
name = "demo-cli"
version = "0.1.0"
edition = "2024"

[dependencies]
diffvet-demo = { path = "../.." }
EOF

cat > "${WORK_DIR}/crates/demo-cli/src/main.rs" <<'EOF'
use diffvet_demo::billing::{BillingStatus, Invoice, PaymentProcessor, calculate_invoice};

struct CliGateway;

impl PaymentProcessor for CliGateway {
    fn charge(&self, amount_cents: i64) -> bool {
        amount_cents > 0
    }
}

fn summarize(invoice: &Invoice, status: BillingStatus) -> i64 {
    match status {
        BillingStatus::Pending => invoice.amount_cents,
        BillingStatus::Paid(tx) => invoice.amount_cents + i64::try_from(tx).unwrap_or(0),
    }
}

fn main() {
    let gateway = CliGateway;
    let invoice = calculate_invoice(7, 2500);
    if gateway.charge(invoice.amount_cents) {
        let _ = summarize(&invoice, BillingStatus::Pending);
    }
}
EOF

cat > "${WORK_DIR}/src/auth.rs" <<'EOF'
pub struct AuthConfig {
    pub issuer: &'static str,
}

pub fn default_api_key() -> &'static str {
    "placeholder-key"
}

pub fn verify_token(token: &str) -> bool {
    !token.trim().is_empty()
}

pub fn refresh_session(user_id: u64) -> bool {
    user_id > 0
}
EOF

cat > "${WORK_DIR}/src/worker.ts" <<'EOF'
export interface Job {
  id: string;
  payload: string;
}

export function processJob(job: Job, execute: (p: string) => void): boolean {
  execute(job.payload);
  return true;
}
EOF

cat > "${WORK_DIR}/tests/auth_tests.rs" <<'EOF'
#[test]
fn verifies_non_empty_tokens() {
    let valid = true;
    assert!(valid);
    assert_eq!(2 + 2, 4);
}

#[test]
fn rejects_expired_tokens() {
    let expired = false;
    assert!(!expired);
}
EOF

cat > "${WORK_DIR}/src/processor.rs" <<'EOF'
//! Multi-hunk core logic module for testing smooth scrolling & hunk jumps.

pub struct BatchItem {
    pub id: u64,
    pub amount_cents: i64,
    pub active: bool,
}

pub fn normalize_amount(amount_cents: i64) -> i64 {
    if amount_cents < 0 {
        0
    } else {
        amount_cents
    }
}

pub fn step_01(v: i64) -> i64 { v + 1 }
pub fn step_02(v: i64) -> i64 { v + 2 }
pub fn step_03(v: i64) -> i64 { v + 3 }
pub fn step_04(v: i64) -> i64 { v + 4 }
pub fn step_05(v: i64) -> i64 { v + 5 }
pub fn step_06(v: i64) -> i64 { v + 6 }
pub fn step_07(v: i64) -> i64 { v + 7 }
pub fn step_08(v: i64) -> i64 { v + 8 }
pub fn step_09(v: i64) -> i64 { v + 9 }
pub fn step_10(v: i64) -> i64 { v + 10 }
pub fn step_11(v: i64) -> i64 { v + 11 }
pub fn step_12(v: i64) -> i64 { v + 12 }
pub fn step_13(v: i64) -> i64 { v + 13 }
pub fn step_14(v: i64) -> i64 { v + 14 }
pub fn step_15(v: i64) -> i64 { v + 15 }

pub fn summarize_active(items: &[BatchItem]) -> i64 {
    items
        .iter()
        .filter(|item| item.active)
        .map(|item| normalize_amount(item.amount_cents))
        .sum()
}

pub fn pad_01(v: i64) -> i64 { v * 2 }
pub fn pad_02(v: i64) -> i64 { v * 3 }
pub fn pad_03(v: i64) -> i64 { v * 4 }
pub fn pad_04(v: i64) -> i64 { v * 5 }
pub fn pad_05(v: i64) -> i64 { v * 6 }
pub fn pad_06(v: i64) -> i64 { v * 7 }
pub fn pad_07(v: i64) -> i64 { v * 8 }
pub fn pad_08(v: i64) -> i64 { v * 9 }
pub fn pad_09(v: i64) -> i64 { v * 10 }
pub fn pad_10(v: i64) -> i64 { v * 11 }
pub fn pad_11(v: i64) -> i64 { v * 12 }
pub fn pad_12(v: i64) -> i64 { v * 13 }
pub fn pad_13(v: i64) -> i64 { v * 14 }
pub fn pad_14(v: i64) -> i64 { v * 15 }
pub fn pad_15(v: i64) -> i64 { v * 16 }

pub fn compute_fee(total_cents: i64) -> i64 {
    total_cents / 50
}
EOF

cat > "${WORK_DIR}/src/Orders/Demo.Orders.csproj" <<'EOF'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net10.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
    <Nullable>enable</Nullable>
  </PropertyGroup>
</Project>
EOF

cat > "${WORK_DIR}/src/Orders/OrderService.cs" <<'EOF'
namespace Demo.Orders;

public sealed class OrderService
{
    public decimal CalculateTotal(decimal subtotal, decimal taxRate)
    {
        return subtotal + (subtotal * taxRate);
    }
}
EOF

cat > "${WORK_DIR}/src/Orders/CheckoutService.cs" <<'EOF'
namespace Demo.Orders;

public sealed record OrderReceipt(string OrderId, decimal Total);

public sealed class CheckoutService
{
    private readonly OrderService _orders;

    public CheckoutService(OrderService orders)
    {
        _orders = orders;
    }

    public OrderReceipt SubmitOrder(string customerId, decimal subtotal, string? couponCode = null)
    {
        var total = _orders.CalculateTotal(subtotal, 0.08m);
        var suffix = string.IsNullOrWhiteSpace(couponCode) ? "std" : couponCode.Trim();
        return new OrderReceipt($"{customerId}-{suffix}", total);
    }
}
EOF

cat > "${WORK_DIR}/src/Orders/CheckoutController.cs" <<'EOF'
namespace Demo.Orders;

public sealed class CheckoutController
{
    private readonly CheckoutService _checkout;

    public CheckoutController(CheckoutService checkout)
    {
        _checkout = checkout;
    }

    public OrderReceipt PostOrder(string customerId, decimal subtotal)
    {
        return _checkout.SubmitOrder(customerId, subtotal, "WELCOME");
    }
}
EOF

cat > "${WORK_DIR}/src/analytics.py" <<'EOF'
def rolling_average(values: list[float]) -> float:
    if not values:
        return 0.0
    return sum(values) / len(values)
EOF

cat > "${WORK_DIR}/src/formatting.rs" <<'EOF'
pub fn format_label(name: &str, count: usize) -> String {
    format!("{name}: {count}")
}
EOF

cat > "${WORK_DIR}/src/pipeline.ts" <<'EOF'
export interface PipelineConfig {
  enabled: boolean;
  region: string;
}

export function runPipeline(batch: string[], config: PipelineConfig): number {
  const cleaned = batch.map((entry) => entry.trim());
  const nonEmpty = cleaned.filter((entry) => entry.length > 0);
  const unique = Array.from(new Set(nonEmpty));
  const tagged = unique.map((entry) => `${config.region}:${entry}`);
  const sorted = tagged.sort();
  return sorted.length;
}
EOF

cat > "${WORK_DIR}/src/migrations.rs" <<'EOF'
//! Schema migration runner demonstrating AST-aware orphan-delimiter hunk grouping.

pub fn apply_schema_migration(dry_run: bool) -> usize {
    let mut executed = 0;
    let sql = r#"
BEGIN;
ALTER TABLE orders ADD COLUMN region TEXT;
UPDATE orders SET region = 'us-east' WHERE region IS NULL;
CREATE INDEX idx_orders_region ON orders(region);
CREATE INDEX idx_orders_created_at ON orders(created_at);
VACUUM ANALYZE orders;
COMMIT;
"#;
    executed += sql.lines().count();
    executed
}

pub fn padding_a() -> u32 { 1 }
pub fn padding_b() -> u32 { 2 }
pub fn padding_c() -> u32 { 3 }
pub fn padding_d() -> u32 { 4 }
pub fn padding_e() -> u32 { 5 }

pub fn migration_version() -> u32 {
    1
}
EOF

cat > "${WORK_DIR}/src/Generated/Models.g.cs" <<'EOF'
// <auto-generated />
namespace Demo.Generated;

public sealed record ModelSnapshot(int Version);
EOF

git -C "${WORK_DIR}" add .
git -C "${WORK_DIR}" commit -q -m "chore: initial baseline"

# --- Apply realistic multi-lane edits ---

# 1. Flagged: secret + stub in src/auth.rs (construct synthetic token dynamically)
SYNTH_KEY="sk_live_""51AbCdEfGhIjKlMnOpQrStUvWxYz1234"
cat > "${WORK_DIR}/src/auth.rs" <<EOF
pub struct AuthConfig {
    pub issuer: &'static str,
}

pub fn default_api_key() -> &'static str {
    "${SYNTH_KEY}"
}

pub fn verify_token(token: &str) -> bool {
    todo!("implement JWT signature validation");
    !token.trim().is_empty()
}

pub fn refresh_session(user_id: u64) -> bool {
    user_id > 0
}
EOF

# 1b. Flagged (Rust deep analyzer `diffvet-rust`): breaking public API drift with cross-crate
#     callers in `crates/demo-cli`, newly introduced `unsafe`, production panic/unwrap/expect/
#     indexing/drop_non_drop/let_underscore_must_use/await_holding_lock hazards, unused symbols,
#     plus `#[cfg(test)]` code that stays quiet.
cat > "${WORK_DIR}/src/billing.rs" <<'EOF'
//! Rust billing domain module for manual QA of `diffvet-rust` deep analysis.

#[must_use]
pub fn compute_tax(amount_cents: u64) -> u64 {
    amount_cents / 12
}

pub struct Invoice {
    pub id: u64,
    amount_cents: i64,
}

pub enum BillingStatus {
    Pending,
    Paid(u64),
    Refunded,
}

pub trait PaymentProcessor {
    fn charge(&self, amount_cents: i64) -> bool;
    fn refund(&self, tx_id: u64) -> bool;
}

struct EmptyMarker {
    _code: u8,
}

pub fn calculate_invoice(id: u64, amount_cents: u64, coupon: Option<&str>) -> Invoice {
    let unused_audit_tag = "demo-audit";
    let _ = compute_tax(amount_cents);
    drop(EmptyMarker { _code: 1 });
    let coupon_code = coupon.unwrap();
    let first_byte = coupon_code.as_bytes()[0];
    if first_byte == 0 {
        panic!("invalid coupon byte");
    }
    let parsed_bonus = coupon.expect("coupon required for invoice bonus").len() as u64;
    let raw_total = unsafe { amount_cents + parsed_bonus };
    compute_tax(raw_total);
    Invoice {
        id,
        amount_cents: i64::try_from(raw_total).unwrap_or(0),
    }
}

pub async fn settle_with_lock(lock: &std::sync::Mutex<u64>) -> u64 {
    if let Ok(guard) = lock.lock() {
        async {}.await;
        return *guard;
    }
    0
}

fn dead_reconciliation_helper() -> u64 {
    42
}

pub fn untouched_legacy_unwrap(value: Option<i64>) -> i64 {
    // Pre-existing untouched line: hunk-scoped `diffvet-rust` must keep this quiet.
    value.unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cfg_test_hazards_stay_quiet() {
        let items = [10_u64, 20];
        let picked = Some(items[0]).unwrap();
        let checked = Some(picked).expect("ok in test");
        if checked == 0 {
            panic!("unreachable in test");
        }
    }
}
EOF

# 2. Flagged: swallowed catch + verbose debug logging in src/worker.ts
cat > "${WORK_DIR}/src/worker.ts" <<'EOF'
export interface Job {
  id: string;
  payload: string;
}

export function processJob(job: Job, execute: (p: string) => void): boolean {
  console.log("starting job", job.id);
  console.log("payload", job.payload);
  console.log("running handler");
  try {
    execute(job.payload);
    return true;
  } catch (err) {
  }
  return false;
}
EOF

# 3. Flagged: assertion drop + skipped test in tests/auth_tests.rs
cat > "${WORK_DIR}/tests/auth_tests.rs" <<'EOF'
#[test]
fn verifies_non_empty_tokens() {
    let valid = true;
    assert!(valid);
}

#[test]
#[ignore = "flaky in local demo"]
fn rejects_expired_tokens() {
    let expired = false;
    assert!(!expired);
}
EOF

# 4. Core Logic: 3-hunk edit in src/processor.rs for smooth scroll & hunk navigation
cat > "${WORK_DIR}/src/processor.rs" <<'EOF'
//! Multi-hunk core logic module for testing smooth scrolling & hunk jumps.

pub struct BatchItem {
    pub id: u64,
    pub amount_cents: i64,
    pub active: bool,
}

pub fn normalize_amount(amount_cents: i64) -> i64 {
    const MAX_SINGLE_ITEM_CENTS: i64 = 10_000_000;
    amount_cents.clamp(0, MAX_SINGLE_ITEM_CENTS)
}

pub fn step_01(v: i64) -> i64 { v + 1 }
pub fn step_02(v: i64) -> i64 { v + 2 }
pub fn step_03(v: i64) -> i64 { v + 3 }
pub fn step_04(v: i64) -> i64 { v + 4 }
pub fn step_05(v: i64) -> i64 { v + 5 }
pub fn step_06(v: i64) -> i64 { v + 6 }
pub fn step_07(v: i64) -> i64 { v + 7 }
pub fn step_08(v: i64) -> i64 { v + 8 }
pub fn step_09(v: i64) -> i64 { v + 9 }
pub fn step_10(v: i64) -> i64 { v + 10 }
pub fn step_11(v: i64) -> i64 { v + 11 }
pub fn step_12(v: i64) -> i64 { v + 12 }
pub fn step_13(v: i64) -> i64 { v + 13 }
pub fn step_14(v: i64) -> i64 { v + 14 }
pub fn step_15(v: i64) -> i64 { v + 15 }

pub fn summarize_active(items: &[BatchItem]) -> i64 {
    items
        .iter()
        .filter(|item| item.active && item.id > 0)
        .map(|item| normalize_amount(item.amount_cents))
        .fold(0_i64, i64::saturating_add)
}

pub fn pad_01(v: i64) -> i64 { v * 2 }
pub fn pad_02(v: i64) -> i64 { v * 3 }
pub fn pad_03(v: i64) -> i64 { v * 4 }
pub fn pad_04(v: i64) -> i64 { v * 5 }
pub fn pad_05(v: i64) -> i64 { v * 6 }
pub fn pad_06(v: i64) -> i64 { v * 7 }
pub fn pad_07(v: i64) -> i64 { v * 8 }
pub fn pad_08(v: i64) -> i64 { v * 9 }
pub fn pad_09(v: i64) -> i64 { v * 10 }
pub fn pad_10(v: i64) -> i64 { v * 11 }
pub fn pad_11(v: i64) -> i64 { v * 12 }
pub fn pad_12(v: i64) -> i64 { v * 13 }
pub fn pad_13(v: i64) -> i64 { v * 14 }
pub fn pad_14(v: i64) -> i64 { v * 15 }
pub fn pad_15(v: i64) -> i64 { v * 16 }

pub fn compute_fee(total_cents: i64) -> i64 {
    let base_fee = total_cents.saturating_div(50);
    base_fee.max(100)
}
EOF

# 5. Core Logic: clean C# & Python edits
cat > "${WORK_DIR}/src/Orders/OrderService.cs" <<'EOF'
namespace Demo.Orders;

public sealed class OrderService
{
    public decimal CalculateTotal(decimal subtotal, decimal taxRate)
    {
        var clampedRate = Math.Clamp(taxRate, 0m, 0.5m);
        return Math.Round(subtotal + (subtotal * clampedRate), 2);
    }
}
EOF

# 5b. Flagged (Roslyn deep analyzer): breaking public API signature change with workspace caller,
#     nullable dereference (CS8602), aliased broad swallowed exception, and unused private symbol
cat > "${WORK_DIR}/src/Orders/CheckoutService.cs" <<'EOF'
using AppFailure = System.Exception;

namespace Demo.Orders;

public sealed record OrderReceipt(string OrderId, decimal Total);

public sealed class CheckoutService
{
    private readonly OrderService _orders;

    public CheckoutService(OrderService orders)
    {
        _orders = orders;
    }

    public OrderReceipt SubmitOrder(Guid customerId, decimal subtotal, string? couponCode = null)
    {
        var total = _orders.CalculateTotal(subtotal, 0.08m);
        var normalizedCoupon = couponCode.Trim();
        var unusedAuditCode = normalizedCoupon.Length;
        try
        {
            return new OrderReceipt($"{customerId}-{normalizedCoupon}", total);
        }
        catch (AppFailure ex)
        {
            var fallback = Math.Log(2.0);
            return new OrderReceipt($"{customerId}-fallback-{fallback:F0}", 0m);
        }
    }

    private string FormatLegacyReceipt(string id) => $"LEGACY-{id}";
}
EOF

cat > "${WORK_DIR}/src/analytics.py" <<'EOF'
def rolling_average(values: list[float], window: int = 5) -> float:
    if not values or window <= 0:
        return 0.0
    slice_vals = values[-window:]
    return sum(slice_vals) / len(slice_vals)
EOF

# 5c. Core Logic (AST wrapped-block re-indentation collapsing):
#     Wraps 6 unchanged interior lines inside `if (config.enabled) { ... }` in src/pipeline.ts.
#     Press `e` / `Enter` on the collapsed summary row to expand dimmed re-indented lines,
#     and press `R` to toggle raw unified diff mode.
cat > "${WORK_DIR}/src/pipeline.ts" <<'EOF'
export interface PipelineConfig {
  enabled: boolean;
  region: string;
}

export function runPipeline(batch: string[], config: PipelineConfig): number {
  if (config.enabled) {
    const cleaned = batch.map((entry) => entry.trim());
    const nonEmpty = cleaned.filter((entry) => entry.length > 0);
    const unique = Array.from(new Set(nonEmpty));
    const tagged = unique.map((entry) => `${config.region}:${entry}`);
    const sorted = tagged.sort();
    return sorted.length;
  }
  return 0;
}
EOF

# 5d. Core Logic (AST orphan-delimiter hunk grouping + re-indented continuation):
#     Wraps `apply_schema_migration` in `if !dry_run { ... }` around a multi-line raw SQL
#     string whose interior lines stay at column 0. `git diff` splits the opening brace and
#     orphan closing brace into two separate hunks; diffvet groups them under `[grouped +1]`
#     and approves both with a single `a` keypress (while `migration_version` stays separate).
cat > "${WORK_DIR}/src/migrations.rs" <<'EOF'
//! Schema migration runner demonstrating AST-aware orphan-delimiter hunk grouping.

pub fn apply_schema_migration(dry_run: bool) -> usize {
    let mut executed = 0;
    if !dry_run {
        let sql = r#"
BEGIN;
ALTER TABLE orders ADD COLUMN region TEXT;
UPDATE orders SET region = 'us-east' WHERE region IS NULL;
CREATE INDEX idx_orders_region ON orders(region);
CREATE INDEX idx_orders_created_at ON orders(created_at);
VACUUM ANALYZE orders;
COMMIT;
"#;
        executed += sql.lines().count();
    }
    executed
}

pub fn padding_a() -> u32 { 1 }
pub fn padding_b() -> u32 { 2 }
pub fn padding_c() -> u32 { 3 }
pub fn padding_d() -> u32 { 4 }
pub fn padding_e() -> u32 { 5 }

pub fn migration_version() -> u32 {
    2
}
EOF

# 6. Mechanical: Cargo.toml version bump, formatting-only Rust edit, generated C# file
cat > "${WORK_DIR}/Cargo.toml" <<'EOF'
[workspace]
resolver = "3"
members = [".", "crates/demo-cli"]

[package]
name = "diffvet-demo"
version = "0.2.0"
edition = "2024"
EOF

cat > "${WORK_DIR}/src/formatting.rs" <<'EOF'
pub fn format_label(
    name: &str,
    count: usize,
) -> String {
    format!("{name}: {count}")
}
EOF

cat > "${WORK_DIR}/src/Generated/Models.g.cs" <<'EOF'
// <auto-generated />
namespace Demo.Generated;

public sealed record ModelSnapshot(int Version, string Checksum);
EOF

REVIEW_ARGS=()
case "${MODE}" in
  working-tree)
    ;;
  staged)
    git -C "${WORK_DIR}" add .
    REVIEW_ARGS+=(--staged)
    ;;
  range)
    git -C "${WORK_DIR}" add .
    git -C "${WORK_DIR}" commit -q -m "feat: demo multi-lane changes"
    REVIEW_ARGS+=("HEAD~1..HEAD")
    ;;
esac

echo "Demo repo created at: ${WORK_DIR}"
echo "Isolated config:      ${XDG_DIR}/diffvet/config.toml (theme=${THEME_PRESET}, line_numbers=${LINE_NUMBERS}, custom_keys=${CUSTOM_KEYS}, roslyn=${ROSLYN_ACTIVE}, rust=${RUST_ACTIVE})"
echo "AST grouping demos:   src/pipeline.ts (wrapped re-indent collapse: e/Enter expand, R raw toggle)"
echo "                      src/migrations.rs (orphan closing '}' grouped under [grouped +1]: a approves group)"

if [[ "${RUN_TUI}" -eq 0 ]]; then
  echo ""
  echo "Run manually:"
  echo "  (cd \"${WORK_DIR}\" && XDG_CONFIG_HOME=\"${XDG_DIR}\" \"${REPO_ROOT}/target/debug/diffvet\" review ${REVIEW_ARGS[*]-})"
  echo "  (cd \"${WORK_DIR}\" && XDG_CONFIG_HOME=\"${XDG_DIR}\" \"${REPO_ROOT}/target/debug/diffvet\" check ${REVIEW_ARGS[*]-})"
  exit 0
fi

cargo build --locked --manifest-path "${REPO_ROOT}/Cargo.toml" -p diffvet
cd "${WORK_DIR}"
exec env XDG_CONFIG_HOME="${XDG_DIR}" "${REPO_ROOT}/target/debug/diffvet" review ${REVIEW_ARGS[@]+"${REVIEW_ARGS[@]}"}
