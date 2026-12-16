---
name: diffvet-gate
description: >-
  Run local shift-left agent-smell checks with diffvet before human review,
  consume compiled diffvet feedback prompts via `diffvet prompt`, and verify
  round-2 fixes with `diffvet check --since-last`. Invoke via `/diffvet-gate`
  or automatically before handing off changes and after human review.
---

# `diffvet` AIDLC Review Gate (Claude Code)

Follow this workflow to catch agent smells locally before human review and to
iterate cleanly on human feedback emitted by `diffvet review`.

## Pre-Handoff Self-Check

Before presenting finished edits to the user:

1. Verify `diffvet` is available (`command -v diffvet`). If missing, note that
   it is not installed and continue with standard project checks.
2. Run deterministic smell analysis on the working tree:

   ```bash
   diffvet check --format markdown --fail-on error
   ```

   - Use `--staged` when auditing staged changes before a commit.
   - Pass a git range (e.g., `origin/main...HEAD`) when auditing a branch.
3. Handle exit codes:
   - **`0`**: Passed `--fail-on error`. Inspect any `warn` findings and fix
     unintended debug logs, suppressions, swallowed catches, or stray lockfile
     edits.
   - **`1`**: Findings met or exceeded `--fail-on error`. Fix each finding at
     its exact `path:Lstart-Lend` anchor without weakening tests or adding
     suppression directives, then re-run until exit code `0`.
   - **`2`**: Git, runtime, or `.diffvet.toml` configuration error. Diagnose
     stderr before continuing.
4. Summarize your changes and tell the user they can review interactively with
   `diffvet review`.

## Round-2 Feedback Loop (`diffvet prompt` + `--since-last`)

When the user finishes a `diffvet review` session (either pasting the compiled
prompt or asking you to read it):

1. If the prompt was not pasted directly, fetch it with:

   ```bash
   diffvet prompt
   ```

2. Check the prompt contents:
   - **`REQUEST_CHANGES`**: Address every item under `## Confirmed Automated
     Findings` and `## Reviewer Feedback` at the referenced `path:Lstart-Lend`
     anchors, keep unrelated files untouched, run repo tests/linters, and verify
     the round-2 delta against the saved checkpoint:

     ```bash
     diffvet check --since-last --format markdown --fail-on error
     ```

     Confirm previously flagged findings show `resolved` and commented anchors
     show `modified` in the `## Checkpoint Resolution` table, then invite the
     user to run `diffvet review --since-last`.
   - **`APPROVE`**: Execute the configured next-stage workflow (for example,
     conventional commit, branch sync, or PR creation) while honoring repo git
     protections.

## Guardrails

- Do not launch interactive `diffvet review` from the Bash tool—it is a Ratatui
  TUI meant for the human reviewer.
- Do not weaken `.diffvet.toml` rule severities to silence findings unless the
  user explicitly asks to configure a rule.
