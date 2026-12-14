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
- GitHub Actions CI workflow (`.github/workflows/ci.yml`) running `fmt`, `clippy`, and cross-platform `test` (`ubuntu-latest`, `macos-latest`) jobs with `Swatinem/rust-cache` and PR concurrency cancellation, plus a CI badge and required `main` branch status check documentation in `README.md` and `AGENTS.md`.
- Normalized diff model (`DiffSet`, `FileDiff`, `FileStatus`, `Hunk`, deterministic SHA-256 `HunkId`, `DiffLine`, `DiffLineKind`), byte-oriented unified diff parser, before/after content accessors, and `DiffSource` implementations (`WorkingTree`, `Staged`, `CommitRange`, `StdinPatch`) in `diffvet-core` with unit and temporary git repository integration tests.
- Expanded Rust engineering guidelines in `AGENTS.md` (MSRV 1.85 / Edition 2024 awareness, ownership/borrowing discipline, `#[expect(..., reason = "...")]` lint overrides, public API hygiene, and `--locked` CI checks) aligned with the Microsoft Pragmatic Rust Guidelines.
- Layered TOML configuration system in `diffvet-core` (`defaults < user < repo < CLI`) covering `[rules]`, `[mechanical]`, `[aidlc]`, `[output]`, `[ui]`, `[theme]`, and `[keybindings]` with XDG/HOME and git-bounded upward `.diffvet.toml` discovery, ANSI/256-color/hex color parsing, key chord and prefix-conflict validation, structured file/field error reporting, and `diffvet init [--force]` starter `.diffvet.toml` scaffolding in `diffvet-cli`.
- Modular Tree-sitter `LanguageSupport` trait, `LanguageRegistry`, `ParsedFile`, and enclosing-symbol lookup APIs (`enclosing_symbols`, `enclosing_function`, `enclosing_type`) in `diffvet-langs` with Cargo feature-gated language packs (`lang-csharp`, `lang-typescript`, `lang-rust`, `lang-go`, `lang-python`), standardized `.scm` semantic (`@catch_block`, `@test_fn`, `@assertion`, `@log_call`, `@visibility`, `@function_def`, `@suppression`) and symbol query packs, unit/integration tests, and contributor guide in `docs/ADDING_A_LANGUAGE.md`.
- Deterministic smell rule engine (`Rule`, `RuleCategory`, `Finding`, `AnalysisContext`, `RuleEngine`) with precompiled pure-Rust path glob suppression, config-driven severity overrides (`off`/`info`/`warn`/`error`), extensible declarative `HeuristicRegistry` (`LanguageHeuristics`, `LockfileSpec`, `CodePattern`, `CommentDirective`, `SyntaxHook`), and all 7 Tier 1 diff & repository smell rules (`sec.env-or-secret`, `deps.unexpected-lockfile`, `log.removed-logging`, `log.verbose-debug`, `lint.suppression-added`, `code.stub-or-sleep`, `test.skipped-or-disabled`) with actionable default remediation hints and positive/negative/extensibility/performance fixture tests in `diffvet-core`.
