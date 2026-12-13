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
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo test --workspace --all-features`
- **Error handling:** Avoid `.unwrap()` and `.expect()` in non-test code (`diffvet-core`, `diffvet-langs`, `diffvet-tui`). Return structured errors (e.g., `thiserror`).
- **Keep functions small and focused:** Prefer clear, testable pure functions and state machines over monolithic render/handler loops.
- **Determinism & speed:** Core Tier 1 & Tier 2 analysis must remain local, deterministic, offline, and fast (< 250ms target for typical diffs).
- **Terminal hygiene:** Any `diffvet-tui` code that enters raw mode or alternate screen must guarantee clean restoration on normal exit, error, and panic.
- **Tests:** Every smell rule, Tree-sitter query, mechanical classifier, config option, and TUI state transition should include focused positive and negative unit/fixture tests.
