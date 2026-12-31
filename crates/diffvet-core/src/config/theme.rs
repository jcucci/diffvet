//! `[theme]` configuration supporting built-in presets and per-token color overrides.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use super::error::{ConfigError, ConfigSource};

/// Built-in terminal theme presets from `PRD.md` section 4.1.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreset {
    /// Inherits the user's active terminal ANSI palette cleanly.
    #[default]
    Ansi,
    /// Built-in high-contrast dark palette.
    Dark,
    /// Built-in light palette.
    Light,
    /// Catppuccin Mocha-inspired palette.
    Catppuccin,
    /// Tokyo Night-inspired palette.
    TokyoNight,
}

impl ThemePreset {
    /// Parses a preset name with structured config error context.
    pub(crate) fn parse_with_context(
        raw: &str,
        source: &ConfigSource,
        field: &str,
    ) -> Result<Self, ConfigError> {
        raw.parse().map_err(|message| ConfigError::InvalidValue {
            origin: source.clone(),
            field: field.to_owned(),
            message,
        })
    }
}

impl FromStr for ThemePreset {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "ansi" => Ok(Self::Ansi),
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            "catppuccin" => Ok(Self::Catppuccin),
            "tokyo-night" => Ok(Self::TokyoNight),
            _ => Err(format!(
                "invalid theme preset `{s}`; expected `ansi`, `dark`, `light`, `catppuccin`, or `tokyo-night`"
            )),
        }
    }
}

impl fmt::Display for ThemePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ansi => f.write_str("ansi"),
            Self::Dark => f.write_str("dark"),
            Self::Light => f.write_str("light"),
            Self::Catppuccin => f.write_str("catppuccin"),
            Self::TokyoNight => f.write_str("tokyo-night"),
        }
    }
}

/// Named ANSI terminal color values accepted in `[theme]` token overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnsiColor {
    /// Terminal default / reset color.
    Reset,
    /// Standard ANSI black.
    Black,
    /// Standard ANSI red.
    Red,
    /// Standard ANSI green.
    Green,
    /// Standard ANSI yellow.
    Yellow,
    /// Standard ANSI blue.
    Blue,
    /// Standard ANSI magenta.
    Magenta,
    /// Standard ANSI cyan.
    Cyan,
    /// Standard ANSI white / gray.
    White,
    /// Bright black / dark gray.
    DarkGray,
    /// Bright red.
    BrightRed,
    /// Bright green.
    BrightGreen,
    /// Bright yellow.
    BrightYellow,
    /// Bright blue.
    BrightBlue,
    /// Bright magenta.
    BrightMagenta,
    /// Bright cyan.
    BrightCyan,
    /// Bright white.
    BrightWhite,
}

impl FromStr for AnsiColor {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "reset" | "default" => Ok(Self::Reset),
            "black" => Ok(Self::Black),
            "red" => Ok(Self::Red),
            "green" => Ok(Self::Green),
            "yellow" => Ok(Self::Yellow),
            "blue" => Ok(Self::Blue),
            "magenta" => Ok(Self::Magenta),
            "cyan" => Ok(Self::Cyan),
            "white" | "gray" | "grey" => Ok(Self::White),
            "dark-gray" | "dark-grey" | "bright-black" => Ok(Self::DarkGray),
            "bright-red" | "light-red" => Ok(Self::BrightRed),
            "bright-green" | "light-green" => Ok(Self::BrightGreen),
            "bright-yellow" | "light-yellow" => Ok(Self::BrightYellow),
            "bright-blue" | "light-blue" => Ok(Self::BrightBlue),
            "bright-magenta" | "light-magenta" => Ok(Self::BrightMagenta),
            "bright-cyan" | "light-cyan" => Ok(Self::BrightCyan),
            "bright-white" | "light-white" => Ok(Self::BrightWhite),
            _ => Err(()),
        }
    }
}

impl fmt::Display for AnsiColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Reset => "reset",
            Self::Black => "black",
            Self::Red => "red",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Blue => "blue",
            Self::Magenta => "magenta",
            Self::Cyan => "cyan",
            Self::White => "white",
            Self::DarkGray => "dark-gray",
            Self::BrightRed => "bright-red",
            Self::BrightGreen => "bright-green",
            Self::BrightYellow => "bright-yellow",
            Self::BrightBlue => "bright-blue",
            Self::BrightMagenta => "bright-magenta",
            Self::BrightCyan => "bright-cyan",
            Self::BrightWhite => "bright-white",
        };
        f.write_str(name)
    }
}

