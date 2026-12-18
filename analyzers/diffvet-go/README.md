# `diffvet-go`

First-party Go Deep Analyzer sidecar for [`diffvet`](../../README.md), implementing the Deep Analyzer Sidecar Protocol (`v1`, NDJSON over stdio) powered by Go's native `go/packages`, `go/types`, and `golang.org/x/tools/go/analysis` compiler libraries.

## Capabilities

1. **Exported API Contract Drift & Cross-Package Caller Blast Radius (`go.api-breaking-change` + `public_api_impact` metadata):**
   - Compares before/after exported `go/types` object surfaces (functions, methods & value-to-pointer receiver narrowing, struct fields, interface method sets including newly added required methods, concrete interface satisfaction drift, exported vars/consts, and deleted files) while staying silent on formatting-only edits, comments, and parameter renames.
   - Walks `TypesInfo.Uses` (plus struct-qualified `TypesInfo.Selections` and keyed struct literals) across workspace packages to emit exact `caller_count`, sample `callers` (`path:Lline`), and `affected_packages`, promoting breaking hunks to `Flagged`.
2. **Semantic Error-Handling Review Smells (`go.unchecked-error`, `go.swallowed-error`):**
   - Uses `go/types` (not syntax heuristics) to flag newly added calls returning any type implementing `error` whose error value is discarded (`foo()`, `_ = foo()`, `v, _ := bar()`).
   - Flags newly added `if err != nil { ... }` blocks that silently drop the checked error (empty body, `_ = err`, silent `return nil` / `continue`) without returning, wrapping, logging, translating, or recording it.
3. **Hunk-Scoped Compiler & High-Signal `go/analysis` Passes (`go.<analyzer>`):**
   - Runs targeted in-process `golang.org/x/tools/go/analysis` passes (`copylocks`, `lostcancel`, `loopclosure`, `nilness`, `printf`) alongside Go compiler/type-checker errors (`go.typecheck`) strictly anchored to changed hunks so pre-existing repository issues never add review noise.
4. **Unused Unexported Symbols (`go.unused-symbol`):**
   - Flags newly added unexported package-level functions, methods, variables, constants, and struct fields with zero references across the package (including internal `*_test.go` files).
5. **In-Memory Overlays, Fast `doctor` Probe & Graceful Degradation:**
   - Overlays `before_content` and `after_content` purely in memory via `packages.Config.Overlay` so `--staged`, commit ranges, and `--since-last` analyze accurately without touching disk.
   - Responds immediately to empty-file `diffvet analyzer doctor` probes (`files = []`) with `hello` + `done` without invoking `go/packages`.
   - Emits a non-fatal `diagnostic` notice and degrades cleanly when `go.mod` is missing or invalid.

## Building & Testing

```bash
cd analyzers/diffvet-go
go vet ./...
go test ./...
go build .
```

Install onto `PATH`:

```bash
cd analyzers/diffvet-go
go install .
```

## Configuration

Scaffold with `diffvet init --analyzer go` or add to `~/.config/diffvet/config.toml` (user-trusted) / `.diffvet.toml`:

```toml
[[analyzers]]
name = "go"
command = ["diffvet-go", "--stdio"]
extensions = ["go"]
timeout_ms = 15000
ignore = ["**/vendor/**", "**/*.pb.go", "**/*_mock.go"]
options = { hunk_scoped = true, caller_impact = true }

[analyzers.rules]
"go.api-breaking-change" = "error"
"go.unchecked-error" = "warn"
"go.swallowed-error" = "warn"
"go.nilness" = "error"
"go.lostcancel" = "warn"
"go.unused-symbol" = "info"
```

### Emitted Rule IDs

| Rule ID | Default Severity | Category | Description |
| :--- | :--- | :--- | :--- |
| `go.api-breaking-change` | `error` | `contract` | Breaking exported function, method, struct field, interface method set, receiver narrowing, or interface satisfaction change (accompanied by `public_api_impact` metadata). |
| `go.unchecked-error` | `warn` | `reliability` | Newly added call returning `error` (resolved via `go/types`) whose error return is ignored or discarded with `_`. |
| `go.swallowed-error` | `warn` | `reliability` | Newly added `if err != nil` block that silently drops the error without logging, wrapping, translating, or returning it. |
| `go.nilness` | `error` | `reliability` | Hunk-scoped SSA nil pointer dereference or redundant nil check (`nilness`). |
| `go.copylocks` | `warn` | `reliability` | Hunk-scoped lock/mutex value copy (`copylocks`). |
| `go.lostcancel` | `warn` | `reliability` | Hunk-scoped leaked `context.CancelFunc` (`lostcancel`). |
| `go.loopclosure` | `warn` | `reliability` | Hunk-scoped loop variable capture hazard (`loopclosure`). |
| `go.printf` | `warn` | `reliability` | Hunk-scoped format string/argument mismatch (`printf`). |
| `go.typecheck` | `error` | `reliability` | Hunk-scoped Go parser or `go/types` compiler error. |
| `go.unused-symbol` | `info` | `maintainability` | Newly added unexported function, method, variable, constant, or struct field with zero package references. |

### Supported `options`

| Option | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `hunk_scoped` | `bool` | `true` | Restrict vet, typecheck, error-handling, and unused-symbol findings to changed hunks. |
| `caller_impact` | `bool` | `true` | Scan workspace packages via `TypesInfo.Uses` for callers impacted by breaking exported APIs. |
| `include_tests` | `bool` | `true` | Include `*_test.go` packages when loading workspace references and unexported symbol usages. |
| `max_callers` | `number` | `25` | Maximum sample `path:Lline` entries included in `public_api_impact.callers`. |
| `build_tags` | `string[] \| string` | `[]` | Optional Go build tags passed as `-tags=...` to `go/packages`. |

Verify installation and Protocol `v1` handshake:

```bash
diffvet analyzer doctor go --trust-analyzers
```
