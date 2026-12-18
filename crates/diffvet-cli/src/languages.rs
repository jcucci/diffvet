//! `diffvet languages` discovery command rendering (human-readable table and JSON).

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use diffvet_core::{Config, ConfigLoadOptions};
use diffvet_langs::LanguageRegistry;
use serde::Serialize;

use crate::cli::{LanguagesArgs, LanguagesFormat};
use crate::write_stdout_ignoring_broken_pipe;

/// Complete language & analyzer inventory rendered by `diffvet languages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanguagesInventory {
    /// Built-in Tree-sitter language packs compiled into this binary.
    pub packs: Vec<LanguagePackInfo>,
    /// Active `[languages.overrides]` glob-to-language-ID mappings.
    pub overrides: Vec<LanguageOverrideInfo>,
    /// Configured `[[analyzers]]` deep analyzer sidecars.
    pub analyzers: Vec<ConfiguredAnalyzerInfo>,
}

/// Metadata for a single compiled Tree-sitter language pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanguagePackInfo {
    /// Stable lowercase pack identifier (e.g., `"rust"`, `"python"`).
    pub id: String,
    /// Human-readable language display name.
    pub display_name: String,
    /// Capability tier (`"programming"` or `"structured-data"`).
    pub tier: String,
    /// Supported file extensions without leading dots.
    pub extensions: Vec<String>,
    /// Supported exact filenames.
    pub filenames: Vec<String>,
    /// Supported `#!` shebang interpreter names.
    pub shebangs: Vec<String>,
    /// Supported query capabilities.
    pub capabilities: LanguagePackCapabilities,
}

/// Query capabilities exposed by a Tree-sitter language pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LanguagePackCapabilities {
    /// Whether this pack participates in Tier 2 semantic smell analysis.
    pub semantic: bool,
    /// Whether this pack provides enclosing-symbol queries (`symbols.scm`).
    pub symbols: bool,
    /// Whether this pack provides TUI syntax-highlighting queries (`highlights.scm`).
    pub highlights: bool,
}

/// A single configured `[languages.overrides]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanguageOverrideInfo {
    /// Glob pattern matched against repository paths.
    pub glob: String,
    /// Target canonical language pack identifier.
    pub language: String,
}

/// Metadata for a configured `[[analyzers]]` deep analyzer sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfiguredAnalyzerInfo {
    /// Unique analyzer name.
    pub name: String,
    /// Command and arguments invoked for the sidecar.
    pub command: Vec<String>,
    /// File extensions routed to this analyzer.
    pub extensions: Vec<String>,
    /// Per-run wall-clock timeout in milliseconds.
    pub timeout_ms: u64,
    /// Whether the analyzer command is trusted to execute without `--trust-analyzers`.
    pub trusted: bool,
}

