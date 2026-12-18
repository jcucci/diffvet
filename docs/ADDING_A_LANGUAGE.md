# Adding a New Language Pack to `diffvet`

`diffvet` uses a modular Tree-sitter registry in [`crates/diffvet-langs`](../crates/diffvet-langs) so adding a new built-in language requires minimal Rust boilerplate and declarative `.scm` query files.

Built-in language packs are Cargo feature-gated (`lang-<id>`) and enabled by default. All Tier 2 AST smell rules, AST formatting/import-only mechanical classifiers, TUI context expansion (`e`), diff-pane syntax highlighting, and the `diffvet languages` discovery command consume the standardized metadata and queries exposed by `diffvet-langs`.

---

## Choosing a `LanguageTier`

Every language pack declares a [`LanguageTier`](../crates/diffvet-langs/src/support.rs):

| Tier | Best For | Required Queries | Optional Queries | Capabilities Unlocked |
| :--- | :--- | :--- | :--- | :--- |
| `LanguageTier::Programming` *(default)* | General-purpose programming languages (C#, TypeScript/JS, Rust, Go, Python, Ruby, Java, etc.) | `semantic.scm`, `symbols.scm` | `highlights.scm` *(recommended)* | Tier 2 AST smell rules, AST formatting & import-only classifiers, enclosing-symbol context expansion (`e`), syntax highlighting |
| `LanguageTier::StructuredData` | Configuration, markup, query, and data formats (JSON, YAML, TOML, SQL, Dockerfile, Markdown, etc.) | *(none)* | `highlights.scm` *(recommended)*, `symbols.scm` | Syntax highlighting, optional section/key symbol expansion (`e`), and AST formatting-only equivalence without boilerplate empty `semantic.scm` files or Tier 2 semantic smell false positives |

`LanguageRegistry::register` validates tier requirements at registration time:
- `LanguageTier::Programming` packs must provide both `semantic` and `symbols` queries (otherwise registration returns `LangError::MissingQuery`).
- `LanguageTier::StructuredData` packs compile and register cleanly with `QueryPack::structured_data(HIGHLIGHTS_QUERY)` (optionally chained with `.with_symbols(SYMBOLS_QUERY)`) or `QueryPack::empty()`. Their default `LanguageSemantics` automatically omits programming-language import/catch/visibility semantics, and `ParsedFile::analyze` skips Tier 2 smell extraction while keeping AST formatting equivalence and highlighting active.

---

## Language Detection Precedence

When resolving a file in `diffvet check` or `diffvet review`, `diffvet` checks in order:

1. **Layered `[languages.overrides]` glob mappings** from `~/.config/diffvet/config.toml` and `.diffvet.toml` (most specific glob wins; unknown IDs fail at config-load time with typo suggestions).
2. **Exact filenames** declared by `LanguageSupport::filenames(&self)` (e.g., `Makefile`, `Dockerfile`, `Gemfile`).
3. **Case-insensitive file extensions** declared by `LanguageSupport::extensions(&self)`.
4. **Shebang interpreters** declared by `LanguageSupport::shebang_interpreters(&self)` (handles direct paths like `#!/usr/bin/python3`, versioned interpreters like `python3.12`, and `env` trampolines like `#!/usr/bin/env -S NODE_ENV=prod node`).
5. **First-line / content sniffing** via `LanguageSupport::matches_content(&self, first_line, content)` (for formats recognized by magic headers such as `<?xml` or `<!DOCTYPE html>`).

Users can inspect all compiled packs, tiers, extensions, filenames, shebangs, active glob overrides, and configured deep analyzers at any time with:

```bash
diffvet languages
diffvet languages --format json
```

---

## Architecture Overview

```text
crates/diffvet-langs/
├── Cargo.toml                  # Feature flags (`lang-*`) & optional grammar crates
├── queries/
│   └── <lang>/
│       ├── semantic.scm        # Standardized semantic captures (Programming tier)
│       ├── symbols.scm         # Enclosing function/type/section scopes
│       └── highlights.scm      # Syntax-highlighting captures for TUI rendering
├── src/
│   ├── analysis.rs             # ParsedFile, TextSpan, SemanticCapture, EnclosingSymbol
│   ├── ast.rs                  # Tier 2 AST extraction (tests, catches, visibility, metrics, fingerprints)
│   ├── diff.rs                 # Before/after AST equivalence (formatting-only & import-only classification)
│   ├── error.rs                # LangError (thiserror)
│   ├── highlight.rs            # HighlightSpan, LineHighlightSpan, span flattening & line slicing
│   ├── queries.rs              # CaptureKind, SymbolKind, HighlightKind, QueryPack
│   ├── registry.rs             # LanguageRegistry (precompiled query cache, path & shebang/content lookup)
│   ├── support.rs              # LanguageSupport trait, LanguageTier, LanguageSemantics, VisibilityModel
│   └── packs/
│       ├── mod.rs              # Feature-gated built-in registration
│       └── <lang>.rs           # LanguageSupport implementation (~30–60 lines)
└── tests/
    ├── common/mod.rs           # Shared Programming & StructuredData conformance helpers & macros
    ├── conformance.rs          # Shared conformance & shebang/tier integration tests
    └── language_packs.rs       # Detailed positive/negative capture & enclosing-symbol tests
```

---

## Step-by-Step Guide

### Step 1: Add the Tree-sitter Grammar Crate and Cargo Feature

1. Add the grammar crate to `[workspace.dependencies]` in the root [`Cargo.toml`](../Cargo.toml), choosing a version compatible with the workspace `tree-sitter` dependency and MSRV (`rust-version = "1.85"`):

   ```toml
   [workspace.dependencies]
   tree-sitter-ruby = "0.23"
   ```

2. Add the feature flag and optional dependency in [`crates/diffvet-langs/Cargo.toml`](../crates/diffvet-langs/Cargo.toml) (add it to `default`, or to an existing convenience bundle such as `lang-data`, `lang-infra`, or `lang-extra` when appropriate).

   > **Feature bundles & binary-size ergonomics:** `diffvet-langs` groups optional grammar packs into three named bundles enabled in `default` (and `--all-features`): `lang-data` (JSON, YAML, TOML, SQL, HTML, CSS), `lang-infra` (HCL, Bash), and `lang-extra` (Wave 2 polyglot packs: F#, Scala, Elixir, Dart, Zig, Lua). Every individual `lang-<id>` feature remains independently selectable so downstream embedders or source builds can trim binary size with `--no-default-features --features lang-rust,lang-typescript` (or omit `lang-extra` when those ecosystems are unneeded):

   ```toml
   [features]
   default = [
       "lang-csharp",
       "lang-typescript",
       "lang-rust",
       "lang-go",
       "lang-python",
       "lang-java",
       "lang-kotlin",
       "lang-cpp",
       "lang-ruby",
       "lang-php",
       "lang-swift",
       "lang-data",
       "lang-infra",
       "lang-extra",
   ]
   lang-extra = [
       "lang-fsharp",
       "lang-scala",
       "lang-elixir",
       "lang-dart",
       "lang-zig",
       "lang-lua",
   ]
   lang-ruby = ["dep:tree-sitter-ruby"]

   [dependencies]
   tree-sitter-ruby = { workspace = true, optional = true }
   ```

3. Update `Cargo.lock` (CI runs with `--locked`):

   ```bash
   cargo fetch
   ```

---

### Step 2: Author Declarative `.scm` Queries

- For a **`Programming`** pack, create `queries/<lang>/semantic.scm`, `queries/<lang>/symbols.scm`, and `queries/<lang>/highlights.scm`.
- For a **`StructuredData`** pack, create `queries/<lang>/highlights.scm` and optionally `queries/<lang>/symbols.scm` (no `semantic.scm` needed).

#### 2a. `queries/<lang>/semantic.scm` (`Programming` tier only)

Expose the 7 standardized captures defined in [`CaptureKind`](../crates/diffvet-langs/src/queries.rs):

| Capture | Meaning | Used By |
| :--- | :--- | :--- |
| `@catch_block` | Exception/error catch, rescue, or `err != nil` handler block | `err.swallowed-catch` |
| `@test_fn` | Test function, method, or individual test-case declaration | `test.assertion-drop`, `test.skipped-or-disabled` |
| `@assertion` | Assertion statement, call, or macro | `test.assertion-drop` |
| `@log_call` | Structured logger or debug print invocation | `log.removed-logging`, `log.verbose-debug` |
| `@visibility` | Access modifier, export keyword, or exported symbol indicator | `api.visibility-widened` |
| `@function_def` | Function, method, constructor, or callable definition | `code.complexity-spike`, `code.duplicate-block` |
| `@suppression` | Compiler, linter, or type-checker suppression directive | `lint.suppression-added` |

**Query authoring tips:**
- Prefix internal predicate-only captures with `_` (for example, `@_callee`). `ParsedFile::semantic_captures` ignores any capture name not in `CaptureKind`.
- Always wrap single-node predicates inside outer parentheses so Tree-sitter attaches the predicate to the pattern:
  ```scheme
  ; Correct: predicate is bound to the comment pattern
  ((comment) @suppression
    (#match? @suppression "(?i)#\\s*rubocop:disable"))

  ; Incorrect: top-level predicate is not attached to the node
  (comment) @suppression
  (#match? @suppression "(?i)#\\s*rubocop:disable")
  ```
- Keep queries high-signal: avoid matching normal comments as `@suppression`, test suite wrappers like `describe(...)` as `@test_fn`, or non-error nil checks as `@catch_block`.

#### 2b. `queries/<lang>/symbols.scm` (Required for `Programming`, Optional for `StructuredData`)

Expose enclosing scope captures used by `ParsedFile::enclosing_symbols`, `enclosing_function`, and `enclosing_type` (and TUI on-demand context expansion `e`):

- `@symbol.function` — function, method, constructor, or named callable definition.
- `@symbol.type` — class, module, struct, record, interface, enum, trait, `impl` block, or top-level structured section/table/block.
- `@symbol.name` — optional identifier/type/section name node within the same pattern.

Example (`queries/ruby/symbols.scm`):

```scheme
(method
  name: (identifier) @symbol.name) @symbol.function

(singleton_method
  name: (identifier) @symbol.name) @symbol.function

(class
  name: (_) @symbol.name) @symbol.type

(module
  name: (_) @symbol.name) @symbol.type
```

#### 2c. `queries/<lang>/highlights.scm` (Recommended for both tiers)

Expose standard Tree-sitter syntax-highlighting captures mapped by [`HighlightKind`](../crates/diffvet-langs/src/queries.rs) onto `diffvet`'s `[theme]` syntax tokens:

| Capture (and dotted sub-scopes) | `HighlightKind` | `[theme]` Token |
| :--- | :--- | :--- |
| `@keyword`, `@keyword.*`, `@attribute`, `@label` | `HighlightKind::Keyword` | `syntax_keyword` |
| `@string`, `@string.*`, `@character`, `@escape` | `HighlightKind::String` | `syntax_string` |
| `@comment`, `@comment.*` | `HighlightKind::Comment` | `syntax_comment` |
| `@function`, `@function.*`, `@method` | `HighlightKind::Function` | `syntax_function` |
| `@type`, `@type.*`, `@constructor`, `@module`, `@tag` | `HighlightKind::Type` | `syntax_type` |
| `@number`, `@float`, `@boolean`, `@constant.*` | `HighlightKind::Number` | `syntax_number` |
| `@operator`, `@operator.*` | `HighlightKind::Operator` | `syntax_operator` |

Unmapped captures (such as `@variable`, `@property`, `@punctuation.bracket`, or `@_helper`) are ignored cleanly and fall back to the default diff foreground. Narrower child captures override wider ancestor captures, and for identical spans later patterns take precedence over earlier patterns. Multi-dialect packs must ensure `highlights.scm` compiles against every grammar returned by `all_languages()`.

---

### Step 3: Implement `LanguageSupport` and Register the Pack

#### Example A: `LanguageTier::Programming` Pack (Ruby)

Create `crates/diffvet-langs/src/packs/ruby.rs`:

```rust
//! Ruby (`lang-ruby`) Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSemantics, LanguageSupport, VisibilityLevel, VisibilityModel};

const SEMANTIC_QUERY: &str = include_str!("../../queries/ruby/semantic.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/ruby/symbols.scm");
const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/ruby/highlights.scm");

/// Built-in Tree-sitter language pack for Ruby (`.rb`, `Gemfile`, `Rakefile`).
#[derive(Debug, Default, Clone, Copy)]
pub struct RubyLanguage;

impl LanguageSupport for RubyLanguage {
    fn id(&self) -> &'static str {
        "ruby"
    }

    fn display_name(&self) -> &'static str {
        "Ruby"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rb", "rake"]
    }

    fn filenames(&self) -> &'static [&'static str] {
        &["Gemfile", "Rakefile"]
    }

    fn shebang_interpreters(&self) -> &'static [&'static str] {
        &["ruby"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_ruby::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::new(SEMANTIC_QUERY, SYMBOLS_QUERY).with_highlights(HIGHLIGHTS_QUERY)
    }

    fn semantics(&self) -> LanguageSemantics {
        LanguageSemantics {
            visibility_model: VisibilityModel::ModifierBased {
                default_top_level: VisibilityLevel::Public,
                default_member: VisibilityLevel::Public,
            },
            broad_catch_types: &["StandardError", "Exception"],
            noop_statement_kinds: &["empty_statement"],
            import_node_kinds: &[],
            ..LanguageSemantics::default()
        }
    }
}
```

#### Example B: `LanguageTier::StructuredData` Pack (TOML / JSON / YAML / HCL / SQL / HTML / CSS)

Built-in structured-data packs live under `crates/diffvet-langs/src/packs/` (for example, [`crates/diffvet-langs/src/packs/toml.rs`](../crates/diffvet-langs/src/packs/toml.rs)):

```rust
//! TOML (`lang-toml`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/toml/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/toml/symbols.scm");

/// Built-in Tree-sitter structured-data pack for TOML (`.toml`).
#[derive(Debug, Default, Clone, Copy)]
pub struct TomlLanguage;

impl LanguageSupport for TomlLanguage {
    fn id(&self) -> &'static str {
        "toml"
    }

    fn display_name(&self) -> &'static str {
        "TOML"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["toml"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_toml_ng::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        // Omit `.with_symbols(...)` if the format has no meaningful enclosing scopes.
        QueryPack::structured_data(HIGHLIGHTS_QUERY).with_symbols(SYMBOLS_QUERY)
    }
}
```

> **Automatic TUI syntax highlighting:** Attaching highlights via `.with_highlights(HIGHLIGHTS_QUERY)` or `QueryPack::structured_data(HIGHLIGHTS_QUERY)` causes `LanguageRegistry` to precompile and validate the highlight query against every dialect and automatically unlocks theme-aware syntax highlighting in `diffvet review` with zero changes to `diffvet-tui`.

> **Tier 2 & mechanical classifier automatic wiring:** For `Programming` packs, all five Tier 2 AST smell rules (`test.assertion-drop`, `err.swallowed-catch`, `api.visibility-widened`, `code.complexity-spike`, `code.duplicate-block`), public API lane detection, and formatting-only / import-only mechanical classifiers in `diffvet-core` consume `ParsedFile::analyze(...)` and `ParsedFile::classify_hunks_against(...)` automatically. For `StructuredData` packs, formatting-only AST equivalence runs automatically while Tier 2 semantic smell extraction is skipped cleanly.

> **Multi-dialect grammars:** If a language ships separate grammars by extension (like TypeScript's `LANGUAGE_TYPESCRIPT` and `LANGUAGE_TSX`, or C/C++'s `tree-sitter-cpp` and `tree-sitter-c`), override both `language_for_path(&self, path: &Path)` and `all_languages(&self)` so `LanguageRegistry` precompiles and validates the `.scm` queries against every dialect. When secondary dialects have a narrower node vocabulary than the primary dialect (like C vs C++), attach per-dialect overrides via `QueryPack::with_dialect_overrides`. See [`crates/diffvet-langs/src/packs/typescript.rs`](../crates/diffvet-langs/src/packs/typescript.rs) and [`crates/diffvet-langs/src/packs/cpp.rs`](../crates/diffvet-langs/src/packs/cpp.rs) for complete examples.

2. Wire the module and registration in [`crates/diffvet-langs/src/packs/mod.rs`](../crates/diffvet-langs/src/packs/mod.rs):

   ```rust
   #[cfg(feature = "lang-ruby")]
   pub mod ruby;
   ```

   Inside `builtin_packs()`:

   ```rust
   #[cfg(feature = "lang-ruby")]
   Box::new(ruby::RubyLanguage),
   ```

3. Add the feature-gated pack name to `enabled_language_packs()` in [`crates/diffvet-langs/src/lib.rs`](../crates/diffvet-langs/src/lib.rs):

   ```rust
   #[cfg(feature = "lang-ruby")]
   "ruby",
   ```

   Because `[languages.overrides]` validation and `diffvet languages` read directly from `enabled_language_packs()` and `LanguageRegistry::packs()`, registering the pack automatically makes its ID valid in `.diffvet.toml` and visible in `diffvet languages`.

---

### Step 4: Add Conformance and Positive/Negative Tests

1. **Wire the shared conformance test macro** in [`crates/diffvet-langs/tests/conformance.rs`](../crates/diffvet-langs/tests/conformance.rs) using [`crates/diffvet-langs/tests/common/mod.rs`](../crates/diffvet-langs/tests/common/mod.rs):

   - For `Programming` packs, invoke `programming_pack_conformance_test!` with a `ProgrammingPackConformance` spec. It automatically validates pack metadata, tier, extension/filename/shebang routing, clean parsing, expected semantic captures, enclosing symbols, non-overlapping UTF-8 highlight spans, and AST formatting-only vs semantic change classification.
   - For `StructuredData` packs, invoke `structured_data_pack_conformance_test!` with a `StructuredDataPackConformance` spec. It validates clean registration without `semantic.scm`, empty Tier 2 semantic analysis, routing, highlights, optional symbols, and AST formatting-only vs semantic change classification.

2. **Add detailed positive and negative tests** (`#[cfg(feature = "lang-<lang>")]`) in [`crates/diffvet-langs/tests/language_packs.rs`](../crates/diffvet-langs/tests/language_packs.rs) covering:

   - **Positive semantic captures** (`Programming` tier): A realistic code snippet exercising all 7 `CaptureKind` variants (`@catch_block`, `@test_fn`, `@assertion`, `@log_call`, `@visibility`, `@function_def`, `@suppression`), asserting exact capture counts and matched text.
   - **Negative cases:** Plain comments, non-test helper functions, ordinary method calls, and non-exported symbols must not produce false-positive captures.
   - **Enclosing-symbol lookups:** Verify `enclosing_symbols(line)` returns innermost-to-outermost spans, `enclosing_function(line)` / `enclosing_type(line)` match accurately on start/interior/end lines, and line `0` returns empty results.
   - **Shebang / content sniffing:** Verify extensionless scripts resolve cleanly while explicit file extensions still take precedence over shebangs.
   - **Syntax highlighting:** Verify `registry.highlight_for_path(...)` produces accurate `HighlightKind` captures across representative constructs.

---

## Step 5: Verify Locally

Run all workspace quality gates plus standalone feature compilation for your new pack before opening a PR:

```bash
# Formatting & strict workspace lints
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings

# Full workspace tests
cargo test --locked --workspace --all-features

# Standalone feature gate check (must compile and pass with zero warnings)
cargo clippy --locked -p diffvet-langs --all-targets --no-default-features --features lang-<lang> -- -D warnings
cargo test --locked -p diffvet-langs --no-default-features --features lang-<lang>

# Zero-language feature build check
cargo test --locked -p diffvet-langs --no-default-features
```

Remember to also add a concise entry under `## [Unreleased]` in [`CHANGELOG.md`](../CHANGELOG.md).
