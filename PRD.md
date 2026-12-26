# diffvet — Product Requirements Document (PRD)

**Status:** Implemented (`v1.0.0` released; Phase 3 items remain future roadmap)  
**Author:** Joe Cucci  
**License:** MIT  
**Repository:** `https://github.com/jcucci/diffvet`

---

## 1. Vision & Problem Statement

Modern AI coding agents produce large, multi-file diffs in seconds. Code generation is no longer the bottleneck—**reviewing, trusting, and iterating on agent-authored diffs** is.

Today's developer experience breaks down in three ways:
1. **Passive, alphabetical diff walls kill focus.** `git diff` and web PR interfaces treat a 20-file version bump or lockfile update identically to a modified auth check or a deleted assertion.
2. **Agent-specific failure modes slip past human skimming.** Agents frequently weaken or skip tests, swallow exceptions in broad `catch` blocks, add compiler/linter suppressions, leave debug logging behind (or strip production logging), edit lockfiles unexpectedly, or leak `.env`/secret material.
3. **The human-to-agent feedback loop is clunky.** Reviewers manually transcribe file paths, line numbers, and fix instructions back into an agent prompt, then have to re-read the entire diff from scratch on round 2.

**`diffvet`** solves this by combining:
* A **fast, deterministic agent-smell linter** (`diffvet check`) powered by diff heuristics and Tree-sitter AST analysis,
* A **high-flow, rewarding Ratatui TUI** (`diffvet review`) built around Inbox-Zero hunk clearing and one-key noise collapsing, and
* A **closed-loop AIDLC Review Gate** that compiles confirmed smells and human comments into a single line-anchored prompt for the agent—or emits a configurable *proceed* prompt when changes are approved.

---

## 2. Design Principles

1. **Review Flow Is the North Star:** Code review should feel snappy, rhythmic, and genuinely rewarding—clearing a finite queue of prioritized hunks from home row rather than scrolling aimlessly through red/green walls.
2. **Fast & Deterministic by Default:** Core analysis must run locally in milliseconds with **zero LLM API keys or network calls** required. High signal-to-noise beats noisy linting.
3. **Library-First Rust Architecture:** All analysis, diff modeling, risk bucketing, checkpointing, and prompt compilation live in a reusable Rust core crate (`diffvet-core`). The CLI and TUI are thin consumers.
4. **Local-First AIDLC Native, CI-Ready by Design:** Built primarily for the local pre-commit loop alongside CLI coding agents, while cleanly supporting headless CI via exit codes and structured output.
5. **Modular Language Extensibility:** Fast built-in polyglot support via Tree-sitter query packs, paired with an out-of-process **Deep Analyzer Protocol** so compiler-grade backends (such as a **.NET Roslyn** sidecar) can plug in without coupling to the Rust binary.

---

## 3. Target Users & Workflows

### Primary User
Developers using AI coding agents (Claude Code, Antigravity, Codex, Cursor, Aider, etc.) locally who want a fast, terminal-native quality gate before committing or opening pull requests.

### Core AIDLC Pipeline Loop

```text
  ┌────────────────────┐
  │  AI Agent Edits    │
  └─────────┬──────────┘
            │  (Optional shift-left: agent runs `diffvet check`)
            ▼
  ┌────────────────────┐
  │  `diffvet review`  │  ◄── Human triages Flagged → Core Logic → Mechanical hunks
  │   (Ratatui TUI)    │      Keeps/dismisses auto-smells + adds line-anchored notes
  └─────────┬──────────┘
            │
     ┌──────┴────────────────────────┐
     │ Gate Verdict                  │
     ▼                               ▼
[REQUEST_CHANGES]                [APPROVE]
  • Compiles 1 structured          • Emits configured AIDLC
    prompt (auto-smells +            proceed prompt (e.g., commit
    human file:line notes)           & open PR)
  • Outputs to clipboard /         • Exits 0 for pipeline scripts
    stdout / file / hook
  • Saves local checkpoint
     │
     ▼
  Agent applies fixes ──► `diffvet review --since-last` (Round-2 delta only!)
```

### Secondary Workflows
* **Agent Shift-Left / Pre-Commit Hook:** `diffvet check --fail-on error` blocks obvious footguns (secrets, `.env`, skipped tests) before human review or commit.
* **CI Pull Request Gate:** `diffvet check origin/main...HEAD --format sarif|json|markdown --fail-on error`.

