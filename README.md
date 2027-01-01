# diffvet

[![CI](https://github.com/jcucci/diffvet/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jcucci/diffvet/actions/workflows/ci.yml)

A fast, flow-first terminal code reviewer and deterministic **agent-smell linter** built in Rust—designed as the human-in-the-loop quality gate for modern AI-assisted development lifecycles (AIDLC).

> **Status:** `v1.1.0` — stable release for local AIDLC code review and CI pull-request gates. See [`PRD.md`](./PRD.md) for the product specification, architecture, and roadmap.

## Demo

[![diffvet v1.1.0 terminal demo showing diffvet check across four review groups, compact directory-tree sidebar with color-coded file status badges, right-pane scroll progress, mechanical collapse, and diffvet prompt output](./docs/demo/diffvet-demo-poster.png)](https://jcucci.dev/projects/diffvet#demo)

[Watch the 28-second terminal demo on jcucci.dev/projects/diffvet](https://jcucci.dev/projects/diffvet#demo) — recorded deterministically with [Charm VHS](https://github.com/charmbracelet/vhs) from [`docs/demo/diffvet-demo.tape`](./docs/demo/diffvet-demo.tape) (`./docs/demo/render.sh`).

## Why `diffvet`?

AI coding agents make writing code cheap, shifting the real bottleneck to **reviewing large diffs** and **catching subtle agent failure modes** (tampered tests, swallowed exceptions, secret leaks, unexpected lockfile edits, verbose debug logs, or bloated mechanical churn).

`diffvet` combines three pieces in one fast binary + reusable Rust library:

1. **Deterministic Agent-Smell Linter (`diffvet check`):** Local, sub-second diff + Tree-sitter AST analysis across C#, TypeScript/JS, Rust, Go, Python, Java, Kotlin, C/C++, Ruby, PHP, Swift, F#, Scala, Elixir, Dart, Zig, Lua, Bash/Shell, embedded templates (Vue, Svelte, Razor, Markdown), structured data/IaC formats (JSON, YAML, TOML, HCL/Terraform, SQL, HTML, CSS), and user-defined custom `.scm` rules (`[[custom_rules]]`)—usable locally by agents/humans or in CI.
2. **Flow-First Review TUI (`diffvet` / `diffvet review`):** A Ratatui terminal interface built for Inbox-Zero momentum—four review groups (`Flagged` → `Core Logic` → `Tests` → `Mechanical`), compact directory-tree sidebar with color-coded `A`/`M`/`D`/`R`/`B` file status badges, border-embedded scroll progress indicators, one-keystroke bulk collapsing of mechanical noise (version bumps, lockfiles, formatting, moved code, re-indented wrappers), intra-line token diff, side-by-side split view (`S`), opt-in structural tree-diff (`T`), sticky symbol breadcrumbs (`]m`/`[m`), Vim navigation & modal comments, inline smell triage, and round-2 checkpoint diffs.
3. **Closed-Loop AIDLC Gate:** Outputs either one clean, `file:line`-anchored **Agent Feedback Prompt** (combining confirmed smells + your review notes) or a configurable **Proceed Prompt** to trigger the next step in your local workflow (commit, PR, etc.).

## Quick Usage

```bash
# Launch the interactive review TUI against your working tree (defaults to `diffvet review`)
diffvet

# Review staged changes, a commit range, or only changes since the last checkpoint
diffvet review --staged
diffvet review origin/main...HEAD
diffvet review --since-last

# Run headless deterministic smell analysis (locally or in CI)
diffvet check
diffvet check --staged --fail-on warn

# Print or copy the last compiled AIDLC gate prompt, manage checkpoints, or scaffold `.diffvet.toml`
diffvet prompt
diffvet checkpoint list
diffvet init
```

## Installation

### Pre-built Binaries (GitHub Releases)

Download the archive for your platform from [GitHub Releases](https://github.com/jcucci/diffvet/releases), verify against `SHA256SUMS`, and place `diffvet` on your `PATH`:

| OS | Architecture | Target Triple | Archive |
| :--- | :--- | :--- | :--- |
| Linux | `x86_64` | `x86_64-unknown-linux-gnu` | `.tar.gz` |
| Linux (static musl) | `x86_64` | `x86_64-unknown-linux-musl` | `.tar.gz` |
| Linux | `aarch64` (ARM64) | `aarch64-unknown-linux-gnu` | `.tar.gz` |
| Linux (static musl) | `aarch64` (ARM64) | `aarch64-unknown-linux-musl` | `.tar.gz` |
| macOS | `x86_64` (Intel) | `x86_64-apple-darwin` | `.tar.gz` |
| macOS | `aarch64` (Apple Silicon) | `aarch64-apple-darwin` | `.tar.gz` |
| Windows | `x86_64` | `x86_64-pc-windows-msvc` | `.zip` |
| Windows | `aarch64` (ARM64) | `aarch64-pc-windows-msvc` | `.zip` |

```bash
# Example (Linux x86_64 — replace VERSION with the desired release tag)
VERSION=v1.1.0
curl -LO "https://github.com/jcucci/diffvet/releases/download/${VERSION}/diffvet-${VERSION}-x86_64-unknown-linux-gnu.tar.gz"
curl -LO "https://github.com/jcucci/diffvet/releases/download/${VERSION}/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf "diffvet-${VERSION}-x86_64-unknown-linux-gnu.tar.gz"
install -m 755 "diffvet-${VERSION}-x86_64-unknown-linux-gnu/diffvet" ~/.local/bin/diffvet
```

### Quick Binary Install via `cargo-binstall`

```bash
cargo binstall diffvet
```

### Install from `crates.io`

Requires Rust `1.85+` and a C compiler (for Tree-sitter grammars):

```bash
cargo install --locked diffvet
```

### Build from Source

```bash
git clone https://github.com/jcucci/diffvet.git
cd diffvet
cargo install --locked --path crates/diffvet-cli
```

## Agent Harness Integrations

Plug `diffvet` directly into your local AI coding agent loop—including **Antigravity (`agy`)**, **Claude Code**, **OpenAI Codex CLI**, and **generic Git hooks** (`pre-commit` / `pre-push`):

- **Integration Guide & AIDLC Recipes:** [`docs/AGENT_INTEGRATIONS.md`](./docs/AGENT_INTEGRATIONS.md)
- **Ready-to-Drop Skills & Hook Templates:** [`integrations/`](./integrations/README.md)

## CI & GitHub Actions

Run `diffvet check` on pull requests (`origin/<base>...HEAD`) with inline PR diff annotations (`--format github`) and **SARIF 2.1.0** uploads to GitHub Code Scanning (`--format sarif`):

- **GitHub Actions & SARIF Guide (Copy-Paste Workflows):** [`docs/GITHUB_ACTIONS.md`](./docs/GITHUB_ACTIONS.md)
- **Composite GitHub Action:** [`action.yml`](./action.yml) (`uses: jcucci/diffvet@v1.1.0`)
- **Reusable PR Workflow:** [`.github/workflows/diffvet-pr.yml`](./.github/workflows/diffvet-pr.yml)

## Deep Analyzers (Compiler-Grade Semantic Sidecars)

Opt into out-of-process compiler/LSP intelligence via `[[analyzers]]` in `.diffvet.toml` (scaffolded with `diffvet init --analyzer <preset>` and verified with `diffvet analyzer list` / `diffvet analyzer doctor`) without adding any overhead to zero-config Tier 1 & Tier 2 analysis. Sidecars version and release independently of core `diffvet`:

- **Sidecar Protocol (`v1` stdio & `v2` Warm IPC) & Integration Guide:** [`docs/DEEP_ANALYZERS.md`](./docs/DEEP_ANALYZERS.md)
- **First-Party Sidecars:** [`diffvet-roslyn`](./analyzers/diffvet-roslyn/) (.NET/C#), [`diffvet-ts`](./analyzers/diffvet-ts/) (TypeScript/JS), [`diffvet-rust`](./analyzers/diffvet-rust/) (Rust), [`diffvet-python`](./analyzers/diffvet-python/) (Python), [`diffvet-go`](./analyzers/diffvet-go/) (Go), and [`diffvet-lsp`](./analyzers/diffvet-lsp/) (generic LSP bridge)

## Development & CI

`diffvet` targets Rust 2024 edition (`rust-version = "1.85"` in [`Cargo.toml`](./Cargo.toml)). Before opening or updating a pull request, run the same checks enforced by [`.github/workflows/ci.yml`](./.github/workflows/ci.yml):

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
```

### Required `main` Branch Status Checks

Pull requests targeting `main` must pass the following GitHub Actions status checks:

- `fmt`
- `clippy`
- `test (ubuntu-latest)`
- `test (macos-latest)`

### Releases

For versioning, tagging, dry-runs, cross-platform binary packaging, and `crates.io` OIDC Trusted Publishing, see [`RELEASING.md`](./RELEASING.md).

## License

MIT — see [`LICENSE`](./LICENSE).
