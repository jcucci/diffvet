# `diffvet-python`

First-party Python Deep Analyzer sidecar for [`diffvet`](../../README.md), implementing the Deep Analyzer Sidecar Protocol (`v1`, NDJSON over stdio) with zero runtime dependencies.

## Capabilities

1. **Public API Signature Drift & Cross-Module Caller Blast Radius (`python.api-breaking-change` + `public_api_impact` metadata):**
   - Compares before/after AST-normalized public function, method, class, dataclass, and `__all__` export contracts (removed/renamed parameters, added required parameters, removed/changed defaults, narrowed parameter types, incompatible return types, async/sync flips, removed base classes, and deleted modules) while staying silent on formatting-only edits and backwards-compatible optional additions.
   - Scans repository modules (resolving direct/aliased imports, relative imports, and `__init__.py` re-exports) to report `caller_count` and sample `callers` (`path:Lline`), promoting impacted hunks to `Flagged`.
2. **Pluggable Fast Semantic Backends (`ty`, `basedpyright`, `pyright`, `mypy`, optional `ruff`):**
   - Auto-detects installed type checkers on `PATH` (or honors `options.backend` and trusted CLI overrides `--backend-cmd`, `--ruff-cmd`, `--use-repo-venv`), runs optional curated semantic rules from `ruff`, normalizes outputs into canonical `python.<rule>` findings filtered strictly to changed hunks, and degrades gracefully with a helpful `diagnostic` notice when no external backend is installed.
3. **Review-Focused Built-In Semantic Smells (strictly hunk-scoped, always active):**
   - `python.union-attr` / `python.arg-type` / `python.return-value` / `python.type-hazard`: newly introduced `Optional`/`None` dereferences (including cross-module return annotations), incompatible argument/return types, missing required arguments, and missing attributes on known classes.
   - `python.swallowed-exception`: semantic resolution of caught exception aliases and project exception subclasses across modules that silently ignore errors or return defaults without logging or re-raising.
   - `python.unused-symbol`: newly introduced unused private helpers/methods, dead local variables, unused imports, and unreachable branches left after edits.
4. **Non-Mutating Shadow Overlays & Fast `doctor` Probe:**
   - Materializes a temporary shadow workspace when `after_content` diverges from disk (for `--staged`, commit ranges, and `--since-last`) without mutating working-tree files.
   - Immediately emits `hello` + `done` on empty-file `diffvet analyzer doctor` probes (`files = []`) without invoking external backends.

## Installing & Testing

Requires **Python >= 3.10**.

```bash
# Run the test suite (stdlib unittest — zero dependencies required)
cd analyzers/diffvet-python
PYTHONPATH=src python3 -m unittest discover -s tests -v

# Install onto PATH via uv or pipx
uv tool install ./analyzers/diffvet-python
# or: pipx install ./analyzers/diffvet-python
```

## Configuration

Scaffold with `diffvet init --analyzer python` or add to `~/.config/diffvet/config.toml` (user-trusted) / `.diffvet.toml`:

```toml
[[analyzers]]
name = "python"
command = ["diffvet-python", "--stdio"]
extensions = ["py", "pyi"]
timeout_ms = 15000
ignore = ["**/.venv/**", "**/__pycache__/**", "**/migrations/**"]
options = { hunk_scoped = true, caller_impact = true, strict_optional = true }

[analyzers.rules]
"python.api-breaking-change" = "error"
"python.union-attr" = "error"
"python.arg-type" = "error"
"python.return-value" = "warn"
"python.import-untyped" = "off"
```

### Emitted Rule IDs

| Rule ID | Default Severity | Category | Description |
| :--- | :--- | :--- | :--- |
| `python.api-breaking-change` | `error` | `contract` | Breaking public function/method/class/dataclass signature or `__all__` export change (with `public_api_impact` metadata). |
| `python.union-attr` | `error` | `reliability` | `Optional` / `None` attribute access, method call, subscript, or call without a `None` guard. |
| `python.arg-type` | `error` | `reliability` | Incompatible argument type, missing required argument, unexpected keyword argument, or excess positional arguments. |
| `python.return-value` | `warn` | `reliability` | Return expression incompatible with the function's declared return annotation. |
| `python.type-hazard` | `error` / `warn` | `reliability` | Missing attribute on a known class or other hunk-scoped static type hazard. |
| `python.attr-defined` | `error` | `reliability` | Attribute missing on receiver type reported by an external type checker. |
| `python.swallowed-exception` | `warn` | `reliability` | Bare `except:`, `Exception`/`BaseException` alias, or project exception subclass caught and silently swallowed without logging or re-raising. |
| `python.unused-symbol` | `warn` | `maintainability` | Newly introduced unused private helper/method, dead local variable, unused import, or unreachable branch. |
| `python.import-untyped` | `info` | `maintainability` | Missing third-party type stubs (muted by default in `PRESET_PYTHON`). |

### Supported `options`

| Option | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `hunk_scoped` | `bool` | `true` | Restrict diagnostics and semantic smells to changed hunks. |
| `caller_impact` | `bool` | `true` | Scan repository modules for callers impacted by breaking public API changes. |
| `strict_optional` | `bool` | `true` | Enforce strict `Optional` / `None` dereference checks. |
| `backend` | `string` | `"auto"` | External type-checker backend: `"auto"`, `"ty"`, `"basedpyright"`, `"pyright"`, `"mypy"`, or `"none"`. |
| `ruff` | `bool` | `true` | Run optional curated semantic Ruff rules when `ruff` is installed on `PATH`. |
| `max_callers` | `number` | `25` | Cap on sample `path:Lline` entries included in `public_api_impact.callers`. |
| `backend_timeout_ms` | `number` | `10000` | Wall-clock timeout in milliseconds for each external backend subprocess. |
| `check_tests` | `bool` | `false` | Emit `python.api-breaking-change` findings on test files (`tests/`, `test_*.py`, `*_test.py`). |

### Trusted CLI Flags

Custom executable overrides and repository-local virtualenv lookups are intentionally exposed **only** as CLI flags (configured in user-trusted `command = [...]`) rather than `request.options`, preserving `diffvet`'s repository trust boundary:

- `--backend-cmd <CMD>` / `--backend-arg <ARG>` — Explicit type-checker command override.
- `--ruff-cmd <CMD>` / `--ruff-arg <ARG>` — Explicit `ruff` command override.
- `--use-repo-venv` — Opt in to resolving backends from `<repo_root>/.venv` or `venv` before `PATH`.

Verify installation and Protocol `v1` handshake:

```bash
diffvet analyzer doctor python --trust-analyzers
```
