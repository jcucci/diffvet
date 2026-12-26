//! Curated review-focused starter presets for `diffvet init --analyzer <name>`.
//!
//! Each preset is tuned for high-signal human code review—prioritizing breaking public API
//! changes, cross-file caller impact, and hunk-scoped semantic hazards while muting noisy
//! style/unused-variable churn.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Curated Deep Analyzer sidecar starter presets supported by `diffvet init --analyzer <name>`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnalyzerPreset {
    /// `.NET` / C# Roslyn compiler & workspace sidecar (`diffvet-roslyn`).
    Roslyn,
    /// TypeScript / JavaScript compiler API sidecar (`diffvet-ts`).
    Ts,
    /// Rust semantic / Clippy sidecar (`diffvet-rust`).
    Rust,
    /// Python static type & signature impact sidecar (`diffvet-python`).
    Python,
    /// Go `go/packages` & static analyzer sidecar (`diffvet-go`).
    Go,
    /// Generic Language Server Protocol (LSP) sidecar bridge (`diffvet-lsp`).
    Lsp,
}

impl AnalyzerPreset {
    /// Complete ordered list of all curated analyzer presets.
    pub const ALL: &[Self] = &[
        Self::Roslyn,
        Self::Ts,
        Self::Rust,
        Self::Python,
        Self::Go,
        Self::Lsp,
    ];

    /// Canonical CLI identifier (`roslyn`, `ts`, `rust`, `python`, `go`, `lsp`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Roslyn => "roslyn",
            Self::Ts => "ts",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Go => "go",
            Self::Lsp => "lsp",
        }
    }

    /// Human-readable display name for documentation and CLI output.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Roslyn => ".NET / C# (Roslyn)",
            Self::Ts => "TypeScript / JavaScript",
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Lsp => "Generic LSP Bridge",
        }
    }

    /// Concise summary of the review signals emphasized by this preset.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Roslyn => {
                "Breaking public API & caller impact, nullability dereferences, semantic swallowed exceptions"
            }
            Self::Ts => {
                "Exported API contract breaks, strict null/undefined hazards, hunk-scoped type errors"
            }
            Self::Rust => {
                "Public API & trait breaks, newly introduced unsafe blocks, production unwrap hazards"
            }
            Self::Python => {
                "Public signature breaks, Optional/None attribute hazards, caller argument mismatches"
            }
            Self::Go => {
                "Exported API & interface breaks, unchecked errors, nil dereference & context cancel leaks"
            }
            Self::Lsp => {
                "Generic LSP bridge exposing hunk-scoped compiler errors, warnings, and API impact"
            }
        }
    }

    /// Conventional sidecar binary name expected on `PATH`.
    #[must_use]
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Roslyn => "diffvet-roslyn",
            Self::Ts => "diffvet-ts",
            Self::Rust => "diffvet-rust",
            Self::Python => "diffvet-python",
            Self::Go => "diffvet-go",
            Self::Lsp => "diffvet-lsp",
        }
    }

    /// Actionable installation / setup hint for this sidecar binary.
    #[must_use]
    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Roslyn => {
                "Install `diffvet-roslyn` via `dotnet tool install -g diffvet-roslyn` (or build from `analyzers/diffvet-roslyn/` / download a release archive) and ensure it is on `PATH`."
            }
            Self::Ts => {
                "Install `diffvet-ts` via `npm install -g @diffvet/analyzer-ts` (or place your TypeScript sidecar wrapper on `PATH`). See `docs/DEEP_ANALYZERS.md`."
            }
            Self::Rust => {
                "Install `diffvet-rust` via `cargo binstall diffvet-rust` or `cargo install --locked diffvet-rust` (or place your Rust sidecar wrapper on `PATH`). See `docs/DEEP_ANALYZERS.md`."
            }
            Self::Python => {
                "Install `diffvet-python` via `uv tool install diffvet-python` or `pipx install diffvet-python` (or point `command` at a `mypy`/`pyright` wrapper). See `docs/DEEP_ANALYZERS.md`."
            }
            Self::Go => {
                "Install `diffvet-go` via `go install github.com/jcucci/diffvet-go@latest` (or place your Go sidecar wrapper on `PATH`). See `docs/DEEP_ANALYZERS.md`."
            }
            Self::Lsp => {
                "Install `diffvet-lsp` (or configure `command` to point at your LSP-to-diffvet v1 bridge) and set `options.server_command` to your language server. See `docs/DEEP_ANALYZERS.md`."
            }
        }
    }

    /// Curated review-focused `[[analyzers]]` TOML snippet ready for `.diffvet.toml` or user config.
    #[must_use]
    pub const fn toml_snippet(self) -> &'static str {
        match self {
            Self::Roslyn => PRESET_ROSLYN,
            Self::Ts => PRESET_TS,
            Self::Rust => PRESET_RUST,
            Self::Python => PRESET_PYTHON,
            Self::Go => PRESET_GO,
            Self::Lsp => PRESET_LSP,
        }
    }
}

