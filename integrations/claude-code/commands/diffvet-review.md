---
description: Run diffvet shift-left check, pull the latest diffvet review prompt, or verify round-2 fixes
argument-hint: "[check | prompt | since-last | <git-range>]"
---

Run the `diffvet` AIDLC workflow for this repository based on `$ARGUMENTS`:

- If `$ARGUMENTS` is empty or `check`:
  1. Run `diffvet check --format markdown --fail-on error`.
  2. Fix any `error` findings (and unintended `warn` smells) at their exact `path:Lstart-Lend` anchors without adding suppression comments or weakening tests.
  3. Re-run `diffvet check --format markdown --fail-on error` until it exits `0`, then invite me to run `diffvet review`.

- If `$ARGUMENTS` is `prompt`:
  1. Run `diffvet prompt` to load the latest compiled review gate prompt.
  2. If it requests changes, apply every finding and reviewer comment cleanly, run project tests, and verify with `diffvet check --since-last --format markdown --fail-on error`.
  3. If it is an approval prompt, follow the approved next-stage instructions.

- If `$ARGUMENTS` is `since-last`:
  1. Run `diffvet check --since-last --format markdown --fail-on error`.
  2. Report the `## Checkpoint Resolution` table (`resolved` / `modified` / `unchanged`) and fix any remaining findings before I run `diffvet review --since-last`.

- Otherwise, treat `$ARGUMENTS` as a git range and run `diffvet check "$ARGUMENTS" --format markdown --fail-on error`, summarizing any findings by file and line anchor.

Never invoke interactive `diffvet review` yourself.
