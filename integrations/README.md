# `diffvet` Agent Harness & Git Hook Integrations

Ready-to-drop skills, hooks, snippets, and git hooks for plugging `diffvet` into local AI-assisted development lifecycles (AIDLC).

For the full architecture, AIDLC loop walkthrough, `.diffvet.toml` `[aidlc]` recipes, and verification steps, read [`docs/AGENT_INTEGRATIONS.md`](../docs/AGENT_INTEGRATIONS.md).

## Two Complementary Agent Skills

Each agent harness ships two skills so you can pick the style that fits your session:

- **`diffvet-gate`** — Background / shift-left AIDLC skill: automatically runs `diffvet check --format markdown --fail-on error` before handoff and consumes `diffvet prompt` on round 2.
- **`diffvet`** (`/diffvet` or `$diffvet`) — On-demand human-guided review skill: runs `diffvet check --format json` headlessly so the agent presents your Review Budget, risk lanes, and findings and drives triage questions directly in chat, with opt-in Ratatui TUI launching (`diffvet tui`) via [`shared/diffvet-review-helper.sh`](./shared/diffvet-review-helper.sh) (or clean manual `diffvet review` guidance) and automatic `diffvet prompt` consumption when a verdict is submitted.

## Directory Layout

| Harness | Files | Install Location |
| :--- | :--- | :--- |
| **Shared Helper** | [`shared/diffvet-review-helper.sh`](./shared/diffvet-review-helper.sh) | Copy into `<skill-dir>/diffvet/scripts/diffvet-review-helper.sh` (used by `/diffvet tui` & verdict detection across all three harnesses) |
| **Antigravity (`agy`)** | [`antigravity/skills/diffvet-gate/SKILL.md`](./antigravity/skills/diffvet-gate/SKILL.md)<br>[`antigravity/skills/diffvet/SKILL.md`](./antigravity/skills/diffvet/SKILL.md)<br>[`antigravity/hooks/hooks.json`](./antigravity/hooks/hooks.json)<br>[`antigravity/hooks/diffvet-stop-check.sh`](./antigravity/hooks/diffvet-stop-check.sh) | Project: `.agents/skills/{diffvet-gate,diffvet}/SKILL.md` (and optional `.agents/hooks.json`)<br>Global: `~/.gemini/config/skills/{diffvet-gate,diffvet}/SKILL.md` |
| **Claude Code** | [`claude-code/skills/diffvet-gate/SKILL.md`](./claude-code/skills/diffvet-gate/SKILL.md)<br>[`claude-code/skills/diffvet/SKILL.md`](./claude-code/skills/diffvet/SKILL.md)<br>[`claude-code/commands/diffvet-review.md`](./claude-code/commands/diffvet-review.md)<br>[`claude-code/hooks/settings.local.json`](./claude-code/hooks/settings.local.json)<br>[`claude-code/hooks/diffvet-claude-hook.sh`](./claude-code/hooks/diffvet-claude-hook.sh) | Project: `.claude/skills/{diffvet-gate,diffvet}/SKILL.md`, `.claude/commands/diffvet-review.md`, `.claude/settings.local.json`<br>Global: `~/.claude/skills/{diffvet-gate,diffvet}/SKILL.md` |
| **OpenAI Codex CLI** | [`codex/AGENTS.md.snippet`](./codex/AGENTS.md.snippet)<br>[`codex/skills/diffvet-gate/SKILL.md`](./codex/skills/diffvet-gate/SKILL.md)<br>[`codex/skills/diffvet/SKILL.md`](./codex/skills/diffvet/SKILL.md) | Project: append to `AGENTS.md` and/or copy skills to `.agents/skills/{diffvet-gate,diffvet}/SKILL.md`<br>Global: `~/.codex/skills/{diffvet-gate,diffvet}/SKILL.md` |
| **Generic / Git Hooks** | [`git-hooks/pre-commit`](./git-hooks/pre-commit)<br>[`git-hooks/pre-push`](./git-hooks/pre-push) | `.git/hooks/` (or your repo's `core.hooksPath` directory) |

## Quick Copy-Paste Setup

Run from the root of your target repository (assuming this `diffvet` checkout is at `$DIFFVET_REPO`):

```bash
# Antigravity (project-scoped skills + shared review helper)
mkdir -p .agents/skills/diffvet-gate .agents/skills/diffvet/scripts
cp "$DIFFVET_REPO/integrations/antigravity/skills/diffvet-gate/SKILL.md" \
   .agents/skills/diffvet-gate/SKILL.md
cp "$DIFFVET_REPO/integrations/antigravity/skills/diffvet/SKILL.md" \
   .agents/skills/diffvet/SKILL.md
cp "$DIFFVET_REPO/integrations/shared/diffvet-review-helper.sh" \
   .agents/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x .agents/skills/diffvet/scripts/diffvet-review-helper.sh

# Claude Code (project-scoped skills + slash command + shared review helper)
mkdir -p .claude/skills/diffvet-gate .claude/skills/diffvet/scripts .claude/commands
cp "$DIFFVET_REPO/integrations/claude-code/skills/diffvet-gate/SKILL.md" \
   .claude/skills/diffvet-gate/SKILL.md
cp "$DIFFVET_REPO/integrations/claude-code/skills/diffvet/SKILL.md" \
   .claude/skills/diffvet/SKILL.md
cp "$DIFFVET_REPO/integrations/shared/diffvet-review-helper.sh" \
   .claude/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x .claude/skills/diffvet/scripts/diffvet-review-helper.sh
cp "$DIFFVET_REPO/integrations/claude-code/commands/diffvet-review.md" \
   .claude/commands/diffvet-review.md

# OpenAI Codex CLI (AGENTS.md snippet + skills + shared review helper)
cat "$DIFFVET_REPO/integrations/codex/AGENTS.md.snippet" >> AGENTS.md
mkdir -p .agents/skills/diffvet-gate .agents/skills/diffvet/scripts
cp "$DIFFVET_REPO/integrations/codex/skills/diffvet-gate/SKILL.md" \
   .agents/skills/diffvet-gate/SKILL.md
cp "$DIFFVET_REPO/integrations/codex/skills/diffvet/SKILL.md" \
   .agents/skills/diffvet/SKILL.md
cp "$DIFFVET_REPO/integrations/shared/diffvet-review-helper.sh" \
   .agents/skills/diffvet/scripts/diffvet-review-helper.sh
chmod +x .agents/skills/diffvet/scripts/diffvet-review-helper.sh

# Generic Git hooks
cp "$DIFFVET_REPO/integrations/git-hooks/pre-commit" .git/hooks/pre-commit
cp "$DIFFVET_REPO/integrations/git-hooks/pre-push" .git/hooks/pre-push
chmod +x .git/hooks/pre-commit .git/hooks/pre-push
```
