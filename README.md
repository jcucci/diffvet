# diffvet

[![CI](https://github.com/jcucci/diffvet/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jcucci/diffvet/actions/workflows/ci.yml)

A fast, flow-first terminal code reviewer and deterministic **agent-smell linter** built in Rust—designed as the human-in-the-loop quality gate for modern AI-assisted development lifecycles (AIDLC).

> **Status:** Early design / pre-MVP. See [`PRD.md`](./PRD.md) for the full product specification, architecture, and roadmap.

## Why `diffvet`?

AI coding agents make writing code cheap, shifting the real bottleneck to **reviewing large diffs** and **catching subtle agent failure modes** (tampered tests, swallowed exceptions, secret leaks, unexpected lockfile edits, verbose debug logs, or bloated mechanical churn).

`diffvet` combines three pieces in one fast binary + reusable Rust library:

1. **Deterministic Agent-Smell Linter (`diffvet check`):** Local, sub-second diff + Tree-sitter AST analysis across C#, TypeScript/JS, Rust, Go, and Python—usable locally by agents/humans or in CI.
2. **Flow-First Review TUI (`diffvet review`):** A Ratatui terminal interface built for Inbox-Zero momentum—risk-ordered hunks, one-keystroke bulk collapsing of mechanical noise (version bumps, lockfiles, formatting), inline smell triage, and round-2 checkpoint diffs.
3. **Closed-Loop AIDLC Gate:** Outputs either one clean, `file:line`-anchored **Agent Feedback Prompt** (combining confirmed smells + your review notes) or a configurable **Proceed Prompt** to trigger the next step in your local workflow (commit, PR, etc.).

## Agent Harness Integrations

Plug `diffvet` directly into your local AI coding agent loop—including **Antigravity (`agy`)**, **Claude Code**, **OpenAI Codex CLI**, and **generic Git hooks** (`pre-commit` / `pre-push`):

- **Integration Guide & AIDLC Recipes:** [`docs/AGENT_INTEGRATIONS.md`](./docs/AGENT_INTEGRATIONS.md)
- **Ready-to-Drop Skills & Hook Templates:** [`integrations/`](./integrations/README.md)

## Development & CI

`diffvet` targets Rust 2024 edition (`rust-version = "1.85"` in [`Cargo.toml`](./Cargo.toml)). Before opening or updating a pull request, run the same checks enforced by [`.github/workflows/ci.yml`](./.github/workflows/ci.yml):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

### Required `main` Branch Status Checks

Pull requests targeting `main` must pass the following GitHub Actions status checks:

- `fmt`
- `clippy`
- `test (ubuntu-latest)`
- `test (macos-latest)`

## License

MIT — see [`LICENSE`](./LICENSE).
