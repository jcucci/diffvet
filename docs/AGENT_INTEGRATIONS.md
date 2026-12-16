# Integrating `diffvet` with AI Coding Agent Harnesses

`diffvet` is designed as a fast, deterministic, offline human-in-the-loop quality gate for modern AI-assisted development lifecycles (AIDLC). This guide defines the canonical integration architecture, documents `.diffvet.toml` `[aidlc]` customization recipes, and provides copy-paste setup instructions for **Antigravity (`agy`)**, **Claude Code**, **OpenAI Codex CLI**, and **generic Git hooks**.

All ready-to-drop skills, slash commands, lifecycle hooks, and git hooks live under [`integrations/`](../integrations/README.md).

---

## 1. Canonical AIDLC Integration Architecture

A complete local review loop combines three stages—shifting obvious agent smells left before human attention is spent, keeping human review fast in the Ratatui TUI, and closing the feedback loop deterministically on round 2:

```text
  ┌──────────────────────────┐
  │ 1. Shift-Left Self-Check │  Agent runs:
  │    (Automated, Offline)  │  diffvet check --format markdown --fail-on error
  └────────────┬─────────────┘
               │  Exit 1 → Agent fixes smells at path:Lstart-Lend & re-checks
               │  Exit 0 → Hand off clean diff to human
               ▼
  ┌──────────────────────────┐
  │ 2. Human Review Gate     │  Human runs:
  │    `diffvet review`      │  Triage Flagged → Core Logic → Mechanical
  │    (Ratatui TUI)         │  `f` keep / `d` dismiss / `c` comment / `a`/`A` approve / `v` verdict
  └────────────┬─────────────┘
               │
       ┌───────┴─────────────────────────┐
       │ Gate Verdict (`v` → `Enter`)    │
       ▼                                 ▼
[REQUEST_CHANGES]                  [APPROVE]
  • Saves last-prompt.{json,md}      • Saves last-prompt.{json,md}
    in <git-dir>/diffvet/            • Emits [aidlc].approve_prompt
  • Saves local checkpoint in          (commit, sync, open PR, etc.)
    <git-dir>/diffvet/checkpoints/   • Delivers via clipboard / stdout /
  • Delivers prompt to agent           file:<path> / command_hook
       │
       ▼
  ┌──────────────────────────┐
  │ 3. Closed-Loop Handoff   │  Agent consumes prompt (`diffvet prompt` / paste / file / hook),
  │    & Round-2 Delta       │  applies fixes, verifies `diffvet check --since-last --fail-on error`,
  └────────────┬─────────────┘  then human runs `diffvet review --since-last` → APPROVE
```

### Pattern 1: Shift-Left Self-Check (`diffvet check`)

Before asking a human to review edits, the agent runs deterministic Tier 1 (diff heuristics) and Tier 2 (Tree-sitter AST) checks locally:

```bash
diffvet check --format markdown --fail-on error
```

| Flag / Argument | Behavior |
| :--- | :--- |
| *(default)* | Analyzes the full working tree (unstaged + staged changes vs `HEAD` plus untracked files). |
| `--staged` | Analyzes staged changes only (`git diff --cached`). |
| `<RANGE>` | Analyzes a git revision range (e.g., `origin/main...HEAD`). Mutually exclusive with `--staged` and `--since-last`. |
| `--since-last` | Analyzes the delta since the latest saved review checkpoint and appends the Checkpoint Resolution checklist (`resolved`, `modified`, `unchanged`). |
| `--format <fmt>` | `human` (default), `json` (structured schema v1 with `passed`, `budget`, `files`, `findings`, and optional `checkpoint_resolution`), `markdown` (best for LLM agent consumption), `sarif` (SARIF 2.1.0 JSON for GitHub Code Scanning), or `github` (GitHub Actions workflow annotation commands). |
| `--fail-on <sev>` | Sets exit code `1` when any finding meets or exceeds `info`, `warn`, or `error`. Omit to always exit `0` when analysis succeeds. |

**Exit Codes (for agent loops, hooks, and CI):**
- `0`: Analysis succeeded and no findings met or exceeded `--fail-on` (or `--fail-on` was not set).
- `1`: One or more findings met or exceeded `--fail-on`.
- `2`: Configuration error (e.g., invalid `.diffvet.toml`), git/repository error, missing checkpoint with `--since-last`, or runtime failure.

### Pattern 2: Human Review Gate (`diffvet review`)

Once the shift-left check passes, the human reviews the diff interactively:

