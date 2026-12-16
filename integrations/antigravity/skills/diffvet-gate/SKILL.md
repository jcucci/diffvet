---
name: diffvet-gate
description: >-
  Run local shift-left agent-smell checks with diffvet before handing changes to
  a human reviewer, consume compiled diffvet review feedback prompts via
  `diffvet prompt`, and verify round-2 fixes with `diffvet check --since-last`.
  Use when finishing code edits, preparing changes for review, applying diffvet
  review feedback, or checking whether a diff is clean.
---

# `diffvet` AIDLC Review Gate

Use this skill to keep local AI-assisted edits clean before human review and to
close the feedback loop cleanly after the human runs `diffvet review`.

## Prerequisites

Verify `diffvet` is available on `PATH` before starting:

```bash
command -v diffvet
```

If `diffvet` is not installed, tell the user and fall back to normal project
tests/linters rather than inventing fake `diffvet` output.

## Workflow 1: Shift-Left Self-Check (Before Human Handoff)

Run this before declaring implementation work ready for human review:

1. Run deterministic smell analysis across the working tree:

   ```bash
   diffvet check --format markdown --fail-on error
   ```

   Use `--staged` when checking only staged changes, or pass a git range (such
   as `origin/main...HEAD`) when auditing branch commits.

2. Interpret the exit code:
   - **`0`**: No findings at or above `--fail-on error`. Review any remaining
     `warn` items (debug logs, linter suppressions, swallowed catches, unexpected
     lockfiles) and clean up unintended noise.
   - **`1`**: One or more `error`-level findings triggered (e.g.,
     `sec.env-or-secret`, `test.skipped-or-disabled`, `test.assertion-drop`).
     Fix every finding at its reported `path:Lstart-Lend` coordinate without
     adding linter suppressions or weakening tests, then re-run `diffvet check`
     until exit code `0`.
   - **`2`**: Runtime, git, or `.diffvet.toml` configuration error. Read stderr,
     resolve the configuration/environment issue, and re-run.

3. Hand off to the human with a concise summary and invite them to run:

   ```bash
   diffvet review
   ```

## Workflow 2: Consume Review Feedback & Verify Round 2

Use this when the human says they finished `diffvet review`, pastes a compiled
`diffvet` prompt, or asks you to pull the latest gate prompt:

1. If the feedback was not pasted into the chat, retrieve the latest compiled
   gate prompt directly (worktree-aware):

   ```bash
   diffvet prompt
   ```

   If `diffvet prompt` exits `2` with no saved prompt, ask the human to submit a
   verdict in `diffvet review` first.

2. Inspect the prompt verdict and act accordingly:
   - **If it is a `REQUEST_CHANGES` prompt** (contains `## Confirmed Automated Findings`
     and/or `## Reviewer Feedback`):
     1. Address every `path:Lstart-Lend` finding and reviewer comment cleanly.
     2. Do not modify unrelated files, disable tests, or silence warnings with
        suppression comments unless the reviewer explicitly asked for it.
     3. Run the repository's build/test/lint checks.
     4. Verify the round-2 delta against the saved review checkpoint:

        ```bash
        diffvet check --since-last --format markdown --fail-on error
        ```

     5. Inspect the `## Checkpoint Resolution` table in the output:
        - Confirm previously flagged findings are `resolved`.
        - Confirm previously commented locations are `modified` (or explain why
          an item was intentionally left `unchanged`).
        - Confirm zero new `error` findings were introduced.
     6. Tell the human the fixes are verified and ready for round-2 review via:

        ```bash
        diffvet review --since-last
        ```

   - **If it is an `APPROVE` prompt** (matches the repo's `[aidlc].approve_prompt`):
     - Follow the approved next-stage instructions (for example, staging,
       committing, syncing, or opening a PR) after confirming any repository git
       rules.

## Guardrails

- Never run interactive `diffvet review` inside a non-interactive agent command
  step—`diffvet review` is the human's Ratatui TUI.
- Never bypass `diffvet check` findings by lowering severities in `.diffvet.toml`
  unless the user explicitly asks to tune a rule.
- Never add `[aidlc].command_hook` to a repository `.diffvet.toml` (`diffvet`
  intentionally restricts `command_hook` to `~/.config/diffvet/config.toml`).
