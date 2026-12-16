---
name: diffvet-gate
description: >-
  Run local shift-left agent-smell checks with diffvet before human handoff,
  pull compiled review gate prompts via `diffvet prompt`, and verify round-2
  checkpoint resolution via `diffvet check --since-last`. Use before finishing
  code edits, when applying human review feedback, or when auditing a diff.
---

# `diffvet` AIDLC Review Gate (Codex)

Use this skill to run deterministic pre-handoff checks and close the human
review loop with `diffvet`.

## 1. Shift-Left Self-Check (Pre-Handoff)

Before handing changes to the user:

1. Check that `diffvet` is on `PATH` (`command -v diffvet`). If absent, report
   that and rely on standard repository checks.
2. Run:

   ```bash
   diffvet check --format markdown --fail-on error
   ```

   Use `--staged` for staged-only checks or `<base>...HEAD` for branch checks.
3. Act on the exit code:
   - **`0`**: Passed `--fail-on error`. Review any `warn` findings and remove
     unintended debug logs, suppressions, or stray lockfile edits.
   - **`1`**: One or more `error` findings triggered. Fix each finding at its
     `path:Lstart-Lend` coordinate without adding suppressions or weakening
     assertions, then re-run until exit code `0`.
   - **`2`**: Runtime, git, or `.diffvet.toml` config error. Inspect stderr and
     resolve before proceeding.
4. Invite the human reviewer to run `diffvet review`.

## 2. Closed-Loop Handoff & Round-2 Verification

When the user completes `diffvet review`:

1. Read the pasted prompt, or pull the latest persisted gate prompt:

   ```bash
   diffvet prompt
   ```

2. If the prompt requests changes (`REQUEST_CHANGES`):
   - Address every item under `## Confirmed Automated Findings` and
     `## Reviewer Feedback`, keeping unrelated files untouched.
   - Run the project's build/test/lint checks.
   - Verify the round-2 delta against the saved checkpoint:

     ```bash
     diffvet check --since-last --format markdown --fail-on error
     ```

   - Check the `## Checkpoint Resolution` table (`resolved` / `modified` /
     `unchanged`) and ensure no new `error` findings remain.
   - Invite the human to run `diffvet review --since-last`.

3. If the prompt approves changes (`APPROVE`):
   - Execute the configured next-stage instructions (commit, branch sync, or PR)
     while respecting repository git rules.

## Guardrails

- Do not launch interactive `diffvet review` inside a non-interactive shell—it
  is the human reviewer's TUI.
- Do not lower `.diffvet.toml` severities or add linter suppressions to bypass
  `diffvet check`.
