# Adding a New Language Pack to `diffvet`

`diffvet` uses a modular Tree-sitter registry in [`crates/diffvet-langs`](../crates/diffvet-langs) so adding a new built-in language requires minimal Rust boilerplate and declarative `.scm` query files.

Built-in language packs are Cargo feature-gated (`lang-<id>`) and enabled by default. All Tier 2 AST smell rules, TUI context-expansion (`e`), and diff-pane syntax highlighting consume the standardized queries and APIs exposed by `diffvet-langs`.

---

## Architecture Overview

```text
crates/diffvet-langs/
├── Cargo.toml                  # Feature flags (`lang-*`) & optional grammar crates
├── queries/
│   └── <lang>/
│       ├── semantic.scm        # Standardized semantic captures
│       ├── symbols.scm         # Enclosing function & type scope captures
│       └── highlights.scm      # Syntax-highlighting captures for TUI rendering
├── src/
│   ├── analysis.rs             # ParsedFile, TextSpan, SemanticCapture, EnclosingSymbol
│   ├── ast.rs                  # Tier 2 AST extraction (tests, catches, visibility, metrics, fingerprints)
│   ├── diff.rs                 # Before/after AST equivalence (formatting-only & import-only classification)
│   ├── error.rs                # LangError (thiserror)
│   ├── highlight.rs            # HighlightSpan, LineHighlightSpan, span flattening & line slicing
│   ├── queries.rs              # CaptureKind, SymbolKind, HighlightKind, QueryPack
│   ├── registry.rs             # LanguageRegistry (precompiled query cache & path lookup)
│   ├── support.rs              # LanguageSupport trait, LanguageSemantics, VisibilityModel
│   └── packs/
│       ├── mod.rs              # Feature-gated built-in registration
│       └── <lang>.rs           # LanguageSupport implementation (~30 lines)
└── tests/
    └── language_packs.rs       # Positive/negative capture & enclosing-symbol tests
```

---

## Step-by-Step Guide

The example below walks through adding a hypothetical `ruby` language pack (`lang-ruby`).

### Step 1: Add the Tree-sitter Grammar Crate and Cargo Feature

1. Add the grammar crate to `[workspace.dependencies]` in the root [`Cargo.toml`](../Cargo.toml), choosing a version compatible with the workspace `tree-sitter` dependency and MSRV (`rust-version = "1.85"`):

   ```toml
   [workspace.dependencies]
   tree-sitter-ruby = "0.23"
   ```

2. Add the feature flag and optional dependency in [`crates/diffvet-langs/Cargo.toml`](../crates/diffvet-langs/Cargo.toml):

   ```toml
   [features]
   default = [
       "lang-csharp",
       "lang-typescript",
       "lang-rust",
       "lang-go",
       "lang-python",
       "lang-ruby",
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

Create `crates/diffvet-langs/queries/<lang>/semantic.scm`, `crates/diffvet-langs/queries/<lang>/symbols.scm`, and `crates/diffvet-langs/queries/<lang>/highlights.scm`.

#### 2a. `queries/<lang>/semantic.scm`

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

#### 2b. `queries/<lang>/symbols.scm`

Expose enclosing scope captures used by `ParsedFile::enclosing_symbols`, `enclosing_function`, and `enclosing_type` (and TUI on-demand context expansion `e`):

- `@symbol.function` — function, method, constructor, or named callable definition.
- `@symbol.type` — class, module, struct, record, interface, enum, trait, or `impl` block.
- `@symbol.name` — optional identifier/type name node within the same pattern.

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

#### 2c. `queries/<lang>/highlights.scm` (Optional, Recommended)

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

1. Create `crates/diffvet-langs/src/packs/<lang>.rs`:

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
               has_cfg_test_modules: false,
           }
       }
   }
   ```

   > **Automatic TUI syntax highlighting:** Attaching `.with_highlights(HIGHLIGHTS_QUERY)` to your `QueryPack` causes `LanguageRegistry` to precompile and validate the highlight query against every dialect and automatically unlocks theme-aware syntax highlighting for your language in `diffvet review` with zero changes to `diffvet-tui`.

   > **Tier 2 & mechanical classifier automatic wiring:** All five Tier 2 AST smell rules (`test.assertion-drop`, `err.swallowed-catch`, `api.visibility-widened`, `code.complexity-spike`, `code.duplicate-block`), public API lane detection, and formatting-only / import-only mechanical classifiers in `diffvet-core` consume `ParsedFile::analyze(...)` and `ParsedFile::classify_hunks_against(...)` driven strictly by your `.scm` queries and [`LanguageSemantics`](../crates/diffvet-langs/src/support.rs) (including `import_node_kinds`). Implementing `semantics(&self)` is optional (defaults cover standard modifier-based languages and common import node kinds) and unlocks Tier 2 rules and AST mechanical classifiers automatically with zero changes to `diffvet-core`.

   > **Multi-dialect grammars:** If a language ships separate grammars by extension (like TypeScript's `LANGUAGE_TYPESCRIPT` and `LANGUAGE_TSX`), override both `language_for_path(&self, path: &Path)` and `all_languages(&self)` so `LanguageRegistry` precompiles and validates the `.scm` queries against every dialect. See [`crates/diffvet-langs/src/packs/typescript.rs`](../crates/diffvet-langs/src/packs/typescript.rs) for a complete example.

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

---

### Step 4: Add Positive, Negative, and Enclosing-Symbol Tests

Add a feature-gated test module (`#[cfg(feature = "lang-<lang>")]`) in [`crates/diffvet-langs/tests/language_packs.rs`](../crates/diffvet-langs/tests/language_packs.rs) covering:

1. **Positive semantic captures:** A realistic code snippet exercising all 7 `CaptureKind` variants (`@catch_block`, `@test_fn`, `@assertion`, `@log_call`, `@visibility`, `@function_def`, `@suppression`), asserting exact capture counts and matched text.
2. **Negative cases:** Plain comments, non-test helper functions, ordinary method calls, and non-exported symbols must not produce false-positive captures.
3. **Enclosing-symbol lookups:** Verify `enclosing_symbols(line)` returns innermost-to-outermost spans (e.g., nested helper -> method -> class), `enclosing_function(line)` and `enclosing_type(line)` match accurately on start/interior/end lines, and lines outside any scope (plus line `0`) return empty results.
4. **Path / filename mapping:** Verify `registry.for_extension(...)` and `registry.for_path(...)` resolve to your pack's `id()`.
5. **Syntax highlighting:** Verify `registry.highlight_for_path(...)` produces accurate `HighlightKind` captures (`Keyword`, `String`, `Comment`, `Function`, `Type`, `Number`, `Operator`) across representative language constructs.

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
