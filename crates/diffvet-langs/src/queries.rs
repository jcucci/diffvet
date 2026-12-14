//! Standardized Tree-sitter query pack descriptors and capture vocabulary.

use std::fmt;

/// Standardized semantic capture kinds exposed by every language pack's `semantic.scm` query.
///
/// Downstream Tier 2 smell rules operate on these language-agnostic captures rather than
/// branching on grammar-specific AST node names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CaptureKind {
    /// Exception or error catch/rescue block (`@catch_block`).
    CatchBlock,
    /// Test function, method, or test-case declaration (`@test_fn`).
    TestFn,
    /// Assertion call, expression, or macro (`@assertion`).
    Assertion,
    /// Structured logger or debug print invocation (`@log_call`).
    LogCall,
    /// Visibility or export modifier (`@visibility`).
    Visibility,
    /// Function, method, or callable definition (`@function_def`).
    FunctionDef,
    /// Compiler, linter, or type-checker suppression directive (`@suppression`).
    Suppression,
}

impl CaptureKind {
    /// All standardized semantic capture kinds in canonical order.
    pub const ALL: [Self; 7] = [
        Self::CatchBlock,
        Self::TestFn,
        Self::Assertion,
        Self::LogCall,
        Self::Visibility,
        Self::FunctionDef,
        Self::Suppression,
    ];

    /// Returns the Tree-sitter capture name without the leading `@`.
    #[must_use]
    pub const fn capture_name(self) -> &'static str {
        match self {
            Self::CatchBlock => "catch_block",
            Self::TestFn => "test_fn",
            Self::Assertion => "assertion",
            Self::LogCall => "log_call",
            Self::Visibility => "visibility",
            Self::FunctionDef => "function_def",
            Self::Suppression => "suppression",
        }
    }

    /// Resolves a Tree-sitter capture name (with or without a leading `@`) into a [`CaptureKind`].
    ///
    /// Helper captures prefixed with `_` (such as `@_callee`) return `None`.
    #[must_use]
    pub fn from_capture_name(name: &str) -> Option<Self> {
        let normalized = name.strip_prefix('@').unwrap_or(name);
        match normalized {
            "catch_block" => Some(Self::CatchBlock),
            "test_fn" => Some(Self::TestFn),
            "assertion" => Some(Self::Assertion),
            "log_call" => Some(Self::LogCall),
            "visibility" => Some(Self::Visibility),
            "function_def" => Some(Self::FunctionDef),
            "suppression" => Some(Self::Suppression),
            _ => None,
        }
    }
}

impl fmt::Display for CaptureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{}", self.capture_name())
    }
}

/// Kind of enclosing symbol returned by scope-inspection helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SymbolKind {
    /// Function, method, constructor, or named callable.
    Function,
    /// Class, struct, record, interface, enum, trait, or implementation block.
    Type,
}

/// Declarative Tree-sitter `.scm` query sources bundled with a language pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryPack {
    /// Query source producing standardized semantic captures (`@catch_block`, `@test_fn`,
    /// `@assertion`, `@log_call`, `@visibility`, `@function_def`, `@suppression`).
    pub semantic: &'static str,
    /// Query source producing enclosing symbol captures (`@symbol.function`, `@symbol.type`,
    /// and optional `@symbol.name`).
    pub symbols: &'static str,
    /// Optional syntax-highlighting query source for TUI rendering.
    pub highlights: Option<&'static str>,
}

impl QueryPack {
    /// Creates a new [`QueryPack`] with required `semantic` and `symbols` query sources.
    #[must_use]
    pub const fn new(semantic: &'static str, symbols: &'static str) -> Self {
        Self {
            semantic,
            symbols,
            highlights: None,
        }
    }

    /// Attaches an optional syntax-highlighting `.scm` query source.
    #[must_use]
    pub const fn with_highlights(mut self, highlights: &'static str) -> Self {
        self.highlights = Some(highlights);
        self
    }
}
