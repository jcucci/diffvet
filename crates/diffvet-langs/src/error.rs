//! Structured error types for `diffvet-langs`.

/// Structured error type for Tree-sitter language registry and query operations.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum LangError {
    /// Attempted to register a language pack whose identifier is already registered.
    #[error("language pack `{id}` is already registered")]
    DuplicateLanguageId {
        /// Duplicate canonical language pack identifier.
        id: &'static str,
    },

    /// Failed to configure a Tree-sitter parser with a language grammar.
    #[error("failed to load Tree-sitter grammar for `{language_id}`: {message}")]
    GrammarLoad {
        /// Identifier of the language pack whose grammar failed to load.
        language_id: &'static str,
        /// Underlying Tree-sitter error message.
        message: String,
    },

    /// Tree-sitter failed to produce a syntax tree for the input source.
    #[error("failed to parse source with `{language_id}` grammar")]
    ParseFailed {
        /// Identifier of the language pack used for parsing.
        language_id: &'static str,
    },

    /// A declarative `.scm` query failed to compile against a Tree-sitter grammar.
    #[error("failed to compile `{query_name}` query for `{language_id}`: {message}")]
    QueryCompile {
        /// Identifier of the language pack owning the query.
        language_id: &'static str,
        /// Logical name of the query (e.g., `"semantic"`, `"symbols"`).
        query_name: &'static str,
        /// Underlying Tree-sitter query syntax/validation error message.
        message: String,
    },

    /// A [`crate::LanguageTier::Programming`] pack omitted a required `.scm` query.
    #[error("programming language pack `{language_id}` is missing required `{query_name}` query")]
    MissingQuery {
        /// Identifier of the language pack missing the query.
        language_id: &'static str,
        /// Logical name of the missing query (e.g., `"semantic"`, `"symbols"`).
        query_name: &'static str,
    },

    /// No registered language pack matched the requested identifier.
    #[error("unsupported language `{identifier}`")]
    UnsupportedLanguage {
        /// Unmatched language identifier or path label.
        identifier: String,
    },
}

/// Convenience result alias using [`LangError`].
pub type Result<T> = std::result::Result<T, LangError>;
