# `diffvet-lsp` — Generic LSP Deep Analyzer Sidecar

`diffvet-lsp` is a standalone, zero-bloat Rust sidecar for [`diffvet`](../../README.md) that bridges any standard Language Server Protocol (LSP) server (`typescript-language-server`, `rust-analyzer`, `pyright-langserver`, `gopls`, `clangd`, `omnisharp`, etc.) into `diffvet` Deep Analyzer Protocol (`v1` one-shot stdio and `v2` warm persistent sessions).

## Capabilities

- **Hunk-Scoped Semantic Diagnostics:** Collects LSP `Error` and `Warning` diagnostics (supporting both LSP 3.17 pull `textDocument/diagnostic` and push `textDocument/publishDiagnostics`) strictly overlapping changed diff hunks so pre-existing untouched debt never distracts the reviewer.
- **Blast-Radius & Caller Impact (`public_api_impact`):** Queries `textDocument/documentSymbol` and `textDocument/references` on modified exported/public declarations to attach `caller_count` and sample `callers` locations, automatically promoting high-blast-radius edits to the `Flagged` lane.
- **Unused / Dead-Code & Deprecated Extraction:** Converts LSP `DiagnosticTag.Unnecessary` (`<analyzer>.unused-code`) and `DiagnosticTag.Deprecated` (`<analyzer>.deprecated-usage`) on newly added lines into review findings even when reported as hints.
- **Protocol `v2` Warm Sessions:** Keeps the target language server initialized in memory across consecutive `diffvet check` / `diffvet review --since-last` runs over a local Unix domain socket with configurable idle TTL auto-shutdown (`idle_ttl_secs`), falling back seamlessly to `v1` one-shot stdio.

## Building & Testing

```bash
cd analyzers/diffvet-lsp
cargo test --locked
cargo build --release --locked
```

## Configuration Example

```toml
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["ts", "tsx"]
session = "warm"
idle_ttl_secs = 300
timeout_ms = 15000
options = { hunk_scoped = true, caller_impact = true, server_command = ["typescript-language-server", "--stdio"] }

[analyzers.rules]
"lsp.api-breaking-change" = "error"
"lsp.diagnostic-error" = "error"
"lsp.diagnostic-warning" = "warn"
"lsp.diagnostic-hint" = "off"
```

See [`docs/DEEP_ANALYZERS.md`](../../docs/DEEP_ANALYZERS.md) for the complete Protocol `v2` specification and options reference.