impl fmt::Display for AnalyzerPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AnalyzerPreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "roslyn" => Ok(Self::Roslyn),
            "ts" => Ok(Self::Ts),
            "rust" => Ok(Self::Rust),
            "python" => Ok(Self::Python),
            "go" => Ok(Self::Go),
            "lsp" => Ok(Self::Lsp),
            other => Err(format!(
                "unknown analyzer preset `{other}`; expected one of: roslyn, ts, rust, python, go, lsp"
            )),
        }
    }
}

/// Returns a tailored installation hint when `program` matches a known first-party sidecar name
/// (stripping directory prefixes and `.exe` suffixes).
#[must_use]
pub fn install_hint_for_command(program: &str) -> Option<&'static str> {
    let file_name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program);
    let normalized = file_name
        .strip_suffix(".exe")
        .or_else(|| file_name.strip_suffix(".EXE"))
        .unwrap_or(file_name);

    AnalyzerPreset::ALL
        .iter()
        .find(|preset| preset.binary_name().eq_ignore_ascii_case(normalized))
        .map(|preset| preset.install_hint())
}

const PRESET_ROSLYN: &str = r#"# Deep Analyzer preset: .NET / C# (Roslyn)
# Focuses on breaking public APIs, cross-project caller impact, nullability hazards, and
# semantic swallowed exceptions while keeping generated/build artifacts ignored.
[[analyzers]]
name = "roslyn"
command = ["diffvet-roslyn", "--stdio"]
extensions = ["cs"]
timeout_ms = 20000
ignore = ["**/obj/**", "**/bin/**", "**/*.g.cs", "**/*.Designer.cs"]
options = { configuration = "Debug", hunk_scoped = true, caller_impact = true }

[analyzers.rules]
"roslyn.api-breaking-change" = "error"
"roslyn.swallowed-exception" = "warn"
"roslyn.CS8602" = "error"
"roslyn.CS8603" = "warn"
"roslyn.unused-symbol" = "info"
"roslyn.CS0168" = "off"
"#;

const PRESET_TS: &str = r#"# Deep Analyzer preset: TypeScript / JavaScript
# Focuses on breaking exported signatures, caller impact, and hunk-scoped null/type hazards
# while muting noisy unused-local churn during iteration.
[[analyzers]]
name = "ts"
command = ["diffvet-ts", "--stdio"]
extensions = ["ts", "tsx", "mts", "cts", "js", "jsx"]
timeout_ms = 15000
ignore = ["**/dist/**", "**/build/**", "**/node_modules/**", "**/*.d.ts"]
options = { hunk_scoped = true, caller_impact = true, strict_null_checks = true }

[analyzers.rules]
"ts.api-breaking-change" = "error"
"ts.TS2322" = "error"
"ts.TS2532" = "error"
"ts.TS7006" = "warn"
"ts.TS6133" = "off"
"#;

const PRESET_RUST: &str = r#"# Deep Analyzer preset: Rust
# Focuses on breaking public item/trait signatures, caller impact, newly introduced `unsafe`,
# and production `.unwrap()` hazards (ignoring tests).
[[analyzers]]
name = "rust"
command = ["diffvet-rust", "--stdio"]
extensions = ["rs"]
timeout_ms = 25000
ignore = ["**/target/**"]
options = { hunk_scoped = true, caller_impact = true, check_clippy = true }

[analyzers.rules]
"rust.api-breaking-change" = "error"
"rust.unsafe-introduced" = "error"
"rust.unwrap-in-prod" = { severity = "warn", ignore = ["**/tests/**", "**/*_test.rs"] }
"rust.dead_code" = "info"
"#;

const PRESET_PYTHON: &str = r#"# Deep Analyzer preset: Python
# Focuses on breaking public function/class signatures, caller argument mismatches, and
# Optional/None attribute dereference hazards while muting missing third-party stub noise.
[[analyzers]]
name = "python"
command = ["diffvet-python", "--stdio"]
extensions = ["py", "pyi"]
timeout_ms = 15000
ignore = ["**/.venv/**", "**/__pycache__/**", "**/migrations/**"]
options = { hunk_scoped = true, caller_impact = true, strict_optional = true }