---

## 4. Product Feature Set

### 4.1 Flow-First TUI (`diffvet review`)

The TUI is built with **Ratatui** and optimized for **Inbox-Zero momentum**:

* **Review Budget Header:** Immediately frames the session:
  * Files changed, LOC delta, percentage mechanical vs. logic, remaining unreviewed hunk count, and elapsed time.
* **Risk-Ordered Navigation Lanes (Not Alphabetical):**
  1. **Flagged:** Files/hunks with active smell findings, security/secret touches, test modifications, or public API changes.
  2. **Core Logic:** Substantive source edits ordered cleanly by module/file proximity.
  3. **Mechanical:** Auto-classified low-signal churn (multi-file version bumps, expected lockfile updates, import/formatting-only hunks, generated files).
* **Queue-Clearing Mechanics:**
  * Every hunk has a lightweight review state: `Unreviewed`, `Approved`, or `Commented/Flagged`.
  * Approving a hunk (`a`) visually checks/collapses it and smoothly advances to the next unreviewed hunk.
  * **One-Key Noise Vaporization:** Bulk-approve and collapse an entire file or the entire **Mechanical** lane (`A`) in a single keypress.
* **Inline Smell Triage:**
  * Detected smells appear inline on the exact affected lines with a crisp 1-line explanation.
  * Press `f` to **Keep / Flag** (includes the smell + auto-generated remediation prompt in agent feedback) or `d` to **Dismiss** (marks intentional / false positive).
* **Fast Line & Hunk Comments (with Vim Modal Editing):**
  * Press `c` on a line or hunk to attach a brief human note anchored to exact `path:Lstart-Lend` coordinates.
  * Supports configurable **`vim`** modal editing (`Normal` / `Insert` / `Visual` motions, `w`/`b`/`e`, `dd`/`yy`/`p`, `ciw`, `Esc` to Normal) or **`standard`** editing via `[ui].editor_mode`, plus optional `$EDITOR` handoff for longer notes.
  * Support optional file-level and review-wide summary notes.
* **Syntax Highlighting & Configurable Line Numbers (v0.1):**
  * Language-aware syntax highlighting inside the diff pane (leveraging Tree-sitter highlight queries with theme-aware token colors layered cleanly over add/remove diff styling).
  * Dual old/new **line-number gutter** supporting `absolute`, `relative`, and `hybrid` (current absolute + relative offsets—ideal for Vim count jumps like `12j`) modes, configurable via `[ui].line_numbers`.
* **On-Demand Context Expansion:**
  * Press `e` to expand surrounding lines or the enclosing Tree-sitter function/class scope without leaving the diff pane.
* **Vim-Style Navigation & Full Keybind Customization (v0.1):**
  * Built for effortless movement across both quick reviews and long multi-hunk edits:
    * `j` / `k` (with numeric count prefixes, e.g., `10j`): line movement · `Ctrl+d` / `Ctrl+u`: half-page scroll · `Ctrl+f` / `Ctrl+b`: full-page scroll
    * `gg` / `G`: top / bottom of current file diff · `[h` / `]h` (or `n` / `p`): prev / next hunk
    * `/` search within diff + `n` / `N` next/prev match (when search is active)
    * `Space`: jump to next unreviewed hunk across the repo
    * `a`: approve hunk & advance · `A`: approve file / mechanical bucket
    * `c`: add/edit comment · `f` / `d`: keep (flag) / dismiss smell under cursor
    * `m`: toggle mechanical lane visibility · `e`: expand context
    * `v`: open **Gate Verdict** screen · `?`: keybindings help overlay (reflects active custom bindings)
  * Every TUI action is remappable via `[keybindings]` in TOML config (supporting single keys, modifiers like `ctrl+d`, and multi-key chords).
* **Theming (v0.1):**
  * Defaults to an **`ansi` (terminal-native)** theme that inherits the user's terminal palette cleanly (so it automatically matches desktop/terminal themes), alongside a small set of built-in presets (e.g., `ansi`, `dark`, `light`, `catppuccin`, `tokyo-night`).
  * Supports full per-token color overrides (diff additions/deletions, lane badges, smell severities, borders, selection, syntax highlights) via `[theme]` in TOML config using ANSI names, 256-color indices, or `#RRGGBB` hex values.