/// Terminal-independent color specification accepted in `[theme]`.
///
/// Supports ANSI color names (e.g. `"green"`, `"bright-cyan"`), 256-color palette
/// indices (`0..=255`, as integer or string), and 24-bit `#RRGGBB` hex colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSpec {
    /// Named ANSI color inheriting the user's terminal palette.
    Ansi(AnsiColor),
    /// 8-bit xterm 256-color index (`0..=255`).
    Indexed(u8),
    /// 24-bit RGB truecolor (`#RRGGBB`).
    Rgb {
        /// Red channel (`0..=255`).
        r: u8,
        /// Green channel (`0..=255`).
        g: u8,
        /// Blue channel (`0..=255`).
        b: u8,
    },
}

impl FromStr for ColorSpec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(
                "color cannot be empty; expected an ANSI color name, 0-255 index, or `#RRGGBB` hex"
                    .to_owned(),
            );
        }

        if let Some(hex) = trimmed.strip_prefix('#') {
            return parse_hex_color(hex, trimmed);
        }

        if let Ok(ansi) = trimmed.parse::<AnsiColor>() {
            return Ok(Self::Ansi(ansi));
        }

        if looks_like_integer(trimmed) {
            return parse_indexed_color_str(trimmed);
        }

        Err(format!(
            "invalid color `{s}`; expected an ANSI name (e.g. `green`, `cyan`), a 256-color index (`0`..=`255`), or `#RRGGBB` hex (e.g. `#f38ba8`)"
        ))
    }
}

fn parse_hex_color(hex: &str, original: &str) -> Result<ColorSpec, String> {
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid hex color `{original}`; expected `#RRGGBB` with 6 hexadecimal digits"
        ));
    }

    let r = u8::from_str_radix(&hex[0..2], 16)
        .map_err(|_| format!("invalid hex color `{original}`"))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .map_err(|_| format!("invalid hex color `{original}`"))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .map_err(|_| format!("invalid hex color `{original}`"))?;

    Ok(ColorSpec::Rgb { r, g, b })
}

fn looks_like_integer(s: &str) -> bool {
    let digits = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_indexed_color_str(s: &str) -> Result<ColorSpec, String> {
    match s.parse::<u8>() {
        Ok(index) => Ok(ColorSpec::Indexed(index)),
        Err(_) => Err(format!(
            "invalid 256-color index `{s}`; expected an integer between 0 and 255"
        )),
    }
}

impl fmt::Display for ColorSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ansi(ansi) => write!(f, "{ansi}"),
            Self::Indexed(idx) => write!(f, "{idx}"),
            Self::Rgb { r, g, b } => write!(f, "#{r:02x}{g:02x}{b:02x}"),
        }
    }
}

impl Serialize for ColorSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

/// Configurable UI and syntax color tokens under `[theme]`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThemeToken {
    /// Foreground color for added diff lines.
    DiffAddFg,
    /// Background color for added diff lines.
    DiffAddBg,
    /// Background color for emphasized intra-line added tokens.
    DiffAddEmphasisBg,
    /// Foreground color for removed diff lines.
    DiffDelFg,
    /// Background color for removed diff lines.
    DiffDelBg,
    /// Background color for emphasized intra-line removed tokens.
    DiffDelEmphasisBg,
    /// Color for `@@ ... @@` hunk headers.
    DiffHunkHeader,
    /// Foreground color for unchanged context lines.
    DiffContextFg,
    /// Color for `error`-severity smell badges and highlights.
    SmellError,
    /// Color for `warn`-severity smell badges and highlights.
    SmellWarn,
    /// Color for `info`-severity smell badges and highlights.
    SmellInfo,
    /// Badge color for the `Flagged` risk lane.
    LaneFlagged,
    /// Badge color for the `Core Logic` risk lane.
    LaneCore,
    /// Badge color for the `Tests` review group.
    LaneTests,
    /// Badge color for the `Mechanical` risk lane.
    LaneMechanical,
    /// Primary accent color for headers, progress bars, and active markers.
    Accent,
    /// Default pane border color.
    Border,
    /// Focused pane border color.
    BorderFocused,
    /// Foreground color for selected rows/hunks.
    SelectionFg,
    /// Background color for selected rows/hunks.
    SelectionBg,
    /// Default primary text foreground color.
    TextFg,
    /// Muted/secondary text foreground color.
    TextMuted,
    /// Base pane background color.
    Background,
    /// Default line-number gutter foreground color.
    LineNumberFg,
    /// Active cursor line-number foreground color.
    LineNumberActive,
    /// Color for approved hunks/files and completion indicators.
    Approved,
    /// Syntax highlight color for language keywords.
    SyntaxKeyword,
    /// Syntax highlight color for string literals.
    SyntaxString,
    /// Syntax highlight color for comments.
    SyntaxComment,
    /// Syntax highlight color for function/method identifiers.
    SyntaxFunction,
    /// Syntax highlight color for type names.
    SyntaxType,
    /// Syntax highlight color for numeric literals.
    SyntaxNumber,
    /// Syntax highlight color for operators and punctuation.
    SyntaxOperator,
}

