# `diffvet-rust`

First-party Rust Deep Analyzer sidecar for [`diffvet`](../../README.md), implementing the Deep Analyzer Sidecar Protocol (`v1`, JSON over stdio).

## Capabilities

1. **Public API Contract Drift & Cross-Crate Blast Radius (`rust.api-breaking-change` + `public_api_impact` metadata):**
   - Compares before/after `pub` and `pub(crate)` signatures (functions, inherent methods, struct fields, enum variants, traits/trait items, trait impls, type aliases, constants, statics, `pub use` re-exports, and deleted files) using AST normalization that ignores formatting-only edits.
   - Scans dependent workspace crates via `cargo metadata` reverse-dependency graphs to report impacted callers (`path:Lline`) and affected crates, promoting high-risk hunks to `Flagged`.
2. **Hunk-Scoped Compiler & Curated High-Signal Clippy Diagnostics (`rust.<code|lint>`):**
   - Scopes `cargo clippy --no-deps --message-format=json -p <changed-pkg>` strictly to the Cargo workspace package(s) containing changed `.rs` files.
   - Surfaces compiler errors (`rust.E0xxx`) and curated production review lints (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `let_underscore_must_use`, `drop_non_drop`, `await_holding_lock`, `unsafe_code`) anchored to changed hunks while keeping `#[cfg(test)]` modules and test files quiet.
3. **Semantic Unused / Dead-Code Detection (`rust.unused-symbol`):**
   - Surfaces newly introduced `dead_code`, `unused_variables`, `unused_must_use`, `unused_assignments`, `unused_mut`, and `unused_imports` strictly anchored to added lines.
4. **Non-Mutating Snapshot Overlays & Graceful Fallback:**
   - Honors `before_content` / `after_content` (staged, commit-range, and checkpoint diffs) via a temporary workspace overlay without ever mutating working-tree files.
   - Emits a non-fatal `diagnostic` notice and degrades cleanly to AST checks if `cargo`, `cargo-clippy`, or `Cargo.toml` is missing or broken.

## Building & Testing

```bash
cd analyzers/diffvet-rust
cargo build --release --locked
cargo test --locked
```

## Configuration

Scaffold with `diffvet init --analyzer rust` or add to `~/.config/diffvet/config.toml` (user-trusted) / `.diffvet.toml`:

```toml
[[analyzers]]
name = "rust"
command = ["diffvet-rust", "--stdio"]
extensions = ["rs"]
timeout_ms = 25000
ignore = ["**/target/**"]
options = { hunk_scoped = true, caller_impact = true, check_clippy = true }
```

### Emitted Rule IDs

Configure per-rule overrides under `[analyzers.rules]` (or global `[rules]`):

| Rule ID | Default Severity | Category | Description |
| :--- | :--- | :--- | :--- |
| `rust.api-breaking-change` | `error` | `contract` | Breaking `pub` / `pub(crate)` signature, visibility, exhaustiveness, or trait-contract change (accompanied by `public_api_impact` metadata). |
| `rust.unsafe_code` | `error` | `security` | Newly introduced `unsafe` blocks, functions, traits, or trait impls in production code. |
| `rust.await_holding_lock` | `error` | `reliability` | Holding a mutex/lock guard across an `.await` point. |
| `rust.unwrap_used` | `warn` | `reliability` | Production `.unwrap()` call on changed lines (quiet in `#[cfg(test)]` and test files). |
| `rust.expect_used` | `warn` | `reliability` | Production `.expect()` call on changed lines (quiet in tests). |
| `rust.panic` | `warn` | `reliability` | Explicit `panic!()` in production code (anchored via macro expansion spans). |
| `rust.indexing_slicing` | `warn` | `reliability` | Panicking slice/array indexing in production code. |
| `rust.let_underscore_must_use` | `warn` | `reliability` | Discarding a `#[must_use]` result via `let _ = ...`. |
| `rust.drop_non_drop` | `warn` | `reliability` | Calling `drop(...)` on a value without `Drop` glue (`dropping_copy_types` / `dropping_references` also surfaced). |
| `rust.unused-symbol` | `info` (`warn` for `unused_must_use`) | `maintainability` / `reliability` | Newly introduced `dead_code`, `unused_variables`, `unused_must_use`, `unused_assignments`, `unused_mut`, or `unused_imports` anchored to added lines. |
| `rust.<E0xxx>` / `rust.<lint>` | `error` / `warn` | `reliability` | Hunk-scoped `rustc` compiler errors and other Clippy/compiler diagnostics. |

### Supported `options`

| Option | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `hunk_scoped` | `bool` | `true` | Restrict compiler/Clippy/AST diagnostics to changed hunks. |
| `caller_impact` | `bool` | `true` | Scan workspace crates for callers impacted by breaking API changes. |
| `check_clippy` | `bool` | `true` | Run `cargo clippy` (falls back to `cargo check` when `false` or unavailable). |
| `include_pub_crate` | `bool` | `true` | Track `pub(crate)` contract breaks alongside `pub`. |
| `all_features` | `bool` | `false` | Pass `--all-features` to Cargo. |
| `no_default_features` | `bool` | `false` | Pass `--no-default-features` to Cargo. |
| `features` | `string[] \| string` | `[]` | Explicit Cargo `--features` list. |
| `target_dir` | `string` | auto | Custom `CARGO_TARGET_DIR` override. |
| `offline` | `bool` | `false` | Pass `--offline` to Cargo. |
| `skip_cargo` | `bool` | `false` | Run AST-only analysis without invoking Cargo. |

Verify installation and protocol handshake:

```bash
diffvet analyzer doctor rust --trust-analyzers
```