* **Satisfying Gate Verdict Screen:**
  * Displays session recap (*"16 files reviewed in 1m 42s · 11 mechanical collapsed · 2 smells kept · 3 notes added"*).
  * Lets the user choose **Request Changes** or **Approve**, previews the exact compiled prompt, and dispatches it (clipboard, stdout, file, or configured shell command) in one keypress.

### 4.2 Incremental Round-2 Checkpoints (`--since-last`)

Reviewing follow-up edits after an agent addresses feedback should take seconds, not minutes:
* When emitting `REQUEST_CHANGES`, `diffvet` records a lightweight local checkpoint (git tree hash + kept smells + user comments) under `.git/diffvet/` (or `.diffvet/` ignored by git).
* Running `diffvet review --since-last` computes the **delta since the checkpoint** and overlays a resolution checklist showing which previously flagged smells/lines were touched or cleared.

### 4.3 Agent Smell Engine & Mechanical Classifiers

Rules are organized into deterministic tiers so analysis stays fast and predictable, and every rule can be individually configured (`off`, `info`, `warn`, `error`) or suppressed per path glob.

#### Tier 1: Diff & Repository Heuristics (Language-Agnostic, Instant)
| Rule ID | Category | Description | Default |
| :--- | :--- | :--- | :--- |
| `sec.env-or-secret` | Security | Edits to `.env*` files or added lines matching common secret/token/private-key patterns. | `error` |
| `deps.unexpected-lockfile` | Scope | Lockfile modified (`Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`, `packages.lock.json`, `poetry.lock`, `go.sum`) without a corresponding manifest change. | `warn` |
| `log.removed-logging` | Observability | Existing structured/logger calls deleted in modified production hunks without replacement. | `warn` |
| `log.verbose-debug` | Noise | Burst of newly added debug/console logging (`console.log`, `Debug.WriteLine`, `dbg!`, `println!`, `print(`) in production code. | `warn` |
| `lint.suppression-added` | Escape Hatch | New compiler/linter suppressions (`#pragma warning disable`, `[SuppressMessage]`, `@ts-ignore`, `@ts-expect-error`, `eslint-disable`, `#[allow(...)]`, `noqa`, `//nolint`). | `warn` |
| `code.stub-or-sleep` | Shortcut | Newly added `TODO`/`FIXME`/`NotImplementedException`/`todo!()` stubs or hardcoded sleep/delay calls (`Task.Delay`, `Thread.Sleep`, `time.sleep`, `setTimeout`) in tests or logic. | `warn` |
| `test.skipped-or-disabled` | Tests | Newly added test skip/ignore markers (`Skip =`, `.skip(`, `xit`, `#[ignore]`, `@pytest.mark.skip`, `t.Skip`). | `error` |

#### Tier 2: Tree-sitter AST Diff Rules (Fast, Polyglot)
Comparing before/after Tree-sitter parse trees on changed files:
| Rule ID | Category | Description | Default |
| :--- | :--- | :--- | :--- |
| `test.assertion-drop` | Tests | Modified test function where total assertion calls decreased compared to the before-tree. | `error` |
| `err.swallowed-catch` | Reliability | Newly introduced empty `catch`/`except` block or broad catch returning a silent default without logging/rethrowing. | `warn` |
| `api.visibility-widened` | Contract | Symbol visibility widened (e.g., `private`/`internal` → `public`/`pub`/`export`) alongside test changes. | `info` |
| `code.complexity-spike` | Maintainability | Newly added function exceeding configurable line-count or cyclomatic/nesting threshold. | `info` |
| `code.duplicate-block` | Duplication | Newly added function/block whose normalized AST/token fingerprint matches an existing block in the diff or indexed files. | `info` |

#### Mechanical / Noise Classifiers (Auto-Collapsible)
Changes matching mechanical classifiers are placed in the **Mechanical** lane for one-key bulk approval (unless a higher-severity smell rule fires on the same hunk):
* **Version Bump Sweeps:** Hunks across manifests (`.csproj`, `Directory.Build.props`, `package.json`, `Cargo.toml`, `pyproject.toml`) where only version fields changed.
* **Paired Lockfile Updates:** Lockfile diffs accompanied by a matching dependency manifest edit.
* **Formatting / Whitespace / Import-Only Hunks:** Zero semantic AST change between before and after trees.
* **Generated & Snapshot Files:** Configurable glob patterns (`*.Designer.cs`, `*.g.cs`, `*.generated.*`, migrations, etc.).

