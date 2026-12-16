---
name: diffvet
description: >-
  Run a human-guided diffvet code review directly from Codex (`$diffvet` /
  `/diffvet`): defaults to headless `diffvet check --format json` triage where
  Codex presents risk lanes and findings and asks the user how to proceed, with
  opt-in Ratatui TUI launch via `scripts/diffvet-review-helper.sh` (or manual
  `diffvet review` guidance) and automatic `diffvet prompt` consumption when a
  new verdict is submitted.
---

# `diffvet` — Human-Guided Code Review & TUI Handoff (Codex)

Use this skill when the user invokes `$diffvet` or asks to run a `diffvet`
review from Codex.

## Mode A: Headless Guided Review (Default)

Unless the user explicitly asks to open the interactive TUI (`tui`):

1. Verify `diffvet` is available on `PATH` (`command -v diffvet`).
2. Run deterministic analysis headlessly for the requested scope:

   ```bash
   diffvet check --format json
   ```

   Use `--staged`, `--since-last`, or `<git-range>` if requested.
3. Present a structured review brief in chat:
   - **Review Budget:** files changed, LOC `+`/`-`, `% mechanical`, and counts
     for `Flagged` / `Core Logic` / `Mechanical`.
   - **Findings:** grouped by file with exact `path:Lstart-Lend`, severity,
     `rule_id`, explanation, and remediation hint.
   - **Core Logic Summary:** brief summary of substantive edits (keep
     `Mechanical` files collapsed to a single line).
   - **Checkpoint Resolution** (when `--since-last`): summarize `resolved`,
     `modified`, and `unchanged` items.
4. Ask the user how to proceed:
   - Confirm which findings to **fix** vs. **dismiss**, collect any review
     notes, or ask if they want to **approve** as-is.
   - Note that for a full visual diff walkthrough or inline Vim commenting, they
     can run `diffvet review` (or `diffvet review --since-last`) manually in
     their terminal, or invoke `$diffvet tui`.
5. Execute their decision:
   - **Fixes requested:** apply every fix cleanly, run repository tests/linters,
     and re-verify with `diffvet check --format markdown --fail-on error` (or
     `--since-last` if a checkpoint exists).
   - **Approved:** proceed with `.diffvet.toml` `[aidlc].approve_prompt` (if
     configured) or the user's commit/PR workflow while honoring repo git rules.

## Mode B: Interactive Ratatui TUI (`$diffvet tui`)

When the user asks to launch the full TUI:

1. Run the bundled helper script (if installed at `./scripts/diffvet-review-helper.sh`):

   ```bash
   ./scripts/diffvet-review-helper.sh launch [scope-args...]
   ```

2. Handle the exit code:
   - **Exit `0` (`VERDICT_SUBMITTED <REQUEST_CHANGES|APPROVE>`):** Automatically
     run `diffvet prompt` and act on the verdict below.
   - **Exit `4` (`NO_VERDICT`):** User quit `diffvet review` with `q`. Stand
     down cleanly without making edits or reading a stale prompt.
   - **Exit `3` (`MANUAL_REQUIRED`):** No synchronous launcher
     (`DIFFVET_REVIEW_LAUNCHER`, `tmux`, or `kitty`) is active. Show the exact
     `diffvet review ...` command from stderr, save the before-review snapshot,
     and pause until the user confirms they finished reviewing. Then run:

     ```bash
     ./scripts/diffvet-review-helper.sh check-verdict "<before_snapshot>"
     ```

     Proceed only on exit `0`; stand down on exit `4`.
   - **Exit `2`:** Report stderr and stop.

   *(If the helper script is not installed, give the user the exact `diffvet
   review` command to run manually and pull `diffvet prompt` after they confirm
   a verdict was submitted.)*

## Automatic Verdict Consumption (`diffvet prompt`)

When a new verdict is confirmed:

1. Pull the compiled prompt:

   ```bash
   diffvet prompt
   ```

2. Act automatically:
   - **`REQUEST_CHANGES`:** Fix every anchored item under `## Confirmed
     Automated Findings` and `## Reviewer Feedback`, leave unrelated files
     untouched, run tests/linters, and verify with:

     ```bash
     diffvet check --since-last --format markdown --fail-on error
     ```

     Report the `## Checkpoint Resolution` summary and invite round-2 review.
   - **`APPROVE`:** Follow the emitted approval prompt instructions while
     respecting repository git protections.

## Guardrails

- Never run bare `diffvet review` directly in a non-interactive shell command
  without a synchronous terminal launcher.
- Never act on a stale `diffvet prompt` if the user quit with `q`.
- Never silence findings by lowering `.diffvet.toml` severities or adding
  suppression directives unless explicitly requested.