[analyzers.rules]
"python.api-breaking-change" = "error"
"python.union-attr" = "error"
"python.arg-type" = "error"
"python.return-value" = "warn"
"python.import-untyped" = "off"
"#;

const PRESET_GO: &str = r#"# Deep Analyzer preset: Go
# Focuses on breaking exported signatures/interfaces, unchecked error returns, nil pointer
# hazards, and leaked context cancellation functions.
[[analyzers]]
name = "go"
command = ["diffvet-go", "--stdio"]
extensions = ["go"]
timeout_ms = 15000
ignore = ["**/vendor/**", "**/*.pb.go", "**/*_mock.go"]
options = { hunk_scoped = true, caller_impact = true }

[analyzers.rules]
"go.api-breaking-change" = "error"
"go.errcheck" = "error"
"go.nilness" = "error"
"go.lostcancel" = "warn"
"go.unused" = "info"
"#;

const PRESET_LSP: &str = r#"# Deep Analyzer preset: Generic LSP Bridge
# Connects any Language Server Protocol server via a diffvet v1 stdio bridge; replace
# `extensions` and `options.server_command` with your target language server.
[[analyzers]]
name = "lsp"
command = ["diffvet-lsp", "--stdio"]
extensions = ["ts", "rs", "py", "go", "cs"]
timeout_ms = 15000
ignore = ["**/dist/**", "**/target/**", "**/vendor/**"]
options = { hunk_scoped = true, caller_impact = true, server_command = ["your-language-server", "--stdio"] }

[analyzers.rules]
"lsp.api-breaking-change" = "error"
"lsp.diagnostic-error" = "error"
"lsp.diagnostic-warning" = "warn"
"lsp.diagnostic-hint" = "off"
"#;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{AnalyzerPreset, install_hint_for_command};
    use crate::config::{Config, starter_repo_config_with_analyzers};

    #[test]
    fn every_preset_parses_cleanly_standalone_and_in_starter_config() {
        for &preset in AnalyzerPreset::ALL {
            let parsed_single =
                Config::from_toml_str(preset.toml_snippet(), Path::new(".diffvet.toml"))
                    .unwrap_or_else(|err| panic!("preset `{preset}` failed to parse: {err}"));
            assert_eq!(parsed_single.analyzers.len(), 1);
            assert_eq!(parsed_single.analyzers[0].name, preset.as_str());
            assert_eq!(
                parsed_single.analyzers[0]
                    .command
                    .first()
                    .map(String::as_str),
                Some(preset.binary_name())
            );
            assert_ne!(parsed_single.analyzers[0].extensions.len(), 0);
            assert_ne!(parsed_single.analyzers[0].rules.len(), 0);

            let starter = starter_repo_config_with_analyzers(&[preset]);
            let parsed_starter = Config::from_toml_str(&starter, Path::new(".diffvet.toml"))
                .unwrap_or_else(|err| panic!("starter with `{preset}` failed to parse: {err}"));
            assert_eq!(parsed_starter.analyzers.len(), 1);
            assert_eq!(parsed_starter.analyzers[0].name, preset.as_str());
        }
    }

    #[test]
    fn all_presets_combined_parse_cleanly_and_deduplicate() {
        let mut with_dups = AnalyzerPreset::ALL.to_vec();
        with_dups.push(AnalyzerPreset::Roslyn);
        with_dups.push(AnalyzerPreset::Ts);

        let combined = starter_repo_config_with_analyzers(&with_dups);
        let parsed = Config::from_toml_str(&combined, Path::new(".diffvet.toml"))
            .expect("combined starter config must parse cleanly");
        assert_eq!(parsed.analyzers.len(), AnalyzerPreset::ALL.len());
        let names: Vec<&str> = parsed.analyzers.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["roslyn", "ts", "rust", "python", "go", "lsp"]);
    }

    #[test]
    fn parses_preset_names_and_resolves_install_hints() {
        for &preset in AnalyzerPreset::ALL {
            assert_eq!(preset.as_str().parse::<AnalyzerPreset>(), Ok(preset));
            assert_eq!(
                install_hint_for_command(preset.binary_name()),
                Some(preset.install_hint())
            );
            assert_eq!(
                install_hint_for_command(&format!("/usr/local/bin/{}", preset.binary_name())),
                Some(preset.install_hint())
            );
            assert_eq!(
                install_hint_for_command(&format!("{}.exe", preset.binary_name())),
                Some(preset.install_hint())
            );
        }
        assert!("invalid".parse::<AnalyzerPreset>().is_err());
        assert_eq!(install_hint_for_command("custom-unknown-sidecar"), None);
    }
}