### 4.4 AIDLC Prompt Compiler

Every review gate compiles deterministic, clean Markdown designed for direct consumption by coding agents:

#### `REQUEST_CHANGES` Prompt Structure
1. **Header & Context:** Configurable intro line + diff scope (`working tree`, branch, or checkpoint delta).
2. **Confirmed Automated Findings:** Grouped by file, each with exact `path:Lstart-Lend`, rule summary, and a concise built-in (or user-overridden) remediation instruction.
3. **Reviewer Feedback:** User-authored comments anchored to exact `path:Lstart-Lend` (plus file-level and overall notes), with minimal surrounding snippet reference when helpful.
4. **Closing Instruction:** Configurable footer (e.g., *"Address each item above, keep tests passing, and avoid unrelated changes."*).

#### `APPROVE` Prompt Structure
Emits the user/repo-configured `approve_prompt` for the next AIDLC stage, e.g.:
> *"Human review approved via diffvet. Proceed to the next step: stage all changes, write a concise conventional commit, sync with main, and open a pull request."*

Supported delivery targets:
* Clipboard (default in TUI)
* `stdout` (composable with pipes/scripts)
* Output file (`--out .diffvet/last-prompt.md`)
* Configured command hook (e.g., piping to an agent CLI or tmux pane)

### 4.5 CLI Surface

```text
diffvet review [RANGE]       Launch interactive Ratatui review TUI
  --staged                   Review staged changes only
  --since-last               Review delta since last saved checkpoint
  --output <target>          clipboard | stdout | file:<path> | none

diffvet check [RANGE]        Run deterministic smell analysis headlessly (CI / agent self-check)
  --staged                   Check staged changes only
  --format <fmt>             human | json | markdown | sarif
  --fail-on <sev>            info | warn | error (sets non-zero exit code)

diffvet prompt               Print or copy the last compiled gate prompt
diffvet checkpoint <cmd>     list | clear saved local review checkpoints
diffvet init                 Generate starter .diffvet.toml in current repo
```

**Exit Codes (for pipelines & CI):**
* `0`: Clean / Approved
* `1`: Findings met or exceeded `--fail-on` threshold (or `REQUEST_CHANGES` in review mode when `--exit-status` is set)
* `2`: Configuration, git, or runtime error

---

## 5. Configuration Architecture

`diffvet` uses **layered TOML configuration** from day one:
1. Built-in defaults
2. **User config:** `~/.config/diffvet/config.toml` (personal keybindings, theme, default output/clipboard behavior, personal prompt defaults)
3. **Repo config:** `.diffvet.toml` at repository root (team smell rules/severities, mechanical globs, repo-specific AIDLC prompts, external deep analyzers)
4. CLI flags (highest precedence)

### Example User Config (`~/.config/diffvet/config.toml`)

```toml
[output]
default_target = "clipboard" # clipboard | stdout | file:<path> | none

[ui]
editor_mode = "vim"          # vim | standard (for inline comment composer)
line_numbers = "hybrid"      # absolute | relative | hybrid | off
syntax_highlighting = true

[theme]
preset = "ansi"              # ansi (inherits terminal palette) | dark | light | catppuccin | tokyo-night
# Optional per-token overrides (ANSI names, 0-255, or #RRGGBB hex)
diff_add_fg = "green"
diff_del_fg = "red"
smell_error = "#f38ba8"
smell_warn = "#f9e2af"
accent = "cyan"

[keybindings]
next_hunk = "]h"
prev_hunk = "[h"
half_page_down = "ctrl+d"
half_page_up = "ctrl+u"
top = "gg"
bottom = "G"
search = "/"
next_unreviewed = "space"
approve_hunk = "a"
approve_group = "A"
comment = "c"
keep_smell = "f"
dismiss_smell = "d"
toggle_mechanical = "m"
expand_context = "e"
gate_verdict = "v"
help = "?"
```

### Example Repo Config (`.diffvet.toml`)