```bash
diffvet review                # Full working tree
diffvet review --staged       # Staged changes only
diffvet review origin/main...HEAD
diffvet review --since-last   # Round-2 delta only
```

Key flow-first actions inside `diffvet review`:
- **`f` / `d`**: Keep (flag) or dismiss an automated smell finding. Kept smells are included in the compiled `REQUEST_CHANGES` prompt with exact `path:Lstart-Lend` coordinates and remediation guidance.
- **`c`**: Attach a human review comment anchored to line(s), hunk, file, or the overall review (supports `vim` or `standard` modal editing plus `Ctrl+E` `$VISUAL`/`$EDITOR` handoff).
- **`a` / `A`**: Approve and collapse the current hunk (`a`) or an entire file / the `Mechanical` lane (`A`).
- **`r`**: Open the Round-2 checkpoint resolution overlay when reviewing with `--since-last`.
- **`v`**: Open the **Gate Verdict** screen. Use `Tab` / `←` / `→` to switch between `REQUEST_CHANGES` and `APPROVE`, `j` / `k` to scroll the compiled Markdown preview, and `Enter` to dispatch.

When a verdict is dispatched:
1. `diffvet` persists the compiled prompt to `<git-dir>/diffvet/last-prompt.json` and `<git-dir>/diffvet/last-prompt.md`. Because `<git-dir>` is resolved via `git rev-parse --git-dir`, **git worktrees are automatically isolated**—parallel agent sessions in separate worktrees never overwrite each other's prompts or checkpoints.
2. On `REQUEST_CHANGES`, `diffvet` also snapshots the working tree into a lightweight git tree object (via a temporary index, without mutating `HEAD`, the real staging index, or working-tree files) and saves a checkpoint under `<git-dir>/diffvet/checkpoints/`.
3. `diffvet` delivers the prompt to the configured output target (`--output` flag > `.diffvet.toml` > `~/.config/diffvet/config.toml` > default `clipboard`) and executes `[aidlc].command_hook` if configured in user config.

> **Important:** Agents should **never** launch bare interactive `diffvet review` inside non-interactive shell tools—`diffvet review` requires an interactive TTY. For agent-initiated reviews, use the `/diffvet` skill below: it defaults to headless `diffvet check --format json` triage right in chat and optionally launches the Ratatui TUI via a synchronous terminal launcher (`DIFFVET_REVIEW_LAUNCHER`, `tmux`, or `kitty`) or advises manual launch in your terminal.

### Pattern 3: Closed-Loop Handoff & Round-2 Verification

Agents can consume the compiled gate prompt through whichever channel fits the developer's workflow:

1. **Clipboard paste (default):** `diffvet review` copies the compiled Markdown prompt to the system clipboard (`pbcopy` on macOS, `wl-copy`/`xclip`/`xsel` on Linux, `clip` on Windows). Paste directly into the agent chat, or re-copy later with `diffvet prompt --copy`.
2. **Direct agent pull (`diffvet prompt`):** Tell the agent *"read the latest diffvet feedback"* and have it run:
   ```bash
   diffvet prompt
   ```
   `diffvet prompt` prints the latest persisted prompt for the current repository/worktree to `stdout` (exits `2` if no prompt has been saved yet).
3. **Explicit file handoff (`--output file:<path>`):** Write the prompt to a known file path for automation or file-watching harnesses:
   ```bash
   diffvet review --output file:.diffvet/last-prompt.md
   # or re-export the last saved prompt later:
   diffvet prompt --output file:.diffvet/last-prompt.md
   ```
   Add `.diffvet/` to `.gitignore` if you write handoff files inside the working tree so they do not appear as untracked files in subsequent diffs.
