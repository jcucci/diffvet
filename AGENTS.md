# AGENTS.md

Guidance for AI coding agents working in the `diffvet` repository.

## Project Overview

`diffvet` is a fast, flow-first terminal code reviewer (Ratatui TUI) and deterministic agent-smell linter written in Rust, designed as a human-in-the-loop quality gate for AI-assisted development lifecycles (AIDLC).

Read [`PRD.md`](./PRD.md) for the authoritative product specification, config schema, rule catalog, and phased roadmap.

## Architecture

Follow the library-first Rust workspace boundaries:
- `crates/diffvet-core` — Pure library: `DiffSource`, normalized diff model, smell rule engine, mechanical classifiers, risk lanes, checkpoints, layered TOML config, and AIDLC prompt compiler. No TUI or CLI presentation logic here.
- `crates/diffvet-langs` — Modular Tree-sitter `LanguageSupport` registry, Cargo feature-gated language packs, and declarative `.scm` queries (`queries/<lang>/`).
- `crates/diffvet-tui` — Ratatui interactive review UI, theming, Vim navigation, modal comment editor, and custom keybinding dispatcher.
- `crates/diffvet-cli` — Thin `clap` binary wrapping `diffvet-core` and `diffvet-tui`.

## Git, PR & Changelog Workflow

- **`main` is protected:** Never commit or push directly to `main`. Create a focused branch (`feat/...`, `fix/...`, `docs/...`, `chore/...`) and open a pull request.
- **Required CI status checks on `main`:** Pull requests targeting `main` must pass all jobs defined in [`.github/workflows/ci.yml`](./.github/workflows/ci.yml): `fmt`, `clippy`, `test (ubuntu-latest)`, and `test (macos-latest)`.
- **Conventional Commits:** Prefix commit messages with `feat:`, `fix:`, `docs:`, `refactor:`, `test:`, or `chore:` (optional scope, e.g., `feat(core): ...`).
- **Keep `CHANGELOG.md` updated:** Every meaningful change or PR must add a concise bullet under `## [Unreleased]` in [`CHANGELOG.md`](./CHANGELOG.md) (grouped under `Added`, `Changed`, `Fixed`, `Removed`, etc.). Update it as you work through commits rather than waiting for release time.
- **Reference issues:** Link the GitHub issue (`Closes #<n>` or `Refs #<n>`) in PR descriptions.

## Code Quality & Engineering Standards

- **Rust checks (run before opening/updating a PR):**
  - `cargo fmt --all -- --check`
  - `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`
  - `cargo test --locked --workspace --all-features`
- **Rust best practices (aligned with [Microsoft Pragmatic Rust Guidelines](https://microsoft.github.io/rust-guidelines/)):**
  - **Edition & MSRV:** Target Rust Edition `2024` and respect workspace MSRV (`rust-version = "1.85"` in `Cargo.toml`); avoid newer `std` APIs that fail `clippy::incompatible_msrv`.
  - **Zero `unsafe` & no panics on external input:** `unsafe_code = "forbid"` is enforced workspace-wide. Avoid `.unwrap()`, `.expect()`, `panic!()`, and unchecked indexing on untrusted input in non-test code; return structured `thiserror` errors and use `try_from` / checked or saturating arithmetic over lossy `as` casts.
  - **Ownership & borrowing:** Prefer borrowing (`&str`, `&[T]`, `&Path`) in function parameters over owned types; do not sprinkle `.clone()` to work around the borrow checker.
  - **Lints & overrides:** Fix Clippy pedantic warnings rather than suppressing them. If an override is genuinely unavoidable, prefer `#[expect(clippy::..., reason = "...")]` over `#[allow(...)]` so stale suppressions are caught by the compiler.
  - **Public API hygiene:** Document all public items (`///`, plus `# Errors` on fallible functions), mark pure getters/builders `#[must_use]`, derive `Debug` on public types, prefer static dispatch over `dyn Trait` unless heterogeneous runtime dispatch is needed, and prefer exhaustive `match` over wildcard `_ =>` on internal enums.
  - **Lean dependencies:** Prefer `std` over adding new crates for small utilities; keep `Cargo.lock` in sync when dependencies change (`--locked` is enforced in CI).
- **Keep functions small and focused:** Prefer clear, testable pure functions and state machines over monolithic render/handler loops.
- **Determinism & speed:** Core Tier 1 & Tier 2 analysis must remain local, deterministic, offline, and fast (< 250ms target for typical diffs).
- **Terminal hygiene:** Any `diffvet-tui` code that enters raw mode or alternate screen must guarantee clean restoration on normal exit, error, and panic.
- **Tests:** Every smell rule, Tree-sitter query, mechanical classifier, config option, and TUI state transition should include focused positive and negative unit/fixture tests.
