# diffvet

A fast, flow-first terminal code reviewer and deterministic **agent-smell linter** built in Rust—designed as the human-in-the-loop quality gate for modern AI-assisted development lifecycles (AIDLC).

> **Status:** Early design / pre-MVP. See [`PRD.md`](./PRD.md) for the full product specification, architecture, and roadmap.

## Why `diffvet`?

AI coding agents make writing code cheap, shifting the real bottleneck to **reviewing large diffs** and **catching subtle agent failure modes** (tampered tests, swallowed exceptions, secret leaks, unexpected lockfile edits, verbose debug logs, or bloated mechanical churn).

`diffvet` combines three pieces in one fast binary + reusable Rust library:

1. **Deterministic Agent-Smell Linter (`diffvet check`):** Local, sub-second diff + Tree-sitter AST analysis across C#, TypeScript/JS, Rust, Go, and Python—usable locally by agents/humans or in CI.
2. **Flow-First Review TUI (`diffvet review`):** A Ratatui terminal interface built for Inbox-Zero momentum—risk-ordered hunks, one-keystroke bulk collapsing of mechanical noise (version bumps, lockfiles, formatting), inline smell triage, and round-2 checkpoint diffs.
3. **Closed-Loop AIDLC Gate:** Outputs either one clean, `file:line`-anchored **Agent Feedback Prompt** (combining confirmed smells + your review notes) or a configurable **Proceed Prompt** to trigger the next step in your local workflow (commit, PR, etc.).

## License

MIT — see [`LICENSE`](./LICENSE).