4. **Command hook pipe (`[aidlc].command_hook`):** Pipe the compiled prompt automatically into a local script, tmux pane, or agent CLI on every verdict dispatch (or re-run on demand via `diffvet prompt --run-hook`). See [User-Level Delivery & Command Hooks](#user-level-delivery--command-hooks-configdiffvetconfigtoml) below.

**Round-2 verification:** After applying every item in a `REQUEST_CHANGES` prompt, the agent verifies its fixes against the saved checkpoint before handing back to the human:

```bash
diffvet check --since-last --format markdown --fail-on error
```

The report appends a `## Checkpoint Resolution` section listing each previously flagged finding and reviewer comment as `resolved`, `modified`, or `unchanged`. Once clean, the human runs:

```bash
diffvet review --since-last
```

After approving (`v` → `APPROVE` → `Enter`), `diffvet` emits `[aidlc].approve_prompt` so the agent can execute the next local pipeline step. Optionally clean up saved checkpoints after merging or committing with:

```bash
diffvet checkpoint list
diffvet checkpoint clear
```

---

## 2. Customizing `[aidlc]` Prompts in `.diffvet.toml`

Run `diffvet init` at the root of a repository to generate a starter `.diffvet.toml` (pass `--force` to overwrite). Configuration layers merge from lowest to highest precedence:

1. Built-in defaults
2. User config (`$XDG_CONFIG_HOME/diffvet/config.toml` or `~/.config/diffvet/config.toml`)
3. Repository config (`.diffvet.toml`, discovered upward to the git repo root)
4. CLI flags (`--output`, etc.)

The `[aidlc]` section supports three repository-configurable prompt fields:
- `request_changes_header`: Opening instruction for compiled `REQUEST_CHANGES` prompts.
- `request_changes_footer`: Closing verification instruction for compiled `REQUEST_CHANGES` prompts.
- `approve_prompt`: Non-empty prompt emitted when the reviewer selects `APPROVE`.

### Recipe A: Conventional Commit + Pull Request Pipeline

Ideal for feature branches where human approval immediately triggers staging, committing, syncing, and opening a PR:

```toml
# .diffvet.toml
[aidlc]
request_changes_header = "Please address the following diffvet review items before we commit:"
request_changes_footer = "Fix each anchored item cleanly, leave unrelated files untouched, re-run the test suite, and verify with `diffvet check --since-last --format markdown --fail-on error`."
approve_prompt = """Human review approved via diffvet. Proceed to the next step:
1. Run the repository's formatter, linter, and test suite to confirm everything is green.
2. Stage all reviewed changes and create a concise Conventional Commit message referencing the issue.
3. Push the branch and open (or update) the pull request with a summary of changes and verification results."""
```

### Recipe B: Branch Sync + Preflight Verification Pipeline

Useful on fast-moving trunks where you want the agent to rebase/sync with `main` and re-verify checks after approval before pushing:

```toml
# .diffvet.toml
[aidlc]
request_changes_header = "diffvet human review requested changes on the current working tree:"
request_changes_footer = "Resolve every finding and note above without adding linter suppressions, then run `diffvet check --since-last --fail-on error`."
approve_prompt = """Human review approved via diffvet. Proceed with branch sync and preflight:
1. Commit the approved working-tree edits on the current feature branch (never commit directly to main).
2. Fetch origin and rebase onto `origin/main` cleanly; stop and report if merge conflicts require design decisions.
3. Run the full local CI checks and confirm `git status` is clean before pushing."""
```

### Recipe C: Strict Test Verification & TDD Gate

Pairs stricter `[rules]` settings with an explicit test-verification `[aidlc]` footer:

```toml
# .diffvet.toml
[rules]
"sec.env-or-secret" = "error"
"test.skipped-or-disabled" = "error"
"test.assertion-drop" = "error"
"err.swallowed-catch" = "error"
"lint.suppression-added" = "warn"
"code.stub-or-sleep" = "warn"

[aidlc]
request_changes_header = "diffvet review flagged issues that must be resolved before merge:"
request_changes_footer = "Fix every anchored issue, add or strengthen regression tests covering each fix (never skip tests or reduce assertions), run the full test suite, and verify `diffvet check --since-last --format markdown --fail-on error` exits 0."
approve_prompt = "Human review approved via diffvet. Run the full test suite one final time, update CHANGELOG.md if needed, and commit the verified changes."
```

### User-Level Delivery & Command Hooks (`~/.config/diffvet/config.toml`)

> **Security Trust Boundary:** `[aidlc].command_hook` is **only permitted in user config (`~/.config/diffvet/config.toml`)**. Setting `command_hook` inside a repository's `.diffvet.toml` is rejected by `diffvet` so untrusted repositories cannot execute arbitrary local commands.

When `[aidlc].command_hook` runs (automatically after `diffvet review` dispatches a verdict, or manually via `diffvet prompt --run-hook`):
- The compiled Markdown prompt is passed on **`stdin`**.
- `diffvet` sets two environment variables:
  - `DIFFVET_VERDICT`: `REQUEST_CHANGES` or `APPROVE`
  - `DIFFVET_SCOPE`: Scope label (e.g., `working tree`, `staged`, `since checkpoint ...`, or commit range)
- The command's working directory is the current repository/start directory.

Example `~/.config/diffvet/config.toml`:

```toml
[output]
default_target = "clipboard" # clipboard | stdout | file:<path> | none

[aidlc]
# Example 1: Save a copy to a user-private state directory and print a status notice
command_hook = ["/usr/bin/env", "sh", "-c", "state_dir=\"${XDG_STATE_HOME:-$HOME/.local/state}/diffvet\" && mkdir -p \"$state_dir\" && cat > \"$state_dir/latest.md\" && printf 'Dispatched %s (%s)\n' \"$DIFFVET_VERDICT\" \"$DIFFVET_SCOPE\" >&2"]

# Example 2: Send compiled prompt into a named tmux pane running your agent CLI
# command_hook = ["/usr/bin/env", "sh", "-c", "tmux load-buffer - && tmux paste-buffer -t dev:agent"]
```

You can test your user hook against the last saved prompt at any time:

```bash
diffvet prompt --output none --run-hook
```

---

## 3. Harness Setup Guides

Choose the integration matching your coding agent harness. All templates are checked into [`integrations/`](../integrations/README.md) and assume `diffvet` is installed on your `PATH` (for example via `cargo install --path crates/diffvet-cli`).

Each harness ships **two skills**:
- **`diffvet-gate`**: Shift-left pre-handoff `diffvet check` + round-2 `diffvet prompt` loop.
- **`diffvet`** (`/diffvet` or `$diffvet`): On-demand human-guided review directly from your agent—defaults to headless `diffvet check --format json` triage where the agent summarizes the Review Budget, risk lanes, and findings and asks you how to proceed, and supports `/diffvet tui` via the shared [`integrations/shared/diffvet-review-helper.sh`](../integrations/shared/diffvet-review-helper.sh) helper:
  - Uses `DIFFVET_REVIEW_LAUNCHER` if set (so you can wire any terminal or session runner such as Ghostty, WezTerm, Herdr, Rex, or T3Code with one env var, e.g. `DIFFVET_REVIEW_LAUNCHER="ghostty -e"` or `DIFFVET_REVIEW_LAUNCHER='my-launcher --wait -- {cmd}'`).
  - Auto-launches synchronously in a `tmux` popup (`$TMUX`) or `kitty` overlay (`$KITTY_WINDOW_ID`) when already inside one.
  - Falls back cleanly to advising manual `diffvet review` execution in your terminal when no synchronous launcher is active.
  - Compares `<git-dir>/diffvet/last-prompt.json` before and after review so the agent automatically consumes `diffvet prompt` on a new `REQUEST_CHANGES` / `APPROVE` verdict and stands down cleanly if you quit with `q`.

---

### 3.1 Antigravity (`agy`)

Antigravity discovers workspace skills under `.agents/skills/<name>/SKILL.md` and global skills under `~/.gemini/config/skills/<name>/SKILL.md`, plus optional lifecycle hooks in `.agents/hooks.json` (or `~/.gemini/config/hooks.json`).

**Templates:**
- Shift-left gate skill: [`integrations/antigravity/skills/diffvet-gate/SKILL.md`](../integrations/antigravity/skills/diffvet-gate/SKILL.md)
- Guided review / TUI skill: [`integrations/antigravity/skills/diffvet/SKILL.md`](../integrations/antigravity/skills/diffvet/SKILL.md) + [`integrations/shared/diffvet-review-helper.sh`](../integrations/shared/diffvet-review-helper.sh)
- Optional `Stop` hook config: [`integrations/antigravity/hooks/hooks.json`](../integrations/antigravity/hooks/hooks.json)
- Optional `Stop` hook script: [`integrations/antigravity/hooks/diffvet-stop-check.sh`](../integrations/antigravity/hooks/diffvet-stop-check.sh)

#### Install (Project-Scoped — Recommended for Teams)

```bash
mkdir -p .agents/skills/diffvet-gate .agents/skills/diffvet/scripts
cp path/to/diffvet/integrations/antigravity/skills/diffvet-gate/SKILL.md \
   .agents/skills/diffvet-gate/SKILL.md
cp path/to/diffvet/integrations/antigravity/skills/diffvet/SKILL.md \
   .agents/skills/diffvet/SKILL.md
cp path/to/diffvet/integrations/shared/diffvet-review-helper.sh \
   .agents/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x .agents/skills/diffvet/scripts/diffvet-review-helper.sh
```

#### Install (Global — All Repositories on Your Machine)

```bash
mkdir -p ~/.gemini/config/skills/diffvet-gate ~/.gemini/config/skills/diffvet/scripts
cp path/to/diffvet/integrations/antigravity/skills/diffvet-gate/SKILL.md \
   ~/.gemini/config/skills/diffvet-gate/SKILL.md
cp path/to/diffvet/integrations/antigravity/skills/diffvet/SKILL.md \
   ~/.gemini/config/skills/diffvet/SKILL.md
cp path/to/diffvet/integrations/shared/diffvet-review-helper.sh \
   ~/.gemini/config/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x ~/.gemini/config/skills/diffvet/scripts/diffvet-review-helper.sh
```

#### Optional: Automatic Shift-Left `Stop` Hook

To automatically run `diffvet check --format markdown --fail-on error` whenever Antigravity finishes a turn with uncommitted changes—and force a single continuation pass if `error`-level smells are detected:

```bash
mkdir -p .agents/hooks
cp path/to/diffvet/integrations/antigravity/hooks/hooks.json .agents/hooks.json
cp path/to/diffvet/integrations/antigravity/hooks/diffvet-stop-check.sh \
   .agents/hooks/diffvet-stop-check.sh
chmod +x .agents/hooks/diffvet-stop-check.sh
```

How the hook stays safe:
- Honors Antigravity's strict camelCase protojson contract (`continuationActive`, `terminationReason`, `cwd` on `stdin`; `{"decision": "continue", "reason": "..."}` or `{}` on `stdout`).
- Checks `continuationActive == true` so it never triggers an infinite continuation loop.
- Fails open (`{}`) if `diffvet` is not installed, the directory is not a git repo, or the working tree is clean.
- Override severity with `DIFFVET_FAIL_ON=warn` in your environment if desired.

#### Usage in Antigravity

- Before handing off changes, the agent activates `diffvet-gate` (or you can ask *"run diffvet-gate before handoff"*).
- Run `/diffvet` for a headless agent-guided review right in chat, or `/diffvet tui` (with `tmux`, `kitty`, or `DIFFVET_REVIEW_LAUNCHER`) to open the Ratatui TUI and auto-apply the resulting verdict.
- After running `diffvet review` manually, either paste the clipboard prompt or tell Antigravity: *"Pull and address the latest `diffvet prompt`."*

---

### 3.2 Claude Code

Claude Code supports project and user **skills** (`.claude/skills/<name>/SKILL.md`, invocable via `/<name>`), **slash commands** (`.claude/commands/<name>.md`), and **lifecycle hooks** (`.claude/settings.local.json` or `.claude/settings.json`).

**Templates:**
- Shift-left gate skill: [`integrations/claude-code/skills/diffvet-gate/SKILL.md`](../integrations/claude-code/skills/diffvet-gate/SKILL.md)
- Guided review / TUI skill: [`integrations/claude-code/skills/diffvet/SKILL.md`](../integrations/claude-code/skills/diffvet/SKILL.md) + [`integrations/shared/diffvet-review-helper.sh`](../integrations/shared/diffvet-review-helper.sh)
- Slash command: [`integrations/claude-code/commands/diffvet-review.md`](../integrations/claude-code/commands/diffvet-review.md)
- Hook settings snippet: [`integrations/claude-code/hooks/settings.local.json`](../integrations/claude-code/hooks/settings.local.json)
- Hook script: [`integrations/claude-code/hooks/diffvet-claude-hook.sh`](../integrations/claude-code/hooks/diffvet-claude-hook.sh)

#### Install Skills & Slash Command (Project-Scoped)

```bash
mkdir -p .claude/skills/diffvet-gate .claude/skills/diffvet/scripts .claude/commands
cp path/to/diffvet/integrations/claude-code/skills/diffvet-gate/SKILL.md \
   .claude/skills/diffvet-gate/SKILL.md
cp path/to/diffvet/integrations/claude-code/skills/diffvet/SKILL.md \
   .claude/skills/diffvet/SKILL.md
cp path/to/diffvet/integrations/shared/diffvet-review-helper.sh \
   .claude/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x .claude/skills/diffvet/scripts/diffvet-review-helper.sh
cp path/to/diffvet/integrations/claude-code/commands/diffvet-review.md \
   .claude/commands/diffvet-review.md
```

For machine-wide installation, copy into `~/.claude/skills/{diffvet-gate,diffvet}/` and `~/.claude/commands/diffvet-review.md`.

#### Optional: Install Pre-Commit & Stop Hooks

```bash
mkdir -p .claude/hooks
cp path/to/diffvet/integrations/claude-code/hooks/diffvet-claude-hook.sh \
   .claude/hooks/diffvet-claude-hook.sh
chmod +x .claude/hooks/diffvet-claude-hook.sh
```

Merge [`integrations/claude-code/hooks/settings.local.json`](../integrations/claude-code/hooks/settings.local.json) into your `.claude/settings.local.json` (or `.claude/settings.json`):
- **`PreToolUse` (`Bash`, `--mode pre-commit`)**: Intercepts `git commit` commands, runs `diffvet check --staged --format markdown --fail-on error`, and exits `2` with the Markdown findings on `stderr` so Claude Code blocks the commit and fixes the smells first.
- **`Stop` (`--mode stop`)**: Runs `diffvet check --format markdown --fail-on error` before Claude finishes a turn with uncommitted edits, respecting `stop_hook_active == true` to prevent loops.
- Remove whichever hook entry you do not want, or set `DIFFVET_FAIL_ON=warn` / `DIFFVET_SKIP=1`.

#### Usage in Claude Code

- `/diffvet` — Run a headless agent-guided review in chat (or `/diffvet tui` to launch `diffvet review` via `diffvet-review-helper.sh` and auto-consume the verdict).
- `/diffvet-gate` — Run the full shift-left check or round-2 review skill.
- `/diffvet-review check` — Run `diffvet check --format markdown --fail-on error` and fix findings before handoff.
- `/diffvet-review prompt` — Pull `diffvet prompt`, apply requested changes, and verify with `--since-last`.
- `/diffvet-review since-last` — Check round-2 checkpoint resolution before running `diffvet review --since-last`.
- `/diffvet-review origin/main...HEAD` — Audit an explicit git branch range.

---

### 3.3 OpenAI Codex CLI

Codex CLI reads repository instructions from `AGENTS.md` and discovers Agent Skills from `.agents/skills/<name>/SKILL.md` (repo-scoped) or `~/.codex/skills/<name>/SKILL.md` (user-scoped).

**Templates:**
- `AGENTS.md` snippet: [`integrations/codex/AGENTS.md.snippet`](../integrations/codex/AGENTS.md.snippet)
- Shift-left gate skill: [`integrations/codex/skills/diffvet-gate/SKILL.md`](../integrations/codex/skills/diffvet-gate/SKILL.md)
- Guided review / TUI skill: [`integrations/codex/skills/diffvet/SKILL.md`](../integrations/codex/skills/diffvet/SKILL.md) + [`integrations/shared/diffvet-review-helper.sh`](../integrations/shared/diffvet-review-helper.sh)

#### Install (`AGENTS.md` + Skills)

```bash
# 1. Append diffvet AIDLC guidance to your repository's AGENTS.md
cat path/to/diffvet/integrations/codex/AGENTS.md.snippet >> AGENTS.md

# 2. Install the skills in the repository (.agents/skills) or globally (~/.codex/skills)
mkdir -p .agents/skills/diffvet-gate .agents/skills/diffvet/scripts
cp path/to/diffvet/integrations/codex/skills/diffvet-gate/SKILL.md \
   .agents/skills/diffvet-gate/SKILL.md
cp path/to/diffvet/integrations/codex/skills/diffvet/SKILL.md \
   .agents/skills/diffvet/SKILL.md
cp path/to/diffvet/integrations/shared/diffvet-review-helper.sh \
   .agents/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x .agents/skills/diffvet/scripts/diffvet-review-helper.sh
```

#### Usage in Codex CLI

- Codex reads the `AGENTS.md` rules automatically and runs `diffvet check --format markdown --fail-on error` before handing off work.
- Invoke `$diffvet` for a headless guided review in chat (or `$diffvet tui` to launch `diffvet review` via `diffvet-review-helper.sh`), or invoke `$diffvet-gate` / ask Codex to *"pull `diffvet prompt` and resolve the review items"* after your manual `diffvet review` session.

---

### 3.4 Generic / Git Hooks (`pre-commit` & `pre-push`)

Works with **any** coding agent harness (Cursor, Aider, Windsurf, Copilot CLI, custom scripts) or manual git workflow without harness-specific configuration.

**Templates:**
- [`integrations/git-hooks/pre-commit`](../integrations/git-hooks/pre-commit) — Checks staged changes (`diffvet check --staged --fail-on error`) before every commit.
- [`integrations/git-hooks/pre-push`](../integrations/git-hooks/pre-push) — Checks pushed commit ranges (`diffvet check <range> --fail-on error`) before every push, safely handling branch deletions and brand-new remote branches.

#### Install in a Single Repository

```bash
cp path/to/diffvet/integrations/git-hooks/pre-commit .git/hooks/pre-commit
cp path/to/diffvet/integrations/git-hooks/pre-push .git/hooks/pre-push
chmod +x .git/hooks/pre-commit .git/hooks/pre-push
```

#### Install for a Team via `core.hooksPath`

```bash
mkdir -p .githooks
cp path/to/diffvet/integrations/git-hooks/pre-commit .githooks/pre-commit
cp path/to/diffvet/integrations/git-hooks/pre-push .githooks/pre-push
chmod +x .githooks/pre-commit .githooks/pre-push
git config core.hooksPath .githooks
```

#### Hook Environment Controls

| Variable | Default | Effect |
| :--- | :--- | :--- |
| `DIFFVET_FAIL_ON` | `error` | Severity threshold passed to `--fail-on` (`info`, `warn`, or `error`). |
| `DIFFVET_REQUIRED` | `0` | Set to `1` to fail the commit/push if `diffvet` is not installed on `PATH` (otherwise prints a warning and skips). |
| `DIFFVET_SKIP` | `0` | Set to `1` to bypass the hook for a single git invocation (e.g., `DIFFVET_SKIP=1 git commit ...`). |
| `DIFFVET_BASE_REF` | *(auto)* | (`pre-push` only) Explicit base ref for new branches; defaults to `<remote>/HEAD`, `<remote>/main`, `<remote>/master`, `main`, or `master`. |

---

## 4. Verified End-to-End Local Loop Walkthrough

The full sequence below is verified directly against the shipped `diffvet` CLI binary in a local git repository.

### Step 0: Initialize Repo Config

```bash
diffvet init
# Created <repo>/.diffvet.toml
git add .diffvet.toml && git commit -m "chore: add diffvet config"
```

### Step 1: Agent Edits & Shift-Left Self-Check Catches an `error` Smell

Suppose an agent adds a stubbed function `multiply` containing `todo!()` (`code.stub-or-sleep`, `warn`) and accidentally skips a test with `#[ignore]` (`test.skipped-or-disabled`, `error`). The agent runs:

```bash
diffvet check --format markdown --fail-on error
```

`diffvet` exits **`1`** and prints:

```markdown
# diffvet Check Report

- **Scope:** `working tree`
- **Files:** 1 (1 Flagged, 0 Core Logic, 0 Mechanical) · **LOC:** +5 / -0 (0.0% mechanical)
- **Findings:** 2 total (1 error, 1 warn, 0 info)

## Findings

### `src/lib.rs`

| Severity | Location | Rule | Summary |
| :--- | :--- | :--- | :--- |
| `warn` | `src/lib.rs:L6-L6` | `code.stub-or-sleep` | Stub or placeholder `todo!()` added |
| `error` | `src/lib.rs:L14-L14` | `test.skipped-or-disabled` | Test skipped or disabled via `#[ignore]` |

#### Remediation Guidance
- `src/lib.rs:L6-L6` (`code.stub-or-sleep`): Complete the stubbed implementation or track deferred work in an issue rather than leaving placeholder code in the diff.
- `src/lib.rs:L14-L14` (`test.skipped-or-disabled`): Re-enable the skipped or ignored test and fix the underlying failure instead of disabling test coverage.
```

### Step 2: Agent Fixes the `error` Smell & Hands Off

The agent removes `#[ignore]` and re-runs:

```bash
diffvet check --format markdown --fail-on error
```

`diffvet` exits **`0`** (`0 error, 1 warn, 0 info`), so the agent hands the diff to the human reviewer.

### Step 3: Human Review Gate (`diffvet review`)

The human launches the interactive TUI (optionally overriding `--output` from the default `clipboard`):

```bash
diffvet review
# or write explicitly to a file:
diffvet review --output file:.diffvet/handoff.md
```

Inside the TUI:
1. Navigate to the flagged `code.stub-or-sleep` line in `src/lib.rs` and press **`f`** to keep/flag it (optionally press **`c`** to add a line-anchored human comment).
2. Press **`v`** to open the **Gate Verdict** screen—it defaults to **`REQUEST_CHANGES`** because a smell was kept.
3. Press **`Enter`** to dispatch. `diffvet` persists `last-prompt.{json,md}`, saves a local checkpoint under `.git/diffvet/checkpoints/`, and delivers the compiled prompt.

Verify the saved checkpoint:

```bash
diffvet checkpoint list
# Saved checkpoints (1):
#   20261216T025009Z-776409a  [latest]  2026-12-16T02:50:09Z  branch=main  tree=776409a  1 finding, 0 comments
```

### Step 4: Agent Consumes Feedback (`diffvet prompt`)

The agent retrieves the exact compiled prompt (or reads it from chat paste / handoff file):

```bash
diffvet prompt
```

Output:

```markdown
Please address the following code review findings from diffvet:

**Scope:** `working tree` (1 file changed, +4 / -0)

## Confirmed Automated Findings

### `src/lib.rs`
- `src/lib.rs:L6-L6` **[warn]** (`code.stub-or-sleep`): Stub or placeholder `todo!()` added
  - Remediation: Complete the stubbed implementation or track deferred work in an issue rather than leaving placeholder code in the diff.

Fix each item cleanly, ensure builds and tests pass, and leave unrelated files untouched.
```

### Step 5: Agent Fixes & Verifies Round 2 (`diffvet check --since-last`)

The agent replaces `todo!("implement multiply")` with `a * b`, adds a unit test assertion, and runs:

```bash
diffvet check --since-last --format markdown --fail-on error
```

`diffvet` exits **`0`** and confirms the previously flagged finding is **`resolved`**:

```markdown
# diffvet Check Report

- **Scope:** `since checkpoint 20261216T025009Z-776409a`
- **Files:** 1 (1 Flagged, 0 Core Logic, 0 Mechanical) · **LOC:** +2 / -2 (0.0% mechanical)
- **Findings:** 0 total (0 error, 0 warn, 0 info)

No agent-smell findings detected.

## Checkpoint Resolution

- **Baseline Checkpoint:** `20261216T025009Z-776409a`
- **Status Summary:** 1 resolved, 0 modified, 0 unchanged

### Previously Flagged Findings

| Status | Location | Rule | Detail |
| :--- | :--- | :--- | :--- |
| `resolved` | `src/lib.rs:L6-L6` | `code.stub-or-sleep` | smell no longer detected after edit |
```

### Step 6: Human Round-2 Approval (`diffvet review --since-last`)

The human reviews only the delta since the checkpoint:

```bash
diffvet review --since-last
```

1. Press **`r`** (optional) to inspect the Round-2 resolution checklist overlay.
2. Press **`v`** → **`APPROVE`** (default when no new smells or comments are added) → **`Enter`**.
3. `diffvet` emits the configured `[aidlc].approve_prompt` (also retrievable via `diffvet prompt`):

```text
Code review approved via diffvet. Proceed with committing these changes and opening a PR.
```

4. Optionally clear local checkpoints once the change is committed:

```bash
diffvet checkpoint clear
# Cleared 1 saved checkpoint.
```

---

## 5. Quick CLI Reference & Troubleshooting

### CLI Cheat Sheet

```bash
diffvet init [--force]                                         # Create starter .diffvet.toml
diffvet check [RANGE | --staged | --since-last] \
              [--format human|json|markdown] \
              [--fail-on info|warn|error]                      # Headless smell check
diffvet review [RANGE | --staged | --since-last] \
               [--output clipboard|stdout|file:<path>|none]    # Interactive Ratatui review TUI
diffvet prompt [--copy | --output <target>] [--run-hook]       # Print/re-deliver last gate prompt
diffvet checkpoint list | clear                                # Inspect or clear local checkpoints
```

### Common Troubleshooting

- **Clipboard utility missing on Linux/SSH:** `diffvet` looks for `wl-copy`, `xclip`, or `xsel` on Linux (`pbcopy` on macOS, `clip` on Windows). In headless/SSH sessions, pass `--output stdout` or `--output file:.diffvet/last-prompt.md`, or set `default_target = "none"` in `~/.config/diffvet/config.toml` and have agents read feedback via `diffvet prompt`.
- **`command_hook` rejected in `.diffvet.toml`:** Move `command_hook = [...]` under `[aidlc]` in `~/.config/diffvet/config.toml`. Repository configs intentionally disallow shell hooks.
- **`diffvet check --since-last` exits `2` (no saved checkpoint):** A checkpoint is created automatically when you dispatch `REQUEST_CHANGES` in `diffvet review`. Run `diffvet checkpoint list` to verify whether a checkpoint exists for the current repo/worktree.
- **Worktrees:** Prompts (`<git-dir>/diffvet/last-prompt.*`) and checkpoints (`<git-dir>/diffvet/checkpoints/`) are stored per git worktree, so running multiple agents across separate worktrees will not clash.
