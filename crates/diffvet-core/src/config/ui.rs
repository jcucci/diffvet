//! `[ui]` configuration for interactive TUI editing and display behavior.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::error::{ConfigError, ConfigSource};

/// Minimum allowed width (in terminal columns) for the file sidebar pane.
pub const MIN_SIDEBAR_WIDTH: u16 = 16;

/// Default minimum terminal width (in columns) at which `[ui].diff_layout = "auto"` enables
/// side-by-side split diff rendering.
pub const DEFAULT_SIDE_BY_SIDE_MIN_WIDTH: u16 = 120;

/// Minimum allowed value (in terminal columns) for `[ui].side_by_side_min_width`.
pub const MIN_SIDE_BY_SIDE_MIN_WIDTH: u16 = 60;

/// Diff pane display layout mode in `diffvet review`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffLayout {
    /// Traditional single-column unified diff view.
    #[default]
    Unified,
    /// Two-column side-by-side split diff view (auto-collapsing pure add/delete hunks and falling
    /// back to unified on narrow terminals).
    SideBySide,
    /// Automatically switches to side-by-side when terminal width meets
    /// `[ui].side_by_side_min_width`, otherwise renders unified.
    Auto,
}

impl DiffLayout {
    /// Parses a diff layout string with structured config error context.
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

impl FromStr for DiffLayout {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "unified" => Ok(Self::Unified),
            "side-by-side" => Ok(Self::SideBySide),
            "auto" => Ok(Self::Auto),
            _ => Err(format!(
                "invalid diff_layout `{s}`; expected `unified`, `side-by-side`, or `auto`"
            )),
        }
    }
}

impl fmt::Display for DiffLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unified => f.write_str("unified"),
            Self::SideBySide => f.write_str("side-by-side"),
            Self::Auto => f.write_str("auto"),
        }
    }
}

/// Comment composer editing mode in `diffvet review`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorMode {
    /// Vim modal editing (`Normal`, `Insert`, `Visual` modes).
    #[default]
    Vim,
    /// Standard modeless text editing.
    Standard,
}

impl EditorMode {
    /// Parses an editor mode string with structured config error context.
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

impl FromStr for EditorMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "vim" => Ok(Self::Vim),
            "standard" => Ok(Self::Standard),
            _ => Err(format!(
                "invalid editor_mode `{s}`; expected `vim` or `standard`"
            )),
        }
    }
}

impl fmt::Display for EditorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vim => f.write_str("vim"),
            Self::Standard => f.write_str("standard"),
        }
    }
}

/// Line-number gutter display mode in `diffvet review`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LineNumberMode {
    /// Absolute old/new line numbers.
    Absolute,
    /// Relative line offsets from the active cursor line.
    Relative,
    /// Absolute line number on the active line and relative offsets elsewhere.
    #[default]
    Hybrid,
    /// Hide the line-number gutter.
    Off,
}

impl LineNumberMode {
    /// Cycles to the next line-number gutter mode (`hybrid` -> `absolute` -> `relative` -> `off` -> `hybrid`).
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Hybrid => Self::Absolute,
            Self::Absolute => Self::Relative,
            Self::Relative => Self::Off,
            Self::Off => Self::Hybrid,
        }
    }

    /// Parses a line-number mode string with structured config error context.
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

impl FromStr for LineNumberMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "absolute" => Ok(Self::Absolute),
            "relative" => Ok(Self::Relative),
            "hybrid" => Ok(Self::Hybrid),
            "off" => Ok(Self::Off),
            _ => Err(format!(
                "invalid line_numbers `{s}`; expected `absolute`, `relative`, `hybrid`, or `off`"
            )),
        }
    }
}

impl fmt::Display for LineNumberMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absolute => f.write_str("absolute"),
            Self::Relative => f.write_str("relative"),
            Self::Hybrid => f.write_str("hybrid"),
            Self::Off => f.write_str("off"),
        }
    }
}

/// Pane border corner style in `diffvet review`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BorderStyle {
    /// Rounded Unicode box corners (`╭─╮│╰─╯`).
    #[default]
    Rounded,
    /// Sharp single-line box corners (`┌─┐│└─┘`).
    Plain,
    /// Double-line box corners (`╔═╗║╚═╝`).
    Double,
    /// Heavy thick box corners (`┏━┓┃┗━┛`).
    Thick,
}