```toml
[rules]
"sec.env-or-secret" = "error"
"test.skipped-or-disabled" = "error"
"test.assertion-drop" = "error"
"deps.unexpected-lockfile" = "warn"
"log.removed-logging" = "warn"
"log.verbose-debug" = "warn"
"code.complexity-spike" = { severity = "info", max_lines = 80, max_nesting = 4 }

[mechanical]
version_bump_files = ["*.csproj", "Directory.Build.props", "package.json", "Cargo.toml", "pyproject.toml"]
generated_globs = ["**/*.g.cs", "**/*.Designer.cs", "**/dist/**"]
collapse_paired_lockfiles = true

[aidlc]
request_changes_header = "Please address the following code review findings from diffvet:"
request_changes_footer = "Fix each item cleanly, ensure builds and tests pass, and leave unrelated files untouched."
approve_prompt = "Code review approved via diffvet. Proceed with committing these changes and opening a PR."

# Optional out-of-process deep analyzers (Phase 2+)
# [[analyzers]]
# name = "roslyn"
# command = ["diffvet-roslyn", "--stdio"]
# extensions = ["cs"]
```

---

## 6. Technical Architecture (Rust Workspace)

### 6.1 Crate Layout

```text
diffvet/
├── Cargo.toml                  # Rust workspace manifest
├── PRD.md
├── docs/
│   └── ADDING_A_LANGUAGE.md    # Contributor guide for Tree-sitter language packs
├── crates/
│   ├── diffvet-core/           # Pure library: DiffSource, diff model, rule engine,
│   │                           # mechanical classifier, risk scorer, checkpoints,
│   │                           # config loader, prompt compiler, sidecar protocol types
│   ├── diffvet-langs/          # LanguageSupport trait, registry, Tree-sitter runner,
│   │   └── queries/            # Declarative .scm query packs per language:
│   │       ├── csharp/
│   │       ├── typescript/
│   │       ├── rust/
│   │       ├── go/
│   │       └── python/
│   ├── diffvet-tui/            # Ratatui interactive reviewer & keymap engine
│   └── diffvet-cli/            # Binary entrypoint (`clap`) wrapping core + tui
└── analyzers/                  # Optional out-of-process deep analyzers (Phase 2+)
    └── diffvet-roslyn/         # .NET Roslyn semantic analyzer sidecar
```

### 6.2 `DiffSource` Abstraction

`diffvet-core` operates on a unified internal `DiffSet` produced by a `DiffSource` trait:
* `WorkingTree` (unstaged + staged + untracked files)
* `Staged` (`git diff --cached`)
* `CommitRange(base..head)` (branch / CI PR diffs)
* `CheckpointDelta(tree_sha)` (incremental round-2 review)
* `StdinPatch` (pipeable unified diffs)

This guarantees identical smell detection and mechanical classification across local TUI review, pre-commit hooks, and CI.

### 6.3 Two-Layer Modular Language Support

1. **Built-In Layer (In-Process, Fast):**
   * Each language implements a clean `LanguageSupport` trait (file extensions, Tree-sitter grammar, and query pack paths) gated behind Cargo features (`lang-csharp`, `lang-typescript`, `lang-rust`, `lang-go`, `lang-python`, all enabled by default).
   * Shared AST rules execute standardized Tree-sitter `.scm` capture queries (`@catch_block`, `@test_fn`, `@assertion`, `@log_call`, `@visibility`, `@function_def`, `@suppression`), keeping per-language Rust boilerplate minimal.
   * **Initial 5 Languages:** C#, TypeScript/TSX/JavaScript, Rust, Go, Python.
   * **`docs/ADDING_A_LANGUAGE.md`** documents the exact 4-step workflow to contribute a new language (add grammar crate, add `.scm` queries, register in `diffvet-langs`, add fixture tests).
2. **Deep Analyzer Layer (Out-of-Process Sidecar Protocol — Phase 2):**
   * Versioned JSON-over-stdio protocol: `diffvet-core` sends changed file paths, repo root, and hunk line ranges; the sidecar returns normalized `Finding` and `Metadata` records (e.g., Roslyn semantic diagnostics, public API breaking changes, DI/caller impact).
   * Keeps the core Rust binary lightweight and dependency-free while enabling first-class compiler intelligence for .NET (Roslyn) and future ecosystems.

---

