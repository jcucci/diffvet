//! HCL / Terraform (`lang-hcl`) structured-data Tree-sitter language pack.

use tree_sitter::Language;

use crate::queries::QueryPack;
use crate::support::{LanguageSupport, LanguageTier};

const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/hcl/highlights.scm");
const SYMBOLS_QUERY: &str = include_str!("../../queries/hcl/symbols.scm");

/// Built-in Tree-sitter structured-data pack for HCL and Terraform (`.tf`, `.tfvars`, `.hcl`).
#[derive(Debug, Default, Clone, Copy)]
pub struct HclLanguage;

impl LanguageSupport for HclLanguage {
    fn id(&self) -> &'static str {
        "hcl"
    }

    fn display_name(&self) -> &'static str {
        "HCL / Terraform"
    }

    fn tier(&self) -> LanguageTier {
        LanguageTier::StructuredData
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["tf", "tfvars", "hcl"]
    }

    fn language(&self) -> Language {
        Language::new(tree_sitter_hcl::LANGUAGE)
    }

    fn queries(&self) -> QueryPack {
        QueryPack::structured_data(HIGHLIGHTS_QUERY).with_symbols(SYMBOLS_QUERY)
    }
}
