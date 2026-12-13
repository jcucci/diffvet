//! Modular Tree-sitter language support registry and query packs for `diffvet`.
//!
//! Language packs are gated behind Cargo features (`lang-csharp`, `lang-typescript`,
//! `lang-rust`, `lang-go`, `lang-python`) and enabled by default.

/// Returns the names of built-in language packs enabled at compile time.
#[must_use]
pub fn enabled_language_packs() -> Vec<&'static str> {
    vec![
        #[cfg(feature = "lang-csharp")]
        "csharp",
        #[cfg(feature = "lang-typescript")]
        "typescript",
        #[cfg(feature = "lang-rust")]
        "rust",
        #[cfg(feature = "lang-go")]
        "go",
        #[cfg(feature = "lang-python")]
        "python",
    ]
}

/// Verifies the language registry is initialized and returns the count of active packs.
///
/// # Errors
///
/// Currently infallible during workspace scaffolding; returns [`diffvet_core::Error`]
/// once Tree-sitter grammar and query validation is implemented.
pub fn registered_pack_count() -> diffvet_core::Result<usize> {
    Ok(enabled_language_packs().len())
}

#[cfg(test)]
mod tests {
    use super::{enabled_language_packs, registered_pack_count};

    #[test]
    fn reports_enabled_language_packs() {
        let packs = enabled_language_packs();
        assert_eq!(registered_pack_count().unwrap(), packs.len());

        #[cfg(feature = "lang-rust")]
        assert!(packs.contains(&"rust"));
    }
}