impl ThemeToken {
    /// Canonical TOML key name for this token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiffAddFg => "diff_add_fg",
            Self::DiffAddBg => "diff_add_bg",
            Self::DiffAddEmphasisBg => "diff_add_emphasis_bg",
            Self::DiffDelFg => "diff_del_fg",
            Self::DiffDelBg => "diff_del_bg",
            Self::DiffDelEmphasisBg => "diff_del_emphasis_bg",
            Self::DiffHunkHeader => "diff_hunk_header",
            Self::DiffContextFg => "diff_context_fg",
            Self::SmellError => "smell_error",
            Self::SmellWarn => "smell_warn",
            Self::SmellInfo => "smell_info",
            Self::LaneFlagged => "lane_flagged",
            Self::LaneCore => "lane_core",
            Self::LaneTests => "lane_tests",
            Self::LaneMechanical => "lane_mechanical",
            Self::Accent => "accent",
            Self::Border => "border",
            Self::BorderFocused => "border_focused",
            Self::SelectionFg => "selection_fg",
            Self::SelectionBg => "selection_bg",
            Self::TextFg => "text_fg",
            Self::TextMuted => "text_muted",
            Self::Background => "background",
            Self::LineNumberFg => "line_number_fg",
            Self::LineNumberActive => "line_number_active",
            Self::Approved => "approved",
            Self::SyntaxKeyword => "syntax_keyword",
            Self::SyntaxString => "syntax_string",
            Self::SyntaxComment => "syntax_comment",
            Self::SyntaxFunction => "syntax_function",
            Self::SyntaxType => "syntax_type",
            Self::SyntaxNumber => "syntax_number",
            Self::SyntaxOperator => "syntax_operator",
        }
    }
}

impl FromStr for ThemeToken {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "diff_add_fg" => Ok(Self::DiffAddFg),
            "diff_add_bg" => Ok(Self::DiffAddBg),
            "diff_add_emphasis_bg" => Ok(Self::DiffAddEmphasisBg),
            "diff_del_fg" => Ok(Self::DiffDelFg),
            "diff_del_bg" => Ok(Self::DiffDelBg),
            "diff_del_emphasis_bg" => Ok(Self::DiffDelEmphasisBg),
            "diff_hunk_header" => Ok(Self::DiffHunkHeader),
            "diff_context_fg" => Ok(Self::DiffContextFg),
            "smell_error" => Ok(Self::SmellError),
            "smell_warn" => Ok(Self::SmellWarn),
            "smell_info" => Ok(Self::SmellInfo),
            "lane_flagged" => Ok(Self::LaneFlagged),
            "lane_core" => Ok(Self::LaneCore),
            "lane_tests" => Ok(Self::LaneTests),
            "lane_mechanical" => Ok(Self::LaneMechanical),
            "accent" => Ok(Self::Accent),
            "border" => Ok(Self::Border),
            "border_focused" => Ok(Self::BorderFocused),
            "selection_fg" => Ok(Self::SelectionFg),
            "selection_bg" => Ok(Self::SelectionBg),
            "text_fg" => Ok(Self::TextFg),
            "text_muted" => Ok(Self::TextMuted),
            "background" => Ok(Self::Background),
            "line_number_fg" => Ok(Self::LineNumberFg),
            "line_number_active" => Ok(Self::LineNumberActive),
            "approved" => Ok(Self::Approved),
            "syntax_keyword" => Ok(Self::SyntaxKeyword),
            "syntax_string" => Ok(Self::SyntaxString),
            "syntax_comment" => Ok(Self::SyntaxComment),
            "syntax_function" => Ok(Self::SyntaxFunction),
            "syntax_type" => Ok(Self::SyntaxType),
            "syntax_number" => Ok(Self::SyntaxNumber),
            "syntax_operator" => Ok(Self::SyntaxOperator),
            _ => Err(()),
        }
    }
}

impl fmt::Display for ThemeToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ThemeToken {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Resolved `[theme]` configuration section.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct ThemeConfig {
    /// Active built-in theme preset (`ansi` by default).
    pub preset: ThemePreset,
    /// Per-token color overrides layered on top of `preset`.
    pub overrides: BTreeMap<ThemeToken, ColorSpec>,
}

impl ThemeConfig {
    /// Returns the explicitly overridden color for `token`, if any.
    #[must_use]
    pub fn token_override(&self, token: ThemeToken) -> Option<ColorSpec> {
        self.overrides.get(&token).copied()
    }

    /// Applies a partial `[theme]` TOML section onto this configuration.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawThemeConfig,
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        if let Some(preset) = raw.preset {
            self.preset = ThemePreset::parse_with_context(&preset, source, "theme.preset")?;
        }

