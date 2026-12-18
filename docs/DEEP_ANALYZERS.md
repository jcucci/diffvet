# Deep Analyzer Sidecar Protocol (`v1`)

`diffvet` keeps its core Tier 1 (diff heuristics) and Tier 2 (Tree-sitter AST diff) analysis **in-process, zero-config, offline, and fast (< 250ms)**. When you want compiler-grade semantic intelligence—such as full type resolution, nullability diagnostics, cross-project caller impact, or breaking public API checks—you can opt into out-of-process **Deep Analyzer sidecars**.

When no `[[analyzers]]` are configured (or when no enabled analyzer matches any changed file extension), `diffvet` spawns **zero** subprocesses and incurs zero overhead.

---

## Table of Contents

1. [Quickstart: Presets & Analyzer CLI (`init`, `list`, `doctor`)](#quickstart-presets--analyzer-cli-init-list-doctor)
2. [Configuration (`[[analyzers]]`)](#configuration-analyzers)
3. [Rule Severity Overrides & Path Ignores](#rule-severity-overrides--path-ignores)
4. [Protocol Specification (`v1`, JSON over stdio)](#protocol-specification-v1-json-over-stdio)
   - [Request (`stdin`)](#request-stdin)
   - [Response Stream (`stdout`, NDJSON)](#response-stream-stdout-ndjson)
   - [Path & Hunk Anchoring Rules](#path--hunk-anchoring-rules)
   - [Timeouts & Graceful Degradation](#timeouts--graceful-degradation)
5. [First-Party `.NET` Sidecar: `diffvet-roslyn`](#first-party-net-sidecar-diffvet-roslyn)
6. [Packaging & Distribution Conventions](#packaging--distribution-conventions)
7. [Building Third-Party Sidecars (`tsserver`, `rust-analyzer`, `mypy`)](#building-third-party-sidecars-tsserver-rust-analyzer-mypy)
8. [Checklist for Sidecar Authors](#checklist-for-sidecar-authors)

---

## Quickstart: Presets & Analyzer CLI (`init`, `list`, `doctor`)

### Scaffold a Review-Focused Preset (`diffvet init --analyzer <name>`)

Generate a starter `.diffvet.toml` pre-tuned for high-signal code review (breaking public APIs, caller impact, and hunk-scoped semantic hazards while muting noisy style churn):

```bash
# Scaffold a single preset
diffvet init --analyzer roslyn

# Scaffold multiple presets in one polyglot repository (use --force to overwrite)
diffvet init --analyzer roslyn --analyzer ts --force
```

| Preset | Binary | Matched Extensions | Review Signals Emphasized |
| :--- | :--- | :--- | :--- |
| `roslyn` | `diffvet-roslyn` | `.cs` | Breaking public API & caller impact, nullability dereferences (`CS8602`/`CS8603`), semantic swallowed exceptions |
| `ts` | `diffvet-ts` | `.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.jsx` | Exported signature breaks, strict null/undefined hazards (`TS2532`), hunk-scoped type mismatches (`TS2322`) |
| `rust` | `diffvet-rust` | `.rs` | Public item/trait breaks, newly introduced `unsafe`, production `.unwrap()` hazards (ignoring tests) |
| `python` | `diffvet-python` | `.py`, `.pyi` | Public signature breaks, `Optional`/`None` attribute hazards (`union-attr`), caller argument mismatches (`arg-type`) |
| `go` | `diffvet-go` | `.go` | Exported API/interface breaks, unchecked error returns (`errcheck`), nil pointer & `context.CancelFunc` leaks |
| `lsp` | `diffvet-lsp` | `.ts`, `.rs`, `.py`, `.go`, `.cs` | Generic LSP-to-`diffvet` v1 bridge exposing hunk-scoped compiler errors, warnings, and API impact |

### Inspect Configured Analyzers (`diffvet analyzer list`)

List all effective `[[analyzers]]` merged across user (`~/.config/diffvet/config.toml`) and repository (`.diffvet.toml`) layers—including matched extensions, enabled state, trust status (`user-trusted` vs. `repo-defined (requires --trust-analyzers)`), timeout, and merged rule overrides:

```bash
diffvet analyzer list
diffvet analyzer list --format json
diffvet analyzer list --trust-analyzers
```

### Verify Sidecar Health & Protocol Handshake (`diffvet analyzer doctor`)

Verify that each configured analyzer binary resolves on `PATH` and completes a lightweight synthetic `v1` handshake (`files = []`, verifying `hello`/`done`), reporting protocol version, measured startup latency, and actionable remediation tips for `missing_binary`, `untrusted_command`, `incompatible_protocol`, `timeout`, `non_zero_exit`, or `malformed_output`:

```bash
# Check all configured analyzers (strictly skips untrusted repo commands without executing them)
diffvet analyzer doctor

# Machine-readable JSON report (exits 0 when all enabled analyzers are healthy, 1 on issues, 2 on config/CLI errors)
diffvet analyzer doctor --format json

# Explicitly opt in to probing repo-defined commands, or target a single analyzer by name
diffvet analyzer doctor --trust-analyzers
diffvet analyzer doctor roslyn --trust-analyzers
```

> **Trust guarantee:** `diffvet analyzer doctor` **never** spawns an untrusted repository-defined `command` unless `--trust-analyzers` is explicitly passed. Passive `PATH` lookup only inspects filesystem metadata.

---

## Configuration (`[[analyzers]]`)

Configure deep analyzers in either `~/.config/diffvet/config.toml` (user defaults) or `.diffvet.toml` (repository-level). Entries are merged by `name` across layers (`user` < `repo`), so a repository can tune `timeout_ms`, `options`, `ignore`, `rules`, or set `enabled = false` on a user-defined analyzer.

```toml
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
enabled = true                 # optional (default: true)
timeout_ms = 15000             # optional (default: 15000 ms, must be > 0)
ignore = ["**/Generated/**"]   # optional analyzer-level path ignore globs
options = { configuration = "Debug", solution = "MyApp.sln" }

[analyzers.rules]
"roslyn.CS0168" = "off"
"roslyn.api-breaking-change" = { severity = "error", ignore = ["src/Legacy/**"] }
```

### Field Reference

| Field | Type | Required | Default | Description |
| :--- | :--- | :--- | :--- | :--- |
| `name` | `string` | Yes | — | Unique identifier (`[A-Za-z0-9_-]+`). Also serves as the `<name>.*` rule prefix recognized under global `[rules]`. |
| `command` | `string[]` | Yes (for new entries) | — | Executable and arguments invoked directly without a shell (`Command::new(command[0])`). |
| `extensions` | `string[]` | Yes (for new entries) | — | File extensions (case-insensitive, leading `.` stripped) that trigger this analyzer. |
| `enabled` | `bool` | No | `true` | Toggle an analyzer on/off without deleting its configuration. |
| `timeout_ms` | `u64` | No | `15000` | Wall-clock deadline in milliseconds. Sidecars exceeding this limit are terminated cleanly and reported as a non-fatal warning. |
| `ignore` | `string[]` | No | `[]` | Glob patterns excluded from both the request payload and emitted findings/metadata. |
| `options` | `table` | No | `{}` | Free-form JSON-compatible options object forwarded verbatim in the request's `options` field. |
| `rules` | `table` | No | `{}` | Analyzer-scoped rule overrides (`"off" \| "info" \| "warn" \| "error"` or `{ severity, ignore }`). |

> **Security trust boundary:** `diffvet` executes `command` directly via `std::process::Command` without a shell. To protect against untrusted cloned repositories executing arbitrary commands, `[[analyzers]]` commands declared or overridden in a repository `.diffvet.toml` are **skipped by default** with an `untrusted_command` warning. Define your trusted analyzer `command` once in `~/.config/diffvet/config.toml` (repositories can then safely tune `enabled`, `timeout_ms`, `ignore`, `options`, and `rules` by `name`), or pass `--trust-analyzers` to `diffvet check` / `diffvet review` when you explicitly trust the repository's `.diffvet.toml`.

---

## Rule Severity Overrides & Path Ignores

Findings emitted by sidecars integrate with `diffvet`'s rule configuration, risk lanes (`Flagged` / `Core Logic` / `Mechanical`), Review Budget, `diffvet check` (`human`, `json`, `markdown`, `sarif`, `github`), `--fail-on`, `diffvet review` inline triage, AIDLC prompt compilation, and `--since-last` checkpoints.

Sidecar rules can be overridden in two places:

1. **Analyzer-scoped (`[[analyzers]].rules`):** Highest precedence. Accepts any rule ID emitted by that analyzer.
2. **Global `[rules]`:** Accepts any built-in rule ID (e.g. `"err.swallowed-catch"`) as well as any external rule ID prefixed with a configured analyzer name (`"<analyzer_name>.<rule>"`, e.g. `"roslyn.CS8602"`).

```toml
[rules]
"roslyn.CS8602" = "error"
"roslyn.unused-symbol" = { severity = "info", ignore = ["tests/**"] }
```

Unrecognized rule IDs whose prefix does not match any configured `[[analyzers]].name` are still rejected with typo suggestions so misconfigurations fail fast.

---

## Protocol Specification (`v1`, JSON over stdio)

Communication uses **JSON over standard I/O**:
- **Core → Sidecar (`stdin`):** One single-line UTF-8 JSON object followed by `\n` and EOF.
- **Sidecar → Core (`stdout`):** Stream of **Newline-Delimited JSON (NDJSON)** objects, one JSON object per line (`\n`-terminated).
- **Diagnostics / crash logs (`stderr`):** Free-form text captured (bounded) by `diffvet` only if the sidecar exits with a non-zero status code. Sidecars **must not** print non-JSON logs to `stdout`.

### Request (`stdin`)

```json
{
  "protocol_version": 1,
  "analyzer": "roslyn",
  "repo_root": "/abs/path/to/repo",
  "source_label": "working tree",
  "options": {
    "configuration": "Debug"
  },
  "files": [
    {
      "path": "src/OrderService.cs",
      "old_path": null,
      "status": "modified",
      "hunks": [
        {
          "hunk_id": "cc0ca4fed5f7de8562ee1ca1322496ec",
          "old_start": 10,
          "old_count": 4,
          "new_start": 10,
          "new_count": 7,
          "added_lines": [12, 13, 14],
          "removed_lines": [12]
        }
      ],
      "before_content": "...",
      "after_content": "..."
    }
  ]
}
```

- `protocol_version`: Always `1` for this protocol specification.
- `files`: Only files matching `extensions` and not excluded by `ignore`.
- `status`: One of `"added"`, `"modified"`, `"deleted"`, `"renamed"`, `"binary"`.
- `hunks`: Ordered unified diff hunks with both coordinate boxes (`old_start`/`old_count`, `new_start`/`new_count`) and exact 1-based `added_lines`/`removed_lines`.
- `before_content` / `after_content`: Optional UTF-8 file snapshots when available from git/working tree (enables accurate before/after semantic comparison and staged/commit-range overlays without touching files on disk).

### Response Stream (`stdout`, NDJSON)

Every non-empty line on `stdout` is a JSON object tagged by `"type"`:

#### 1. `hello` (optional handshake)
```json
{"type":"hello","protocol_version":1,"analyzer":"diffvet-roslyn","version":"0.1.0"}
```
If `protocol_version` does not equal `1`, `diffvet` emits an `incompatible_protocol` warning and ignores the sidecar's output without aborting the review.

#### 2. `finding` (normalized finding record)
```json
{
  "type": "finding",
  "rule_id": "roslyn.api-breaking-change",
  "severity": "error",
  "path": "src/OrderService.cs",
  "line_start": 7,
  "line_end": 7,
  "title": "Breaking public API change on `OrderService.CreateOrder`",
  "explanation": "Parameter `customerId` changed from `string` to `Guid`.",
  "remediation_hint": "Preserve a backwards-compatible overload or update all callers.",
  "hunk_id": "cc0ca4fed5f7de8562ee1ca1322496ec",
  "category": "contract",
  "symbol": "SampleApp.OrderService.CreateOrder(string, decimal)"
}
```

- **Required fields:** `rule_id`, `severity` (`"info" | "warn" | "error"`), `path`, `line_start`, `title`.
- **Optional fields:** `line_end` (defaults to `line_start`), `explanation`, `remediation_hint`, `hunk_id` (auto-resolved from `DiffSet` if omitted), `category` (`"security" | "scope" | "observability" | "noise" | "escape_hatch" | "shortcut" | "tests" | "reliability" | "contract" | "maintainability" | "duplication"`), `symbol`.
- Setting `category: "contract"` promotes the affected hunk/file with `FlagReason::PublicApiChange`; `category: "security"` promotes with `FlagReason::SecurityTouch`.

#### 3. `metadata` (optional symbol / impact metadata)
```json
{
  "type": "metadata",
  "kind": "public_api_impact",
  "path": "src/OrderService.cs",
  "line_start": 7,
  "line_end": 7,
  "hunk_id": "cc0ca4fed5f7de8562ee1ca1322496ec",
  "symbol": "SampleApp.OrderService.CreateOrder(string, decimal)",
  "summary": "Public signature changed (2 workspace callers impacted)",
  "caller_count": 2,
  "callers": [
    "src/SampleApp/CheckoutController.cs:L15",
    "src/SampleApp.Consumer/OrderWorkflow.cs:L11"
  ],
  "breaking": true,
  "attributes": {}
}
```
Records with `"breaking": true` or `"kind": "public_api_impact"` promote the anchored hunk/file with `FlagReason::PublicApiChange` and surface in CLI `human`, `json`, and `markdown` reports.

#### 4. `diagnostic` (optional non-fatal sidecar notice)
```json
{"type":"diagnostic","level":"warn","message":"Project not restored; using runtime BCL fallback references."}
```
`level` is `"info"` or `"warn"`.

#### 5. `done` (optional stream completion marker)
```json
{"type":"done","files_analyzed":1,"duration_ms":412}
```

### Path & Hunk Anchoring Rules

- `path` may be repository-relative (`src/Foo.cs`) or an absolute path inside `repo_root` (automatically normalized to a `/`-separated repository-relative path).
- Paths escaping `repo_root` (e.g. `../outside.cs`) are rejected with a `malformed_output` warning.
- Line numbers are 1-based inclusive. If `hunk_id` is omitted, `diffvet-core` matches `(path, line_start..=line_end)` against the file's diff hunks automatically.

### Timeouts & Graceful Degradation

A deep analyzer failure **never aborts** `diffvet check` or `diffvet review`. Every failure mode emits a structured `AnalyzerDiagnostic` warning (surfaced in `human`/`json`/`markdown` output, SARIF `toolExecutionNotifications`, GitHub Actions `::warning`, and the `diffvet review` status bar):

| Failure Mode | `AnalyzerDiagnosticKind` | Behavior |
| :--- | :--- | :--- |
| Binary not found | `missing_binary` | Emits warning; continues with built-in analysis. |
| Exceeds `timeout_ms` | `timeout` | Kills and reaps sidecar process, discards incomplete results, emits warning. |
| Non-zero exit / crash | `non_zero_exit` | Captures bounded stderr excerpt in warning; keeps any valid findings already streamed before exit. |
| Invalid JSON / schema / path escape | `malformed_output` | Emits warning (capped per analyzer) and skips bad lines while preserving valid lines. |
| Unsupported `protocol_version` | `incompatible_protocol` | Emits warning and ignores sidecar output. |
| Untrusted repo `command` | `untrusted_command` | Skips spawning repo-defined command without `--trust-analyzers`; continues with built-in analysis. |
| Sidecar `type = "diagnostic"` | `sidecar_notice` | Surfaces notice directly in report diagnostics. |

---

## First-Party `.NET` Sidecar: `diffvet-roslyn`

The repository ships a first-party .NET Roslyn sidecar under [`analyzers/diffvet-roslyn/`](../analyzers/diffvet-roslyn/).

### Capabilities

1. **MSBuild & Roslyn Workspace Loading:** Discovers enclosing `.sln` / `.csproj` files (or honors `options.solution`, `options.project`, `options.configuration`), overlays diff `after_content` onto workspace documents so staged and commit-range diffs analyze accurately, and gracefully falls back to a runtime-referenced Roslyn `AdhocWorkspace` when projects are standalone or unrestored.
2. **Hunk-Scoped Compiler Diagnostics (`roslyn.<CSxxxx>`):** Surfaces Roslyn semantic errors and warnings (e.g., `CS8602` nullability dereference, `CS0168`/`CS0219` unused variables, type errors) overlapping changed hunks without spamming pre-existing untouched diagnostics.
3. **Breaking Public API Signature Detection (`roslyn.api-breaking-change` + `public_api_impact` metadata):** Compares before/after semantic public/protected API surfaces to flag removed members, narrowed visibility (`public` → `internal`/`private`), and changed parameter/return types—and scans workspace references across projects to list impacted callers.
4. **Semantic Unused Symbols (`roslyn.unused-symbol`):** Finds newly introduced unused `private` fields, methods, properties, and unread local variables across the loaded workspace (deduplicated against compiler unused diagnostics).
5. **Semantic Swallowed Exceptions (`roslyn.swallowed-exception`):** Resolves caught exception types (including `using` type aliases to `System.Exception` / `System.SystemException`) and uses Roslyn data-flow analysis to flag broad catch blocks that ignore the exception or return silent defaults while ignoring properly logged, rethrown, filtered (`when`), or specific catches.

### Building & Configuring `diffvet-roslyn`

Requires the **.NET 10 SDK** (or newer):

```bash
# Build and run the automated xUnit + SampleSolution integration tests
dotnet test analyzers/diffvet-roslyn/DiffvetRoslyn.sln

# Build a release binary
dotnet build analyzers/diffvet-roslyn/src/Diffvet.Roslyn/Diffvet.Roslyn.csproj -c Release
```

Then configure it in `.diffvet.toml` or `~/.config/diffvet/config.toml` (or scaffold with `diffvet init --analyzer roslyn`):

```toml
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
timeout_ms = 20000
# Optional MSBuild hints:
# options = { solution = "MyApp.sln", configuration = "Debug" }
```

---

## Packaging & Distribution Conventions

Core `diffvet` intentionally remains a **single, fast, dependency-free native Rust binary** with zero runtime dependency on `.NET`, Node.js, Python, Go, or language servers. First-party and community Deep Analyzer sidecars follow consistent packaging conventions so developers install only the runtimes they already use.

### 1. Binary & CLI Contract

- **Executable name:** `diffvet-<name>` on `PATH` (e.g., `diffvet-roslyn`, `diffvet-ts`, `diffvet-rust`, `diffvet-python`, `diffvet-go`, `diffvet-lsp`).
- **Standard flags:**
  - `--stdio` — Reads one Protocol `v1` JSON request on `stdin` and streams NDJSON records to `stdout` (also accepted as default mode).
  - `--version` / `-V` — Prints `<sidecar-name> <semver>` and exits `0`.
  - `--help` / `-h` — Prints concise usage text and exits `0`.
- **Fast empty-file probe:** When `request.files` is empty (sent by `diffvet analyzer doctor`), sidecars should immediately emit `hello` + `done` and exit `0` without loading heavy workspaces/compilers so `doctor` completes in tens of milliseconds.

### 2. Ecosystem-Native Packages & Standalone Release Assets

Ship sidecars through the target ecosystem's native package manager **and** (where practical) standalone prebuilt release archives so CI workflows can pin exact versions without installing extra toolchains:

| Sidecar | Primary Ecosystem Package | Standalone Release Archive Convention |
| :--- | :--- | :--- |
| `diffvet-roslyn` (.NET / C#) | `dotnet tool install -g diffvet-roslyn` (NuGet global tool) | `diffvet-roslyn-v<ver>-<rid>.tar.gz` / `.zip` + `SHA256SUMS` (e.g., `linux-x64`, `linux-arm64`, `osx-arm64`, `win-x64`) |
| `diffvet-ts` (TypeScript / JS) | `npm install -g @diffvet/analyzer-ts` (or `pnpm`/`bun`) | Optional single-file executable archives + `SHA256SUMS` |
| `diffvet-rust` (Rust) | `cargo binstall diffvet-rust` / `cargo install --locked diffvet-rust` | `diffvet-rust-v<ver>-<triple>.tar.gz` / `.zip` + `SHA256SUMS` |
| `diffvet-python` (Python) | `uv tool install diffvet-python` / `pipx install diffvet-python` | Pure-Python wheel / sdist on PyPI |
| `diffvet-go` (Go) | `go install github.com/jcucci/diffvet-go@latest` | `diffvet-go-v<ver>-<os>-<arch>.tar.gz` / `.zip` + `SHA256SUMS` |
| `diffvet-lsp` (Generic LSP) | `cargo binstall diffvet-lsp` / `cargo install --locked diffvet-lsp` | `diffvet-lsp-v<ver>-<triple>.tar.gz` / `.zip` + `SHA256SUMS` |

### 3. Independent Releases & Protocol Versioning

- **Separate release lifecycle:** Sidecars version and release independently of core `diffvet` (using component tags such as `diffvet-roslyn-v0.1.0` or dedicated sidecar repositories). Updating a compiler SDK or adding a semantic rule in a sidecar never requires a core `diffvet` release.
- **Protocol compatibility:** Compatibility is governed strictly by `protocol_version` (`1`), not by matching crate/sidecar SemVer numbers. Any sidecar implementing Protocol `v1` works with any `diffvet` supporting Protocol `v1`, verified locally via `diffvet analyzer doctor`.
- **Integrity:** Release assets should always publish a companion `SHA256SUMS` file matching core `diffvet`'s release convention (see [`RELEASING.md`](../RELEASING.md)).

### 4. Recommended Team Configuration Split (Security + Ergonomics)

To get seamless local reviews **without** passing `--trust-analyzers` on every run and **without** weakening the repo trust boundary:

1. **Developer machine (`~/.config/diffvet/config.toml` — user-trusted):** Declare the installed sidecar `command` once:
   ```toml
   [[analyzers]]
   name = "roslyn"
   command = ["diffvet-roslyn", "--stdio"]
   extensions = ["cs"]
   ```
2. **Repository (`.diffvet.toml` — shared with the team):** Tune non-command fields (`timeout_ms`, `ignore`, `options`, `[analyzers.rules]`, or `enabled = false`) by matching `name`. Because `command` is not overridden in `.diffvet.toml`, `diffvet` preserves user trust automatically!
3. **CI / GitHub Actions:** Install a pinned sidecar version with verified checksums in the workflow and invoke `diffvet check --trust-analyzers` (and optionally gate setup with `diffvet analyzer doctor --trust-analyzers`).

---

## Building Third-Party Sidecars (`tsserver`, `rust-analyzer`, `mypy`)

Because the protocol is plain JSON-Lines over `stdin`/`stdout`, any language or tool can wrap an existing language server or type checker in ~30–80 lines of code.

### Example: Python `mypy` Wrapper

```toml
[[analyzers]]
name = "mypy"
command = ["python3", "scripts/diffvet-mypy.py"]
extensions = ["py"]
timeout_ms = 15000
```

```python
#!/usr/bin/env python3
import json, subprocess, sys

req = json.loads(sys.stdin.read())
print(json.dumps({"type": "hello", "protocol_version": 1, "analyzer": "diffvet-mypy", "version": "0.1.0"}))

paths = [f["path"] for f in req["files"] if f["status"] != "deleted"]
if paths:
    proc = subprocess.run(
        ["mypy", "--output=json", *paths],
        cwd=req["repo_root"],
        capture_output=True,
        text=True,
    )
    hunk_lines = {
        f["path"]: {ln for h in f["hunks"] for ln in h.get("added_lines", [])}
        for f in req["files"]
    }
    for line in proc.stdout.splitlines():
        item = json.loads(line)
        rel = item["file"].replace("\\", "/")
        if item["line"] not in hunk_lines.get(rel, set()):
            continue
        code = item.get("code") or "check"
        print(json.dumps({
            "type": "finding",
            "rule_id": f"mypy.{code}",
            "severity": "error" if item["severity"] == "error" else "warn",
            "path": rel,
            "line_start": item["line"],
            "line_end": item["line"],
            "title": item["message"],
            "explanation": f"mypy ({code}): {item['message']}",
            "remediation_hint": "Fix the static type error reported by mypy.",
            "category": "reliability",
        }))

print(json.dumps({"type": "done", "files_analyzed": len(paths)}))
```

### Example Patterns for `tsserver` & `rust-analyzer`

- **TypeScript (`tsserver` / `tsc`):** Load `tsconfig.json` via the TypeScript Compiler API (`ts.createProgram` with a custom `CompilerHost` overlaying `after_content`), collect semantic diagnostics on `added_lines`, and compare exported symbol signatures between `before_content` and `after_content` to emit `ts.api-breaking-change` + `public_api_impact` metadata.
- **Rust (`rust-analyzer` / `cargo check --message-format=json`):** Run `cargo check --message-format=json` (or query `rust-analyzer` diagnostics), filter compiler/Clippy spans to changed hunks, map diagnostic codes to `rust-analyzer.<code>` findings, and stream them as NDJSON lines.

---

## Checklist for Sidecar Authors

- Emit `{"type":"hello","protocol_version":1,...}` as the first line on `stdout`.
- Send all operational/debug logs to `stderr`, never `stdout`.
- Filter findings to changed hunks (`added_lines` / `removed_lines`) to keep signal-to-noise high.
- Prefix custom rule IDs with `<analyzer_name>.` (e.g., `roslyn.*`, `mypy.*`, `ts.*`) so users can override severities and ignore globs cleanly in `[rules]`.
- Honor `after_content` / `before_content` when provided so `--staged`, commit ranges, and `--since-last` deltas stay accurate even when working-tree files differ.
- Exit with code `0` after emitting `{"type":"done",...}`; use `{"type":"diagnostic","level":"warn",...}` for partial/recoverable issues instead of crashing.
