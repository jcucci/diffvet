---
name: diffvet
description: >-
  Run a human-guided diffvet code review directly from Claude Code (`/diffvet`):
  defaults to headless `diffvet check --format json` triage where Claude
  presents risk lanes and findings and asks the user how to proceed, with
  opt-in Ratatui TUI launch via `scripts/diffvet-review-helper.sh` (or manual
  `diffvet review` guidance) and automatic `diffvet prompt` consumption when a
  new verdict is submitted.
---

# `/diffvet` — Human-Guided Code Review & TUI Handoff (Claude Code)

Invoke `/diffvet` (optionally with `--staged`, `--since-last`, `<git-range>`, or
`tui`) to review changes with `diffvet` right inside Claude Code.

## Mode A: Headless Guided Review (Default)

Unless the user explicitly asks for the TUI (`tui` / `interactive`):

1. Verify `diffvet` is installed (`command -v diffvet`).
2. Run headless analysis for the requested scope:

   ```bash
   diffvet check --format json
   ```

   (Pass `--staged`, `--since-last`, or `<git-range>` as requested.)
3. Present a concise review brief in chat:
   - **Review Budget:** files changed, LOC `+`/`-`, `% mechanical`, and
     `Flagged` / `Core Logic` / `Mechanical` counts.
   - **Findings:** grouped by file with `path:Lstart-Lend`, severity, rule ID,
     explanation, and remediation hint.
   - **Core Logic Summary:** brief overview of substantive changes (summarize
     `Mechanical` files in a single line).
   - **Checkpoint Resolution** (if `--since-last`): counts and statuses
     (`resolved`, `modified`, `unchanged`).
4. Ask the user how they want to proceed:
   - Which findings to **fix** vs. **dismiss**, any extra review notes, or
     **approve** as-is.
   - Remind them they can run `diffvet review` (or `diffvet review --since-last`)
     manually in their terminal—or invoke `/diffvet tui`—if they want the full
     interactive Ratatui diff view.
5. Act on their decision:
   - **Fixes requested:** apply every fix cleanly, run project tests/linters,
     and verify with `diffvet check --format markdown --fail-on error` (or
     `--since-last` when a checkpoint exists).
   - **Approved:** follow `.diffvet.toml` `[aidlc].approve_prompt` (if present)
     or the user's preferred commit/PR workflow while honoring repo git rules.

## Mode B: Interactive Ratatui TUI (`/diffvet tui`)

When the user asks to launch the interactive TUI:

1. Run the bundled helper script (if installed at `./scripts/diffvet-review-helper.sh`):

   ```bash
   ./scripts/diffvet-review-helper.sh launch [scope-args...]
   ```

2. Handle the helper's exit code:
   - **Exit `0` (`VERDICT_SUBMITTED <REQUEST_CHANGES|APPROVE>`):** Automatically
     run `diffvet prompt` and execute the verdict below.
   - **Exit `4` (`NO_VERDICT`):** User quit `diffvet review` with `q`. Stand
     down cleanly without modifying files or acting on a stale prompt.
   - **Exit `3` (`MANUAL_REQUIRED`):** No synchronous launcher
     (`DIFFVET_REVIEW_LAUNCHER`, `tmux`, or `kitty`) is active. Show the exact
     `diffvet review ...` command from stderr, save the before-review snapshot,
     and ask the user to reply when finished. After they reply, verify via:

     ```bash
     ./scripts/diffvet-review-helper.sh check-verdict "<before_snapshot>"
     ```

     Run `diffvet prompt` only if exit `0`; stand down on exit `4`.
   - **Exit `2`:** Report stderr and stop.

   *(If the helper script is not installed, give the user the exact `diffvet
   review` command to run in their terminal and pull `diffvet prompt` once they
   confirm a verdict was submitted.)*

## Automatic Verdict Consumption (`diffvet prompt`)

When a new verdict is detected:

1. Read the compiled gate prompt:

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

     Report the `## Checkpoint Resolution` results and invite round-2 review.
   - **`APPROVE`:** Follow the emitted approval prompt instructions while
     respecting repository branch protections.

## Guardrails

- Never invoke bare `diffvet review` directly in the Bash tool without a
  synchronous launcher—it requires an interactive TTY.
- Never act on a stale `diffvet prompt` when the user quit with `q`.
- Never weaken `.diffvet.toml` severities or add linter suppressions to bypass
  findings unless explicitly asked.