## 7. Phased Roadmap

### Phase 0 — Foundation
* Initialize Rust workspace (`diffvet-core`, `diffvet-langs`, `diffvet-tui`, `diffvet-cli`).
* Implement git diff ingestion (`DiffSource`) and normalized `DiffSet` / `FileDiff` / `Hunk` model.
* Implement layered TOML config (`~/.config/diffvet/config.toml` + `.diffvet.toml`).

### Phase 1 — MVP (`v0.1.0`)
* **Layered TOML Config:** Full parsing, validation, and precedence merging for `~/.config/diffvet/config.toml` (user) + `.diffvet.toml` (repo) + CLI flags, plus `diffvet init` scaffolding.
* **Analysis Engine:** All Tier 1 diff rules + Tier 2 Tree-sitter rules + Mechanical classifiers (version bumps, paired lockfiles, formatting/import-only).
* **Language Packs:** C#, TypeScript/JS, Rust, Go, Python + `docs/ADDING_A_LANGUAGE.md`.
* **CLI (`diffvet check` / `init` / `prompt` / `checkpoint`):** Human, JSON, and Markdown outputs + CI exit codes.
* **TUI (`diffvet review`):** Risk-ordered lanes, queue-clearing progress bar, one-key hunk approval & mechanical collapse, Tree-sitter syntax-highlighted diff pane with configurable dual line numbers (`absolute` / `relative` / `hybrid`), Vim-style navigation for long diffs (`gg`/`G`, `Ctrl+d`/`Ctrl+u`, count prefixes, `/` search), Vim modal editing for comments (`editor_mode = "vim" | "standard"` + `$EDITOR` handoff), inline smell keep/dismiss, on-demand context expansion, Gate Verdict screen with clipboard/stdout/file prompt dispatch.
* **Theming & Keybind Customization:** Terminal-inheriting `ansi` default + built-in theme presets, per-token TOML color overrides, full `[keybindings]` action remapping in user TOML config, and a live `?` help overlay reflecting active bindings.
* **Checkpoints:** Round-2 `--since-last` delta review.
* **Release & Distribution:** Automated release tagging, cross-platform binary builds (Linux/macOS/Windows) with checksums, GitHub Releases with changelog, and crates.io publishing.

### Phase 2 — Deep Analysis & CI Polish (`v0.2.0`)
* **Deep Analyzer Sidecar Protocol** + first-party **`diffvet-roslyn`** .NET sidecar (compiler diagnostics, semantic unused symbols, public API surface drift).
* **Move / Extract Detection:** Collapse relocated functions/blocks across files instead of red/green churn.
* **CI Integrations:** SARIF 2.1.0 output, GitHub Actions annotation mode, and reusable workflow action.

### Phase 3 — Ecosystem & Agent Integration (`v0.3.0+`)
* **MCP Server Mode (`diffvet mcp`):** Expose `check_diff` and `get_last_review_feedback` directly to coding agents.
* **Opt-In Tier 3 LLM Audit (`--deep`):** Targeted intent-vs-diff alignment check against an issue/spec/prompt.
* **Agent Hook / Skill Templates:** Ready-to-drop integrations for Claude Code, Antigravity, Codex, and git hooks.

---

## 8. Non-Goals (For MVP)

To keep `v0.1` sharp and shippable:
* **Not a full git client:** Staging individual lines, rebasing, or commit authoring remain the job of `git` / `lazygit` / your agent.
* **Not a replacement for language compilers or full-repo linters:** `diffvet` targets *diff-scoped* agent smells and review speed—not reimplementing Clippy, Roslyn analyzers, or ESLint in Rust.
* **Not a hosted SaaS or GitHub PR web clone:** Local terminal speed and AIDLC integration come first.
* **No mandatory LLM dependency:** Every MVP feature must work offline with zero API keys.

---

## 9. Success Criteria for MVP

* Analyzes a typical 20-file / 1,000-LOC local diff in **< 250ms**.
* Cuts subjective review time on agent-generated diffs in half by auto-collapsing mechanical churn and surfacing high-risk hunks first.
* Produces zero-edit, copy-paste-ready feedback prompts that agents resolve accurately on the next pass.
* Contributing a new Tree-sitter language pack takes under an hour by following `docs/ADDING_A_LANGUAGE.md`.