        for (raw_token, raw_color) in raw.tokens {
            let token =
                raw_token
                    .parse::<ThemeToken>()
                    .map_err(|()| ConfigError::UnknownThemeToken {
                        origin: source.clone(),
                        token: raw_token.clone(),
                    })?;
            let field = format!("theme.{raw_token}");
            let color = raw_color.into_color_spec(source, &field)?;
            self.overrides.insert(token, color);
        }

        Ok(())
    }
}

/// Raw TOML value for a color token: string (ANSI name, `#RRGGBB`, or numeric string) or integer.
#[derive(Debug)]
pub(crate) enum RawColorValue {
    String(String),
    Integer(i64),
}

impl RawColorValue {
    fn into_color_spec(self, source: &ConfigSource, field: &str) -> Result<ColorSpec, ConfigError> {
        match self {
            Self::String(raw) => {
                raw.parse::<ColorSpec>()
                    .map_err(|message| ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: field.to_owned(),
                        message,
                    })
            }
            Self::Integer(num) => {
                u8::try_from(num)
                    .map(ColorSpec::Indexed)
                    .map_err(|_| ConfigError::InvalidValue {
                        origin: source.clone(),
                        field: field.to_owned(),
                        message: format!(
                            "invalid 256-color index `{num}`; expected an integer between 0 and 255"
                        ),
                    })
            }
        }
    }
}

impl<'de> Deserialize<'de> for RawColorValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RawColorVisitor;

        impl Visitor<'_> for RawColorVisitor {
            type Value = RawColorValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter
                    .write_str("a color string (ANSI name or `#RRGGBB`) or 0-255 integer index")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(RawColorValue::String(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(RawColorValue::String(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(RawColorValue::Integer(value))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                let signed = i64::try_from(value).unwrap_or(i64::MAX);
                Ok(RawColorValue::Integer(signed))
            }
        }

        deserializer.deserialize_any(RawColorVisitor)
    }
}

/// Partial TOML representation of `[theme]`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawThemeConfig {
    pub(crate) preset: Option<String>,
    #[serde(flatten)]
    pub(crate) tokens: BTreeMap<String, RawColorValue>,
}

#[cfg(test)]
mod tests {
    use super::{AnsiColor, ColorSpec, ThemePreset, ThemeToken};

    #[test]
    fn parses_intraline_emphasis_theme_tokens() {
        assert_eq!(
            "diff_add_emphasis_bg".parse::<ThemeToken>().unwrap(),
            ThemeToken::DiffAddEmphasisBg
        );
        assert_eq!(
            "diff_del_emphasis_bg".parse::<ThemeToken>().unwrap(),
            ThemeToken::DiffDelEmphasisBg
        );
        assert_eq!(
            ThemeToken::DiffAddEmphasisBg.as_str(),
            "diff_add_emphasis_bg"
        );
        assert_eq!(
            ThemeToken::DiffDelEmphasisBg.as_str(),
            "diff_del_emphasis_bg"
        );
        assert_eq!(
            "lane_tests".parse::<ThemeToken>().unwrap(),
            ThemeToken::LaneTests
        );
        assert_eq!(ThemeToken::LaneTests.as_str(), "lane_tests");
    }

    #[test]
    fn parses_ansi_indexed_and_hex_colors() {
        assert_eq!(
            "green".parse::<ColorSpec>().unwrap(),
            ColorSpec::Ansi(AnsiColor::Green)
        );
        assert_eq!(
            "Bright_Cyan".parse::<ColorSpec>().unwrap(),
            ColorSpec::Ansi(AnsiColor::BrightCyan)
        );
        assert_eq!(
            "default".parse::<ColorSpec>().unwrap(),
            ColorSpec::Ansi(AnsiColor::Reset)
        );
        assert_eq!("208".parse::<ColorSpec>().unwrap(), ColorSpec::Indexed(208));
        assert_eq!(
            "#f38ba8".parse::<ColorSpec>().unwrap(),
            ColorSpec::Rgb {
                r: 0xf3,
                g: 0x8b,
                b: 0xa8,
            }
        );
        assert_eq!(
            ColorSpec::Rgb {
                r: 0x0a,
                g: 0xbc,
                b: 0xef,
            }
            .to_string(),
            "#0abcef"
        );
    }

    #[test]
    fn rejects_invalid_colors_and_presets() {
        for bad in ["", "#fff", "#gggggg", "f38ba8", "256", "-1", "chartreuse"] {
            assert!(
                bad.parse::<ColorSpec>().is_err(),
                "expected `{bad}` to be rejected"
            );
        }
        assert!("solarized".parse::<ThemePreset>().is_err());
    }
}