impl BorderStyle {
    /// Parses a border style string with structured config error context.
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

impl FromStr for BorderStyle {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "rounded" => Ok(Self::Rounded),
            "plain" => Ok(Self::Plain),
            "double" => Ok(Self::Double),
            "thick" => Ok(Self::Thick),
            _ => Err(format!(
                "invalid border_style `{s}`; expected `rounded`, `plain`, `double`, or `thick`"
            )),
        }
    }
}

impl fmt::Display for BorderStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rounded => f.write_str("rounded"),
            Self::Plain => f.write_str("plain"),
            Self::Double => f.write_str("double"),
            Self::Thick => f.write_str("thick"),
        }
    }
}

/// Resolved `[ui]` configuration section.
#[expect(
    clippy::struct_excessive_bools,
    reason = "TOML `[ui]` section exposes independent boolean TUI display toggles"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiConfig {
    /// Inline comment editor mode (`vim` or `standard`).
    pub editor_mode: EditorMode,
    /// Diff pane line-number gutter mode (`absolute`, `relative`, `hybrid`, or `off`).
    pub line_numbers: LineNumberMode,
    /// Whether Tree-sitter syntax highlighting is enabled in the diff pane.
    pub syntax_highlighting: bool,
    /// Whether intra-line token and delimiter-aware diff highlighting is enabled in the diff pane.
    pub intraline_diff: bool,
    /// Pane border style (`rounded`, `plain`, `double`, or `thick`).
    pub border_style: BorderStyle,
    /// Whether the file sidebar pane is visible when starting `diffvet review`.
    pub show_sidebar: bool,
    /// Optional fixed initial file sidebar width in columns (`None` uses responsive auto-sizing).
    pub sidebar_width: Option<u16>,
    /// Diff pane layout mode (`unified`, `side-by-side`, or `auto`).
    pub diff_layout: DiffLayout,
    /// Minimum terminal width (in columns) for `[ui].diff_layout = "auto"` to enable side-by-side view.
    pub side_by_side_min_width: u16,
    /// Whether to pin a 1-line sticky enclosing-symbol breadcrumb at the top of the diff pane.
    pub sticky_breadcrumb: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            editor_mode: EditorMode::Vim,
            line_numbers: LineNumberMode::Hybrid,
            syntax_highlighting: true,
            intraline_diff: true,
            border_style: BorderStyle::Rounded,
            show_sidebar: true,
            sidebar_width: None,
            diff_layout: DiffLayout::Unified,
            side_by_side_min_width: DEFAULT_SIDE_BY_SIDE_MIN_WIDTH,
            sticky_breadcrumb: true,
        }
    }
}

impl UiConfig {
    /// Applies a partial `[ui]` layer onto this configuration.
    pub(crate) fn merge_raw(
        &mut self,
        raw: RawUiConfig,
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        if let Some(mode) = raw.editor_mode {
            self.editor_mode = EditorMode::parse_with_context(&mode, source, "ui.editor_mode")?;
        }
        if let Some(line_numbers) = raw.line_numbers {
            self.line_numbers =
                LineNumberMode::parse_with_context(&line_numbers, source, "ui.line_numbers")?;
        }
        if let Some(syntax_highlighting) = raw.syntax_highlighting {
            self.syntax_highlighting = syntax_highlighting;
        }
        if let Some(intraline_diff) = raw.intraline_diff {
            self.intraline_diff = intraline_diff;
        }
        if let Some(border_style) = raw.border_style {
            self.border_style =
                BorderStyle::parse_with_context(&border_style, source, "ui.border_style")?;
        }
        if let Some(show_sidebar) = raw.show_sidebar {
            self.show_sidebar = show_sidebar;
        }
        if let Some(sidebar_width) = raw.sidebar_width {
            if sidebar_width < MIN_SIDEBAR_WIDTH {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "ui.sidebar_width".to_owned(),
                    message: format!(
                        "invalid sidebar_width `{sidebar_width}`; must be at least {MIN_SIDEBAR_WIDTH} columns"
                    ),
                });
            }
            self.sidebar_width = Some(sidebar_width);
        }
        if let Some(diff_layout) = raw.diff_layout {
            self.diff_layout =
                DiffLayout::parse_with_context(&diff_layout, source, "ui.diff_layout")?;
        }
        if let Some(min_width) = raw.side_by_side_min_width {
            if min_width < MIN_SIDE_BY_SIDE_MIN_WIDTH {
                return Err(ConfigError::InvalidValue {
                    origin: source.clone(),
                    field: "ui.side_by_side_min_width".to_owned(),
                    message: format!(
                        "invalid side_by_side_min_width `{min_width}`; must be at least {MIN_SIDE_BY_SIDE_MIN_WIDTH} columns"
                    ),
                });
            }
            self.side_by_side_min_width = min_width;
        }
        if let Some(sticky_breadcrumb) = raw.sticky_breadcrumb {
            self.sticky_breadcrumb = sticky_breadcrumb;
        }
        Ok(())
    }
}

