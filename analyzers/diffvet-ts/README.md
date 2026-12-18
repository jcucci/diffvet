# `diffvet-ts` (`@diffvet/analyzer-ts`)

First-party TypeScript and JavaScript Deep Analyzer sidecar for [`diffvet`](../../README.md), implementing the Deep Analyzer Sidecar Protocol (`v1`, NDJSON over stdio) powered by the TypeScript Compiler API.

## Capabilities

1. **Breaking Exported API Contracts & Multi-Package Caller Blast Radius (`ts.api-breaking-change` + `public_api_impact` metadata):**
   - Compares before/after TypeChecker-resolved exported signatures (functions, callable constants, class constructors/methods/properties & visibility narrowing, interfaces, type aliases, enums, re-exports, and deleted files) while staying silent on formatting-only edits and backwards-compatible optional additions.
   - Scans workspace and cross-package callers (including barrel `index.ts` re-exports) to report `caller_count` and sample `callers` (`path:Lline`), promoting impacted hunks to `Flagged`.
2. **Hunk-Scoped Semantic & Nullability Diagnostics (`ts.<TSxxxx>`):**
   - Surfaces TypeScript semantic errors and strict nullability hazards (`ts.TS2322`, `ts.TS2532`, `ts.TS18048`, `ts.TS2366`, etc.) strictly overlapping changed hunks without spamming pre-existing repository errors.
3. **Agent-Specific Semantic Review Smells:**
   - `ts.unsafe-type-escape`: newly introduced `as any`, `as unknown as T`, and non-null `!` assertions where the TypeChecker knows the expression is nullable/incompatible.
   - `ts.floating-promise`: newly added calls returning a `Promise` / `PromiseLike` (resolved via TypeChecker) that are neither awaited, returned, assigned, `void`-marked, nor `.catch()`-handled.
   - `ts.unused-symbol`: newly introduced dead imports, local variables, non-exported helpers, and private class members left behind after an edit.
4. **Non-Mutating In-Memory Overlays & Standalone Fallback:**
   - Uses `ts.createProgram` with a read-only in-memory `CompilerHost` overlaying `before_content` and `after_content` so `--staged`, commit ranges, and `--since-last` analyze accurately without touching working-tree files.
   - Loads nearest `tsconfig.json` (including solution-style `references`) with a clean standalone fallback when absent.
   - Fast empty-file `doctor` probe (`files = []` immediately emits `hello` + `done` without loading `typescript` or `tsconfig.json`).

## Building & Testing

Requires **Node.js >= 20**.

```bash
cd analyzers/diffvet-ts
npm install
npm run typecheck
npm run build
npm test
```

Install locally onto `PATH`:

```bash
cd analyzers/diffvet-ts
npm run build
npm link
```

## Configuration

Scaffold with `diffvet init --analyzer ts` or add to `~/.config/diffvet/config.toml` (user-trusted) / `.diffvet.toml`:

```toml
[[analyzers]]
name = "ts"
command = ["diffvet-ts", "--stdio"]
extensions = ["ts", "tsx", "mts", "cts", "js", "jsx"]
timeout_ms = 15000
ignore = ["**/dist/**", "**/build/**", "**/node_modules/**", "**/*.d.ts"]
options = { hunk_scoped = true, caller_impact = true, strict_null_checks = true }

[analyzers.rules]
"ts.api-breaking-change" = "error"
"ts.TS2322" = "error"
"ts.TS2532" = "error"
"ts.TS7006" = "warn"
"ts.TS6133" = "off"
```

### Emitted Rule IDs

| Rule ID | Default Severity | Category | Description |
| :--- | :--- | :--- | :--- |
| `ts.api-breaking-change` | `error` | `contract` | Breaking exported signature, visibility, interface, type alias, enum, or removed-export change (with `public_api_impact` metadata). |
| `ts.unsafe-type-escape` | `warn` | `escape_hatch` | Newly introduced `as any`, `as unknown as T`, or non-null `!` assertion on a compiler-known nullable expression. |
| `ts.floating-promise` | `warn` | `reliability` | Newly introduced call returning a `Promise` that is neither awaited, returned, assigned, `void`-marked, nor `.catch()`-handled. |
| `ts.unused-symbol` | `warn` | `maintainability` | Newly introduced dead import, local variable, non-exported helper, or private class member. |
| `ts.<TSxxxx>` | `error` / `warn` | `reliability` / `maintainability` | Hunk-scoped TypeScript compiler semantic and strict-null diagnostics (e.g., `ts.TS2322`, `ts.TS2532`, `ts.TS18048`, `ts.TS2366`). |

### Supported `options`

| Option | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `hunk_scoped` | `bool` | `true` | Restrict diagnostics and semantic smells to changed hunks. |
| `caller_impact` | `bool` | `true` | Scan workspace and sibling packages for callers impacted by breaking exported APIs. |
| `strict_null_checks` | `bool` | `true` | Enforce `strictNullChecks` when running semantic diagnostics. |
| `tsconfig` | `string` | auto | Optional repository-relative path to an explicit `tsconfig.json`. |
| `allow_js` | `bool` | `true` | Analyze `.js`/`.jsx`/`.mjs`/`.cjs` files alongside TypeScript files. |
| `check_js` | `bool` | `false` | Enable full TypeScript type-checking (`checkJs`) on plain JavaScript files. |
| `max_callers` | `number` | `25` | Cap on sample `path:Lline` entries included in `public_api_impact.callers`. |

Verify installation and Protocol `v1` handshake:

```bash
diffvet analyzer doctor ts --trust-analyzers
```
