//! First-party Generic LSP Bridge Deep Analyzer sidecar for `diffvet`.
//!
//! Translates standard Language Server Protocol (LSP) diagnostics, document symbols, and
//! workspace references into `diffvet` Deep Analyzer Protocol (`v1` one-shot stdio and `v2`
//! persistent warm IPC) review-focus signals.

pub mod analysis;
pub mod lsp;
pub mod protocol;
pub mod session;
