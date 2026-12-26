# `diffvet-roslyn`

First-party `.NET` / C# Roslyn Deep Analyzer sidecar for [`diffvet`](../../README.md), implementing the Deep Analyzer Sidecar Protocol (`v1`, JSON over stdio).

## Capabilities

1. **MSBuild & Roslyn Workspace Loading with Ad-Hoc Fallback:**
   - Discovers enclosing `.sln` / `.csproj` files (or honors `options.solution`, `options.project`, and `options.configuration`) and overlays diff `after_content` onto workspace documents so staged, commit-range, and `--since-last` diffs analyze accurately without mutating working-tree files.
   - Gracefully degrades to a runtime-referenced Roslyn `AdhocWorkspace` with a non-fatal diagnostic notice when projects are standalone or unrestored.
2. **Breaking Public API Signature Detection & Caller Impact (`roslyn.api-breaking-change` + `public_api_impact` metadata):**
   - Compares before/after semantic public and protected API surfaces (including deleted files) to catch removed members, narrowed visibility (`public` → `internal`/`private`), and changed parameter or return types with overload matching.
   - Scans cross-project workspace references to list impacted callers, promoting high-risk hunks to `Flagged`.
3. **Hunk-Scoped Compiler & Nullability Diagnostics (`roslyn.<CSxxxx>`):**
   - Surfaces Roslyn semantic errors and warnings (such as `CS8602`/`CS8603` nullability dereferences, type errors, and `CS0168`/`CS0219` unused variables) overlapping changed hunks without spamming pre-existing diagnostics.
4. **Semantic Unused Symbols (`roslyn.unused-symbol`):**
   - Flags newly introduced unused `private` fields, methods, properties, and unread local variables across the loaded workspace (deduplicated against compiler unused diagnostics).
5. **Semantic Swallowed Exceptions (`roslyn.swallowed-exception`):**
   - Resolves caught exception types (including `using` type aliases to `System.Exception` / `System.SystemException`) and uses Roslyn data-flow analysis to flag broad catches that discard the exception or return silent defaults while ignoring logged, rethrown, filtered (`when`), or specific catches.

## Building & Testing

Requires the **.NET 10 SDK** (or newer):

```bash
dotnet test analyzers/diffvet-roslyn/DiffvetRoslyn.sln
dotnet build analyzers/diffvet-roslyn/src/Diffvet.Roslyn/Diffvet.Roslyn.csproj -c Release
```

## Configuration

Scaffold with `diffvet init --analyzer roslyn` or add to `~/.config/diffvet/config.toml` (user-trusted) / `.diffvet.toml`:

```toml
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
timeout_ms = 20000
ignore = ["**/bin/**", "**/obj/**"]
# Optional MSBuild / workspace hints:
# options = { solution = "MyApp.sln", configuration = "Debug" }
```

### Emitted Rule IDs

Configure per-rule overrides under `[analyzers.rules]` (or global `[rules]`):

| Rule ID | Default Severity | Category | Description |
| :--- | :--- | :--- | :--- |
| `roslyn.api-breaking-change` | `error` | `contract` | Breaking public/protected member removal, visibility narrowing, or signature change (accompanied by `public_api_impact` metadata). |
| `roslyn.swallowed-exception` | `warn` | `reliability` | Broad `catch` block resolved via Roslyn semantic/data-flow analysis that swallows the exception without logging or rethrowing. |
| `roslyn.unused-symbol` | `info` | `maintainability` | Newly introduced unused `private` member or unread local variable on changed hunks. |
| `roslyn.<CSxxxx>` | `error` / `warn` | `reliability` | Hunk-scoped Roslyn compiler and nullability diagnostics (e.g., `roslyn.CS8602`, `roslyn.CS8603`). |

### Supported `options`

| Option | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `solution` | `string` | auto-discovered | Explicit `.sln` path (relative to repo root or absolute) to load via MSBuild. |
| `project` | `string` | auto-discovered | Explicit `.csproj` path when targeting a single project. |
| `configuration` | `string` | MSBuild default | Build configuration passed to `MSBuildWorkspace` (e.g., `"Debug"`, `"Release"`). |
| `workspace_mode` | `string` | auto (`msbuild` with fallback) | Set to `"adhoc"` to bypass MSBuild loading and use the lightweight `AdhocWorkspace` directly. |

Verify installation and protocol handshake:

```bash
diffvet analyzer doctor roslyn --trust-analyzers
```