/// Partial TOML representation of `[ui]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawUiConfig {
    pub(crate) editor_mode: Option<String>,
    pub(crate) line_numbers: Option<String>,
    pub(crate) syntax_highlighting: Option<bool>,
    pub(crate) intraline_diff: Option<bool>,
    pub(crate) border_style: Option<String>,
    pub(crate) show_sidebar: Option<bool>,
    pub(crate) sidebar_width: Option<u16>,
    pub(crate) diff_layout: Option<String>,
    pub(crate) side_by_side_min_width: Option<u16>,
    pub(crate) sticky_breadcrumb: Option<bool>,
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        DEFAULT_SIDE_BY_SIDE_MIN_WIDTH, DiffLayout, LineNumberMode, MIN_SIDE_BY_SIDE_MIN_WIDTH,
        UiConfig,
    };
    use crate::Config;

    #[test]
    fn line_number_mode_cycles_through_all_four_modes() {
        assert_eq!(LineNumberMode::Hybrid.next(), LineNumberMode::Absolute);
        assert_eq!(LineNumberMode::Absolute.next(), LineNumberMode::Relative);
        assert_eq!(LineNumberMode::Relative.next(), LineNumberMode::Off);
        assert_eq!(LineNumberMode::Off.next(), LineNumberMode::Hybrid);
    }

    #[test]
    fn intraline_diff_defaults_true_and_parses_override() {
        assert!(UiConfig::default().intraline_diff);

        let disabled =
            Config::from_toml_str("[ui]\nintraline_diff = false\n", Path::new("ui.toml")).unwrap();
        assert!(!disabled.ui.intraline_diff);

        let enabled =
            Config::from_toml_str("[ui]\nintraline_diff = true\n", Path::new("ui.toml")).unwrap();
        assert!(enabled.ui.intraline_diff);
    }

    #[test]
    fn diff_layout_and_min_width_default_parse_and_validate() {
        let defaults = UiConfig::default();
        assert_eq!(defaults.diff_layout, DiffLayout::Unified);
        assert_eq!(
            defaults.side_by_side_min_width,
            DEFAULT_SIDE_BY_SIDE_MIN_WIDTH
        );

        let split = Config::from_toml_str(
            "[ui]\ndiff_layout = \"side-by-side\"\nside_by_side_min_width = 140\n",
            Path::new("ui.toml"),
        )
        .unwrap();
        assert_eq!(split.ui.diff_layout, DiffLayout::SideBySide);
        assert_eq!(split.ui.side_by_side_min_width, 140);
        assert_eq!(split.ui.diff_layout.to_string(), "side-by-side");

        let auto = Config::from_toml_str(
            "[ui]\ndiff_layout = \"auto\"\nside_by_side_min_width = 100\n",
            Path::new("ui.toml"),
        )
        .unwrap();
        assert_eq!(auto.ui.diff_layout, DiffLayout::Auto);
        assert_eq!(auto.ui.side_by_side_min_width, 100);
        assert_eq!(auto.ui.diff_layout.to_string(), "auto");

        let bad_layout =
            Config::from_toml_str("[ui]\ndiff_layout = \"columns\"\n", Path::new("ui.toml"));
        assert!(bad_layout.is_err());

        let too_narrow = Config::from_toml_str(
            &format!(
                "[ui]\nside_by_side_min_width = {}\n",
                MIN_SIDE_BY_SIDE_MIN_WIDTH - 1
            ),
            Path::new("ui.toml"),
        );
        assert!(too_narrow.is_err());
    }

    #[test]
    fn sticky_breadcrumb_defaults_true_and_parses_override() {
        assert!(UiConfig::default().sticky_breadcrumb);

        let disabled =
            Config::from_toml_str("[ui]\nsticky_breadcrumb = false\n", Path::new("ui.toml"))
                .unwrap();
        assert!(!disabled.ui.sticky_breadcrumb);

        let enabled =
            Config::from_toml_str("[ui]\nsticky_breadcrumb = true\n", Path::new("ui.toml"))
                .unwrap();
        assert!(enabled.ui.sticky_breadcrumb);
    }
}
