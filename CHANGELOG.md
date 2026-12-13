# Changelog

All notable changes to `diffvet` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Initial repository setup with MIT `LICENSE`, `.gitignore`, `README.md`, and `PRD.md` covering the `v0.1.0` MVP and `v0.2.0`+ roadmap.
- `AGENTS.md` with workspace architecture, PR conventions, and changelog guidelines for AI coding agents.
- `CHANGELOG.md` tracking ongoing changes under `[Unreleased]`.
- Rust workspace scaffold with four crates (`diffvet-core`, `diffvet-langs`, `diffvet-tui`, `diffvet-cli`), shared workspace metadata and Clippy lints, `rustfmt.toml`, `clippy.toml`, stub CLI subcommands (`review`, `check`, `prompt`, `checkpoint`, `init`), and smoke tests across all crates.