/// Executes `diffvet languages`, loading layered configuration and compiled Tree-sitter packs.
///
/// # Errors
///
/// Returns [`diffvet_core::Error`] if layered configuration fails to load or validate,
/// Tree-sitter query compilation fails, JSON serialization fails, or writing to stdout fails.
pub fn run_languages(
    args: &LanguagesArgs,
    start_dir: &Path,
    skip_user_config: bool,
) -> diffvet_core::Result<ExitCode> {
    let mut options = ConfigLoadOptions::for_dir(start_dir);
    options.skip_user_config = skip_user_config;
    let loaded = Config::load_with_options(&options)?;
    let registry = LanguageRegistry::shared_defaults()?;

    let inventory = build_inventory(registry, &loaded.config);
    let rendered = format_inventory(&inventory, args.format)?;
    write_stdout_ignoring_broken_pipe(rendered.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

/// Builds a deterministic [`LanguagesInventory`] from `registry` and `config`.
#[must_use]
pub fn build_inventory(registry: &LanguageRegistry, config: &Config) -> LanguagesInventory {
    let packs = registry
        .packs()
        .map(|pack| {
            let queries = pack.queries();
            let tier = pack.tier();
            LanguagePackInfo {
                id: pack.id().to_owned(),
                display_name: pack.display_name().to_owned(),
                tier: tier.as_str().to_owned(),
                extensions: pack.extensions().iter().map(|&s| s.to_owned()).collect(),
                filenames: pack.filenames().iter().map(|&s| s.to_owned()).collect(),
                shebangs: pack
                    .shebang_interpreters()
                    .iter()
                    .map(|&s| s.to_owned())
                    .collect(),
                capabilities: LanguagePackCapabilities {
                    semantic: tier.supports_semantic_analysis() && queries.semantic.is_some(),
                    symbols: queries.symbols.is_some(),
                    highlights: queries.highlights.is_some(),
                },
            }
        })
        .collect();

    let overrides = config
        .languages
        .overrides
        .iter()
        .map(|(glob, language)| LanguageOverrideInfo {
            glob: glob.clone(),
            language: language.clone(),
        })
        .collect();

    let analyzers = config
        .analyzers
        .iter()
        .map(|analyzer| ConfiguredAnalyzerInfo {
            name: analyzer.name.clone(),
            command: analyzer.command.clone(),
            extensions: analyzer.extensions.clone(),
            timeout_ms: analyzer.timeout_ms,
            trusted: analyzer.trusted,
        })
        .collect();

    LanguagesInventory {
        packs,
        overrides,
        analyzers,
    }
}

/// Renders `inventory` in either human-readable table or JSON format.
///
/// # Errors
///
/// Returns [`diffvet_core::Error::Io`] if JSON serialization fails.
pub fn format_inventory(
    inventory: &LanguagesInventory,
    format: LanguagesFormat,
) -> diffvet_core::Result<String> {
    match format {
        LanguagesFormat::Human => Ok(format_human(inventory)),
        LanguagesFormat::Json => {
            let mut json = serde_json::to_string_pretty(inventory)
                .map_err(|err| diffvet_core::Error::Io(std::io::Error::other(err.to_string())))?;
            json.push('\n');
            Ok(json)
        }
    }
}

fn format_human(inventory: &LanguagesInventory) -> String {
    let mut out = String::new();
    write_packs_section(&mut out, &inventory.packs);
    let _ = writeln!(out);
    write_overrides_section(&mut out, &inventory.overrides);
    let _ = writeln!(out);
    write_analyzers_section(&mut out, &inventory.analyzers);
    out
}

fn write_packs_section(out: &mut String, packs: &[LanguagePackInfo]) {
    let _ = writeln!(
        out,
        "Built-in Tree-sitter language packs ({}):",
        packs.len()
    );
    if packs.is_empty() {
        let _ = writeln!(out, "  (none compiled)");
        return;
    }

    let rows: Vec<[String; 5]> = packs
        .iter()
        .map(|pack| {
            let exts = if pack.extensions.is_empty() {
                "-".to_owned()
            } else {
                pack.extensions
                    .iter()
                    .map(|ext| format!(".{ext}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            [
                pack.id.clone(),
                pack.tier.clone(),
                exts,
                join_or_dash(&pack.filenames),
                join_or_dash(&pack.shebangs),
            ]
        })
        .collect();

    let headers = ["ID", "TIER", "EXTENSIONS", "FILENAMES", "SHEBANGS"];
    let mut widths = headers.map(str::len);
    for row in &rows {
        for (idx, cell) in row.iter().enumerate() {
            widths[idx] = widths[idx].max(cell.len());
        }
    }

    let _ = writeln!(
        out,
        "  {:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
    );
    for row in &rows {
        let _ = writeln!(
            out,
            "  {:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
        );
    }
}

fn write_overrides_section(out: &mut String, overrides: &[LanguageOverrideInfo]) {
    let _ = writeln!(
        out,
        "Configured glob overrides ([languages.overrides], {}):",
        overrides.len()
    );
    if overrides.is_empty() {
        let _ = writeln!(out, "  (none)");
        return;
    }

    let glob_width = overrides
        .iter()
        .map(|entry| entry.glob.len())
        .max()
        .unwrap_or(0);
    for entry in overrides {
        let _ = writeln!(
            out,
            "  {:<width$}  -> {}",
            entry.glob,
            entry.language,
            width = glob_width
        );
    }
}

fn write_analyzers_section(out: &mut String, analyzers: &[ConfiguredAnalyzerInfo]) {
    let _ = writeln!(
        out,
        "Configured deep analyzers ([[analyzers]], {}):",
        analyzers.len()
    );
    if analyzers.is_empty() {
        let _ = writeln!(out, "  (none)");
        return;
    }

    let name_width = analyzers.iter().map(|a| a.name.len()).max().unwrap_or(0);
    for analyzer in analyzers {
        let exts = if analyzer.extensions.is_empty() {
            "*".to_owned()
        } else {
            analyzer
                .extensions
                .iter()
                .map(|ext| format!(".{ext}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let trusted = if analyzer.trusted { "yes" } else { "no" };
        let cmd = analyzer.command.join(" ");
        let _ = writeln!(
            out,
            "  {:<width$}  extensions={exts}  timeout={}ms  trusted={trusted}  command={cmd}",
            analyzer.name,
            analyzer.timeout_ms,
            width = name_width
        );
    }
}

fn join_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use diffvet_core::Config;
    use diffvet_langs::LanguageRegistry;

    use super::{build_inventory, format_inventory};
    use crate::cli::LanguagesFormat;

    #[test]
    fn builds_and_formats_human_and_json_inventories() {
        let toml = r#"
[languages.overrides]
"*.csx" = "csharp"
"scripts/*" = "python"

[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
timeout_ms = 15000
"#;
        let config = Config::from_toml_str(toml, Path::new(".diffvet.toml")).unwrap();
        let registry = LanguageRegistry::shared_defaults().unwrap();
        let inventory = build_inventory(registry, &config);

        assert_eq!(inventory.packs.len(), registry.len());
        assert_eq!(inventory.overrides.len(), 2);
        assert_eq!(inventory.analyzers.len(), 1);

        let human = format_inventory(&inventory, LanguagesFormat::Human).unwrap();
        assert!(human.contains("Built-in Tree-sitter language packs"));
        assert!(human.contains("python"));
        assert!(human.contains("programming"));
        assert!(human.contains("python3"));
        assert!(human.contains("*.csx"));
        assert!(human.contains("-> csharp"));
        assert!(human.contains("roslyn"));
        assert!(human.contains("diffvet-roslyn --stdio"));

        let json_str = format_inventory(&inventory, LanguagesFormat::Json).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert!(parsed["packs"].is_array());
        assert_eq!(parsed["overrides"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["analyzers"][0]["name"], "roslyn");
    }
}
