---
name: diffvet
description: >-
  Run an interactive human-guided code review powered by diffvet directly from
  Antigravity: defaults to headless diffvet analysis (`diffvet check --format
  json`) where the agent presents risk lanes and findings and drives triage
  questions with the user, and optionally launches the full Ratatui TUI
  (`diffvet review`) via `scripts/diffvet-review-helper.sh` (or advises manual
  TUI launch) and automatically acts on `diffvet prompt` when a verdict is
  submitted. Use when the user invokes `/diffvet` or asks to review the current
  diff with diffvet.
---

# `/diffvet` — Human-Guided Code Review & TUI Handoff

Use this skill when the user wants to review changes with `diffvet` directly
from the agent session.

It supports two complementary modes:
- **Mode A (Default — Headless Guided Review):** Runs `diffvet check`
  headlessly so you can present the review budget, risk lanes, and findings
  right in chat, ask targeted triage questions, and apply fixes or approve
  without terminal-spawning friction.
- **Mode B (Interactive TUI Mode — `/diffvet tui` or on request):** Opens the
  full Ratatui TUI (`diffvet review`) when a synchronous launcher is available
  (`DIFFVET_REVIEW_LAUNCHER`, `tmux`, or `kitty`), or gives the user the exact
  command to run in their terminal, then automatically consumes `diffvet prompt`
  once a verdict is submitted.

## Prerequisites

Verify `diffvet` is available on `PATH`:

```bash
command -v diffvet
```

If missing, inform the user how to install it (`cargo install --path crates/diffvet-cli`)
and stop.

## Mode A: Headless Guided Review (Default)

Use this mode unless the user explicitly asks for the TUI (`tui`, `interactive`,
or `open tui`):

1. Choose the diff scope from the user's request:
   - Default: working tree (`diffvet check --format json`)
   - Staged only: `diffvet check --staged --format json`
   - Round-2 delta: `diffvet check --since-last --format json`
   - Branch/commit range: `diffvet check <range> --format json`

2. Inspect the JSON output (`budget`, `files` ordered by `Flagged` →
   `CoreLogic` → `Mechanical`, `findings`, and optional
   `checkpoint_resolution`). Also inspect targeted hunks with `git diff` only
   where needed to explain non-obvious `Flagged` or `CoreLogic` edits.

3. Present a concise, scannable review brief to the user:
   - **Review Budget:** total files, LOC `+`/`-`, `% mechanical`, and counts of
     `Flagged` / `Core Logic` / `Mechanical` files.
   - **Automated Findings (if any):** grouped by file with exact
     `path:Lstart-Lend`, severity, `rule_id`, explanation, and remediation hint.
   - **Core Logic Summary:** brief bullet summary of substantive edits (collapse
     purely `Mechanical` files into a single count line).
   - **Round-2 Resolution (when `--since-last`):** summarize `resolved`,
     `modified`, and `unchanged` items.

4. Drive the review decision with the user:
   - Ask which findings they want **fixed** vs. **dismissed**, whether they have
     any additional review notes, or whether they want to **approve** as-is.
   - Mention that if they want a direct side-by-side visual walkthrough or
     inline Vim commenting, they can run `diffvet review` (or `diffvet review
     --since-last`) in their terminal and tell you when done (or invoke
     `/diffvet tui`).
   - **If the user requests fixes:** apply every requested fix cleanly, run
     project tests/linters, and re-run `diffvet check --format markdown
     --fail-on error` (or `--since-last` if a checkpoint exists) to verify.
   - **If the user approves:** proceed with the repository's configured
     next-stage workflow (check `.diffvet.toml` `[aidlc].approve_prompt` if
     present) while honoring git branch protections.

## Mode B: Interactive Ratatui TUI (`diffvet review`)

Use this mode when the user asks to open the TUI (e.g., `/diffvet tui`,
`/diffvet tui --since-last`, or *"open diffvet review"*):

1. Check if the bundled helper script is present at
   `./scripts/diffvet-review-helper.sh` (relative to this skill directory):

   ```bash
   ./scripts/diffvet-review-helper.sh launch [scope-args...]
   ```

   *(Note: If running inside a sandbox that blocks `tmux`/`kitty` sockets or
   custom GUI launchers, run this single command with user approval outside the
   sandbox.)*

2. Interpret the helper's exit code and stdout:
   - **Exit `0` (`VERDICT_SUBMITTED <REQUEST_CHANGES|APPROVE>`):**
     The user submitted a new gate verdict. Immediately proceed to **Consume
     Verdict** below.
   - **Exit `4` (`NO_VERDICT`):**
     The user quit `diffvet review` with `q` without submitting a verdict.
     **Stand down cleanly**—do not read a stale prompt or edit any files.
   - **Exit `3` (`MANUAL_REQUIRED`):**
     No synchronous launcher (`DIFFVET_REVIEW_LAUNCHER`, `tmux`, or `kitty`) was
     detected. Print the exact `diffvet review ...` command from stderr, record
     the printed before-review snapshot, and pause until the user replies that
     they finished reviewing. When they reply, run:

     ```bash
     ./scripts/diffvet-review-helper.sh check-verdict "<before_snapshot>"
     ```

     If exit `0`, proceed to **Consume Verdict**; if exit `4`, stand down.
   - **Exit `2`:** Report stderr and stop.

   *(If `./scripts/diffvet-review-helper.sh` was not copied alongside this
   skill, give the user the exact `diffvet review` command to run manually in
   their terminal and run `diffvet prompt` once they confirm they submitted a
   verdict.)*

## Consume Verdict (`diffvet prompt`)

Once a new verdict is confirmed:

1. Pull the compiled gate prompt directly:

   ```bash
   diffvet prompt
   ```

2. Act automatically on the verdict:
   - **`REQUEST_CHANGES`:** Address every finding under `## Confirmed Automated
     Findings` and every human note under `## Reviewer Feedback` at the exact
     `path:Lstart-Lend` anchors, leave unrelated files untouched, run repo
     tests/linters, and verify the round-2 delta:

     ```bash
     diffvet check --since-last --format markdown --fail-on error
     ```

     Report the `## Checkpoint Resolution` summary (`resolved` / `modified` /
     `unchanged`) and invite the user to review round 2 (`/diffvet --since-last`
     or `diffvet review --since-last`).
   - **`APPROVE`:** Follow the emitted approval prompt instructions (commit,
     branch sync, PR, etc.) while respecting repository git rules.

## Guardrails

- Never run bare `diffvet review` directly in a non-interactive shell command
  without a synchronous terminal launcher—it requires an interactive TTY.
- Never act on a stale `diffvet prompt` if the user quit `diffvet review`
  without submitting a new verdict.
- Never silence findings by weakening `.diffvet.toml` severities or adding
  suppression directives unless the user explicitly asks to.
