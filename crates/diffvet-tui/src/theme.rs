//! Theming engine mapping [`diffvet_core::ThemeConfig`] presets and per-token overrides to Ratatui styles.
//!
//! Defaults to [`ThemePreset::Ansi`], inheriting the active terminal color palette seamlessly while
//! also providing built-in `dark`, `light`, `catppuccin`, and `tokyo-night` presets plus full
//! per-token overrides (`ANSI` names, 256-color indices, and `#RRGGBB` hex colors).

use diffvet_core::{
    AnsiColor, ColorSpec, DiffLineKind, FileStatus, ReviewGroup, ReviewLane, RuleSeverity,
    ThemeConfig, ThemePreset, ThemeToken,
};
use diffvet_langs::{HighlightKind, SymbolKind};
use ratatui::style::{Color, Modifier, Style};

const TOKEN_COUNT: usize = 33;

const fn token_index(token: ThemeToken) -> usize {
    match token {
        ThemeToken::DiffAddFg => 0,
        ThemeToken::DiffAddBg => 1,
        ThemeToken::DiffAddEmphasisBg => 2,
        ThemeToken::DiffDelFg => 3,
        ThemeToken::DiffDelBg => 4,
        ThemeToken::DiffDelEmphasisBg => 5,
        ThemeToken::DiffHunkHeader => 6,
        ThemeToken::DiffContextFg => 7,
        ThemeToken::SmellError => 8,
        ThemeToken::SmellWarn => 9,
        ThemeToken::SmellInfo => 10,
        ThemeToken::LaneFlagged => 11,
        ThemeToken::LaneCore => 12,
        ThemeToken::LaneTests => 13,
        ThemeToken::LaneMechanical => 14,
        ThemeToken::Accent => 15,
        ThemeToken::Border => 16,
        ThemeToken::BorderFocused => 17,
        ThemeToken::SelectionFg => 18,
        ThemeToken::SelectionBg => 19,
        ThemeToken::TextMuted => 21,
        ThemeToken::Background => 22,
        ThemeToken::LineNumberFg => 23,
        ThemeToken::LineNumberActive => 24,
        ThemeToken::Approved => 25,
        ThemeToken::SyntaxKeyword => 26,
        ThemeToken::SyntaxString => 27,
        ThemeToken::SyntaxComment => 28,
        ThemeToken::SyntaxFunction => 29,
        ThemeToken::SyntaxType => 30,
        ThemeToken::SyntaxNumber => 31,
        ThemeToken::SyntaxOperator => 32,
        ThemeToken::TextFg | _ => 20,
    }
}

/// Converts a terminal-independent [`ColorSpec`] from `diffvet-core` into a Ratatui [`Color`].
#[must_use]
pub const fn color_spec_to_ratatui(spec: ColorSpec) -> Color {
    match spec {
        ColorSpec::Ansi(ansi) => ansi_color_to_ratatui(ansi),
        ColorSpec::Indexed(idx) => Color::Indexed(idx),
        ColorSpec::Rgb { r, g, b } => Color::Rgb(r, g, b),
    }
}

/// Converts a named [`AnsiColor`] into the matching Ratatui ANSI [`Color`].
#[must_use]
pub const fn ansi_color_to_ratatui(ansi: AnsiColor) -> Color {
    match ansi {
        AnsiColor::Reset => Color::Reset,
        AnsiColor::Black => Color::Black,
        AnsiColor::Red => Color::Red,
        AnsiColor::Green => Color::Green,
        AnsiColor::Yellow => Color::Yellow,
        AnsiColor::Blue => Color::Blue,
        AnsiColor::Magenta => Color::Magenta,
        AnsiColor::Cyan => Color::Cyan,
        AnsiColor::White => Color::Gray,
        AnsiColor::DarkGray => Color::DarkGray,
        AnsiColor::BrightRed => Color::LightRed,
        AnsiColor::BrightGreen => Color::LightGreen,
        AnsiColor::BrightYellow => Color::LightYellow,
        AnsiColor::BrightBlue => Color::LightBlue,
        AnsiColor::BrightMagenta => Color::LightMagenta,
        AnsiColor::BrightCyan => Color::LightCyan,
        AnsiColor::BrightWhite => Color::White,
    }
}

/// Resolved palette of Ratatui [`Color`] values for every [`ThemeToken`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedTheme {
    preset: ThemePreset,
    tokens: [Color; TOKEN_COUNT],
    selection_bg_overridden: bool,
}

impl Default for ResolvedTheme {
    fn default() -> Self {
        Self::from_preset(ThemePreset::Ansi)
    }
}

impl ResolvedTheme {
    /// Resolves a [`ResolvedTheme`] from layered [`ThemeConfig`] (base preset + per-token overrides).
    #[must_use]
    pub fn from_config(config: &ThemeConfig) -> Self {
        let mut theme = Self::from_preset(config.preset);
        for (&token, &color_spec) in &config.overrides {
            theme.tokens[token_index(token)] = color_spec_to_ratatui(color_spec);
        }
        theme.selection_bg_overridden = config.overrides.contains_key(&ThemeToken::SelectionBg);
        theme
    }

    /// Builds the built-in palette for a [`ThemePreset`] without overrides.
    #[must_use]
    pub const fn from_preset(preset: ThemePreset) -> Self {
        let tokens = match preset {
            ThemePreset::Dark => dark_palette(),
            ThemePreset::Light => light_palette(),
            ThemePreset::Catppuccin => catppuccin_palette(),
            ThemePreset::TokyoNight => tokyo_night_palette(),
            ThemePreset::Ansi | _ => ansi_palette(),
        };
        Self {
            preset,
            tokens,
            selection_bg_overridden: false,
        }
    }

    /// Returns the base [`ThemePreset`] used to construct this theme.
    #[must_use]
    pub const fn preset(&self) -> ThemePreset {
        self.preset
    }

    /// Returns the resolved Ratatui [`Color`] for `token`.
    #[must_use]
    pub const fn color(&self, token: ThemeToken) -> Color {
        self.tokens[token_index(token)]
    }

    /// Base canvas style applied to top-level panes.
    #[must_use]
    pub fn base_style(&self) -> Style {
        Style::default()
            .fg(self.color(ThemeToken::TextFg))
            .bg(self.color(ThemeToken::Background))
    }

    /// Primary text style (without forcing a background override).
    #[must_use]
    pub fn text_style(&self) -> Style {
        Style::default().fg(self.color(ThemeToken::TextFg))
    }

    /// Muted/secondary text style for hints, metadata, and inactive markers.
    #[must_use]
    pub fn muted_style(&self) -> Style {
        Style::default().fg(self.color(ThemeToken::TextMuted))
    }

    /// Accent text style for titles, active badges, and keycap labels.
    #[must_use]
    pub fn accent_style(&self) -> Style {
        Style::default().fg(self.color(ThemeToken::Accent))
    }

    /// Bold accent style for prominent headers and key labels.
    #[must_use]
    pub fn accent_bold_style(&self) -> Style {
        self.accent_style().add_modifier(Modifier::BOLD)
    }

    /// Border style for a focused or unfocused pane.
    #[must_use]
    pub fn border_style(&self, focused: bool) -> Style {
        let token = if focused {
            ThemeToken::BorderFocused
        } else {
            ThemeToken::Border
        };
        Style::default().fg(self.color(token))
    }

    /// Style for a border-embedded vertical scrollbar thumb on a focused or unfocused pane.
    ///
    /// Uses `BorderFocused` when focused and `TextMuted` when unfocused, guarded against
    /// colliding with the active canvas `Background` across all five presets and user overrides.
    #[must_use]
    pub fn scrollbar_thumb_style(&self, focused: bool) -> Style {
        let token = if focused {
            ThemeToken::BorderFocused
        } else {
            ThemeToken::TextMuted
        };
        let fg = self.legible_fg(self.color(token), None);
        Style::default().fg(fg)
    }

    /// Style for the compact border-embedded scroll position badge (`All`, `Top`, `NN%`, `Bot`).
    ///
    /// Matches [`Self::scrollbar_thumb_style`] so the right-border thumb and bottom-right badge
    /// read as one cohesive scroll-progress cue across all five presets and focus states.
    #[must_use]
    pub fn scroll_badge_style(&self, focused: bool) -> Style {
        self.scrollbar_thumb_style(focused)
    }

    /// Highlight style for selected sidebar items and active rows.
    #[must_use]
    pub fn selection_style(&self) -> Style {
        Style::default()
            .fg(self.color(ThemeToken::SelectionFg))
            .bg(self.color(ThemeToken::SelectionBg))
            .add_modifier(Modifier::BOLD)
    }

    /// Muted highlight style for secondary metadata (such as directory hints) inside a selected row.
    ///
    /// Keeps `SelectionFg` on `SelectionBg` with [`Modifier::DIM`] (and without `BOLD`) so visual
    /// hierarchy between primary filename and directory hint remains crisp and legible across all
    /// built-in theme presets (`ansi`, `dark`, `light`, `catppuccin`, `tokyo-night`).
    #[must_use]
    pub fn selection_muted_style(&self) -> Style {
        Style::default()
            .fg(self.color(ThemeToken::SelectionFg))
            .bg(self.color(ThemeToken::SelectionBg))
            .add_modifier(Modifier::DIM)
    }

    /// Semantic color style for a [`FileStatus`] indicator in unselected sidebar rows and diff
    /// pane titles.
    ///
    /// Reuses existing theme tokens so all built-in presets (`ansi`, `dark`, `light`, `catppuccin`,
    /// `tokyo-night`) and user overrides work out of the box:
    /// - [`FileStatus::Added`] — bold `DiffAddFg` (green)
    /// - [`FileStatus::Deleted`] — bold `DiffDelFg` (red)
    /// - [`FileStatus::Renamed`] — bold `Accent`
    /// - [`FileStatus::Modified`] / [`FileStatus::Binary`] — `TextMuted` (keeps `A`/`D`/`R`
    ///   visually prominent while preserving fixed-width column alignment)
    #[must_use]
    pub fn file_status_style(&self, status: FileStatus) -> Style {
        match status {
            FileStatus::Added => Style::default()
                .fg(self.color(ThemeToken::DiffAddFg))
                .add_modifier(Modifier::BOLD),
            FileStatus::Deleted => Style::default()
                .fg(self.color(ThemeToken::DiffDelFg))
                .add_modifier(Modifier::BOLD),
            FileStatus::Renamed => self.accent_bold_style(),
            FileStatus::Binary | FileStatus::Modified | _ => self.muted_style(),
        }
    }

    /// Contrast-safe style for a [`FileStatus`] indicator inside a selected sidebar row.
    ///
    /// - [`FileStatus::Modified`] and [`FileStatus::Binary`] use [`Self::selection_muted_style`]
    ///   (`SelectionFg` on `SelectionBg` with [`Modifier::DIM`]) so subtle status markers stay
    ///   legible across dark and light selection backgrounds (including `tokyo-night` and `ansi`).
    /// - [`FileStatus::Added`], [`FileStatus::Deleted`], and [`FileStatus::Renamed`] preserve
    ///   their bold semantic foreground colors over `SelectionBg` on truecolor presets (and when
    ///   `selection_bg` is explicitly overridden), falling back to [`Self::selection_style`] on
    ///   default terminal-native `ansi` (where `SelectionBg` is `Cyan`) or if a user override
    ///   collides with `SelectionBg`.
    #[must_use]
    pub fn selected_file_status_style(&self, status: FileStatus) -> Style {
        let semantic_token = match status {
            FileStatus::Added => ThemeToken::DiffAddFg,
            FileStatus::Deleted => ThemeToken::DiffDelFg,
            FileStatus::Renamed => ThemeToken::Accent,
            FileStatus::Binary | FileStatus::Modified | _ => return self.selection_muted_style(),
        };

        if !self.should_apply_context_cursor_bg() {
            return self.selection_style();
        }

        let sel_bg = self.color(ThemeToken::SelectionBg);
        let raw_fg = self.color(semantic_token);
        let fg = if raw_fg == sel_bg || (sel_bg != Color::Reset && raw_fg == Color::Reset) {
            self.color(ThemeToken::SelectionFg)
        } else {
            raw_fg
        };
        Style::default()
            .fg(fg)
            .bg(sel_bg)
            .add_modifier(Modifier::BOLD)
    }

    /// Color style for a [`ReviewLane`] badge or section header.
    #[must_use]
    pub fn lane_style(&self, lane: ReviewLane) -> Style {
        let token = match lane {
            ReviewLane::Flagged => ThemeToken::LaneFlagged,
            ReviewLane::CoreLogic => ThemeToken::LaneCore,
            ReviewLane::Mechanical => ThemeToken::LaneMechanical,
        };
        Style::default()
            .fg(self.color(token))
            .add_modifier(Modifier::BOLD)
    }

    /// Color style for a [`ReviewGroup`] badge or sidebar section header.
    #[must_use]
    pub fn group_style(&self, group: ReviewGroup) -> Style {
        let token = match group {
            ReviewGroup::Flagged => ThemeToken::LaneFlagged,
            ReviewGroup::Tests => ThemeToken::LaneTests,
            ReviewGroup::Mechanical => ThemeToken::LaneMechanical,
            ReviewGroup::CoreLogic | _ => ThemeToken::LaneCore,
        };
        Style::default()
            .fg(self.color(token))
            .add_modifier(Modifier::BOLD)
    }

    /// Color style for a smell [`RuleSeverity`] badge or inline finding banner.
    #[must_use]
    pub fn severity_style(&self, severity: RuleSeverity) -> Style {
        let token = match severity {
            RuleSeverity::Error => ThemeToken::SmellError,
            RuleSeverity::Warn => ThemeToken::SmellWarn,
            RuleSeverity::Info => ThemeToken::SmellInfo,
            RuleSeverity::Off => ThemeToken::TextMuted,
        };
        Style::default()
            .fg(self.color(token))
            .add_modifier(Modifier::BOLD)
    }

    /// Diff content style for added, removed, or context lines.
    #[must_use]
    pub fn diff_line_style(&self, kind: DiffLineKind) -> Style {
        match kind {
            DiffLineKind::Added => Style::default()
                .fg(self.color(ThemeToken::DiffAddFg))
                .bg(self.color(ThemeToken::DiffAddBg)),
            DiffLineKind::Removed => Style::default()
                .fg(self.color(ThemeToken::DiffDelFg))
                .bg(self.color(ThemeToken::DiffDelBg)),
            DiffLineKind::Context => Style::default().fg(self.color(ThemeToken::DiffContextFg)),
        }
    }

    /// Style for `@@ ... @@` hunk header rows.
    #[must_use]
    pub fn hunk_header_style(&self) -> Style {
        Style::default()
            .fg(self.color(ThemeToken::DiffHunkHeader))
            .add_modifier(Modifier::BOLD)
    }

    /// Style for the line-number gutter (`active` indicates the current cursor row).
    #[must_use]
    pub fn line_number_style(&self, active: bool) -> Style {
        if active {
            Style::default()
                .fg(self.color(ThemeToken::LineNumberActive))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.color(ThemeToken::LineNumberFg))
        }
    }

    /// Style for vertical column dividers inside the line-number gutter.
    #[must_use]
    pub fn gutter_divider_style(&self, active: bool) -> Style {
        if active {
            self.line_number_style(true)
        } else {
            Style::default().fg(self.color(ThemeToken::Border))
        }
    }

    /// Maps a [`HighlightKind`] from `diffvet-langs` to its corresponding [`ThemeToken`].
    #[must_use]
    pub const fn syntax_token(kind: HighlightKind) -> ThemeToken {
        match kind {
            HighlightKind::Keyword => ThemeToken::SyntaxKeyword,
            HighlightKind::String => ThemeToken::SyntaxString,
            HighlightKind::Comment => ThemeToken::SyntaxComment,
            HighlightKind::Function => ThemeToken::SyntaxFunction,
            HighlightKind::Type => ThemeToken::SyntaxType,
            HighlightKind::Number => ThemeToken::SyntaxNumber,
            HighlightKind::Operator => ThemeToken::SyntaxOperator,
            _ => ThemeToken::TextFg,
        }
    }

    /// Returns the resolved syntax foreground [`Color`] for `kind`.
    #[must_use]
    pub const fn syntax_color(&self, kind: HighlightKind) -> Color {
        self.color(Self::syntax_token(kind))
    }

    const fn should_apply_context_cursor_bg(&self) -> bool {
        !matches!(self.preset, ThemePreset::Ansi) || self.selection_bg_overridden
    }

    /// Returns the effective row background color for a diff line, preserving terminal-native
    /// `ansi` legibility by avoiding opaque default cursor backgrounds behind syntax colors
    /// unless the user explicitly overrides `[theme].selection_bg`.
    #[must_use]
    pub fn diff_row_bg(&self, diff_kind: DiffLineKind, is_cursor: bool) -> Option<Color> {
        let bg = match diff_kind {
            DiffLineKind::Added => self.color(ThemeToken::DiffAddBg),
            DiffLineKind::Removed => self.color(ThemeToken::DiffDelBg),
            DiffLineKind::Context => {
                if is_cursor && self.should_apply_context_cursor_bg() {
                    self.color(ThemeToken::SelectionBg)
                } else {
                    Color::Reset
                }
            }
        };
        (bg != Color::Reset).then_some(bg)
    }

    /// Style for the `+` / `-` / ` ` diff gutter signifier on a diff row.
    #[must_use]
    pub fn diff_sign_style(&self, diff_kind: DiffLineKind, is_cursor: bool) -> Style {
        let mut style = self.diff_line_style(diff_kind);
        if let Some(bg) = self.diff_row_bg(diff_kind, is_cursor) {
            style = style.bg(bg);
        }
        if is_cursor {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    }

    /// Base style for unhighlighted code tokens on a diff line.
    ///
    /// When `syntax_active` is `true` and the active theme defines a subtle `DiffAddBg` /
    /// `DiffDelBg` tint, plain identifiers render in `DiffContextFg` so syntax foreground colors
    /// stay crisp over the tinted background. In terminal-native `ansi` mode (where diff
    /// backgrounds default to `Color::Reset`), plain tokens retain `DiffAddFg` / `DiffDelFg`
    /// alongside the `+` / `-` signifier.
    #[must_use]
    pub fn diff_code_base_style(
        &self,
        diff_kind: DiffLineKind,
        is_cursor: bool,
        syntax_active: bool,
    ) -> Style {
        let row_bg = self.diff_row_bg(diff_kind, is_cursor);
        let fg = match diff_kind {
            DiffLineKind::Added => {
                if syntax_active && row_bg.is_some() {
                    self.color(ThemeToken::DiffContextFg)
                } else {
                    self.color(ThemeToken::DiffAddFg)
                }
            }
            DiffLineKind::Removed => {
                if syntax_active && row_bg.is_some() {
                    self.color(ThemeToken::DiffContextFg)
                } else {
                    self.color(ThemeToken::DiffDelFg)
                }
            }
            DiffLineKind::Context => {
                if is_cursor && self.should_apply_context_cursor_bg() {
                    self.color(ThemeToken::SelectionFg)
                } else {
                    self.color(ThemeToken::DiffContextFg)
                }
            }
        };

        let mut style = Style::default().fg(self.legible_fg(fg, row_bg));
        if let Some(bg) = row_bg {
            style = style.bg(bg);
        }
        if is_cursor {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    }

    /// Layered style for a syntax-highlighted token on a diff line, combining the syntax
    /// foreground with the row's diff or selection background while guaranteeing `fg != bg`.
    #[must_use]
    pub fn syntax_style(
        &self,
        kind: HighlightKind,
        diff_kind: DiffLineKind,
        is_cursor: bool,
    ) -> Style {
        let row_bg = self.diff_row_bg(diff_kind, is_cursor);
        let fg = self.legible_fg(self.syntax_color(kind), row_bg);
        let mut style = Style::default().fg(fg);
        if let Some(bg) = row_bg {
            style = style.bg(bg);
        }
        if is_cursor {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    }

    /// Returns the effective intra-line emphasis background color for `diff_kind`, or `None` when
    /// unset (`Color::Reset`, such as the default terminal-native `ansi` preset).
    #[must_use]
    pub fn diff_emphasis_bg(&self, diff_kind: DiffLineKind) -> Option<Color> {
        let bg = match diff_kind {
            DiffLineKind::Added => self.color(ThemeToken::DiffAddEmphasisBg),
            DiffLineKind::Removed => self.color(ThemeToken::DiffDelEmphasisBg),
            DiffLineKind::Context => Color::Reset,
        };
        (bg != Color::Reset).then_some(bg)
    }

    /// Layers intra-line novel-token emphasis onto an existing diff/syntax `style`.
    ///
    /// - Truecolor presets (and any explicit `[theme]` `diff_add_emphasis_bg` /
    ///   `diff_del_emphasis_bg` override) swap in the stronger emphasis background while
    ///   preserving Tree-sitter syntax foreground colors and enforcing `fg != bg`.
    /// - When the emphasis background resolves to `Color::Reset` (default `ansi` preset),
    ///   falls back to `BOLD | UNDERLINED` so changed tokens remain unmistakable without
    ///   injecting opaque RGB backgrounds into the user's terminal palette.
    #[must_use]
    pub fn apply_intraline_emphasis(&self, mut style: Style, diff_kind: DiffLineKind) -> Style {
        if diff_kind == DiffLineKind::Context {
            return style;
        }
        if let Some(bg) = self.diff_emphasis_bg(diff_kind) {
            if let Some(fg) = style.fg {
                style = style.fg(self.legible_fg(fg, Some(bg)));
            }
            style.bg(bg)
        } else {
            style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        }
    }

    /// Layers leading-indentation dimming onto `style` for whitespace-only indentation shifts,
    /// muting the shifted whitespace instead of emphasizing it with `diff_*_emphasis_bg`.
    #[must_use]
    pub fn apply_intraline_indent_dim(&self, style: Style) -> Style {
        let canvas_bg = self.color(ThemeToken::Background);
        style
            .fg(self.color(ThemeToken::TextMuted))
            .bg(canvas_bg)
            .remove_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            .add_modifier(Modifier::DIM)
    }

    /// Layered style for a syntax-highlighted token inside on-demand expanded context (`e`).
    #[must_use]
    pub fn expanded_context_syntax_style(&self, kind: HighlightKind, is_cursor: bool) -> Style {
        let style = self.syntax_style(kind, DiffLineKind::Context, is_cursor);
        if is_cursor {
            style
        } else {
            style.add_modifier(Modifier::DIM)
        }
    }

    /// Returns the background color for the pinned sticky-symbol breadcrumb bar, preserving
    /// terminal-native `ansi` legibility by omitting opaque backgrounds unless `selection_bg`
    /// was explicitly overridden.
    #[must_use]
    pub fn breadcrumb_bar_bg(&self) -> Option<Color> {
        if !self.should_apply_context_cursor_bg() {
            return None;
        }
        let bg = self.color(ThemeToken::SelectionBg);
        (bg != Color::Reset).then_some(bg)
    }

    /// Style for the sticky breadcrumb prefix (`↳`) and ` › ` separators.
    #[must_use]
    pub fn breadcrumb_separator_style(&self) -> Style {
        let bar_bg = self.breadcrumb_bar_bg();
        let fg = self.legible_fg(self.color(ThemeToken::TextMuted), bar_bg);
        let mut style = Style::default().fg(fg);
        if let Some(bg) = bar_bg {
            style = style.bg(bg);
        }
        style
    }

    /// Style for a named symbol segment inside the sticky enclosing-symbol breadcrumb bar.
    #[must_use]
    pub fn breadcrumb_symbol_style(&self, kind: SymbolKind, is_innermost: bool) -> Style {
        let bar_bg = self.breadcrumb_bar_bg();
        let raw_fg = match kind {
            SymbolKind::Type => self.color(ThemeToken::SyntaxType),
            SymbolKind::Function => self.color(ThemeToken::SyntaxFunction),
            _ => self.color(ThemeToken::TextFg),
        };
        let fg = self.legible_fg(raw_fg, bar_bg);
        let mut style = Style::default().fg(fg);
        if let Some(bg) = bar_bg {
            style = style.bg(bg);
        }
        if is_innermost {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    }

    fn legible_fg(&self, fg: Color, row_bg: Option<Color>) -> Color {
        let effective_bg = row_bg.unwrap_or_else(|| self.color(ThemeToken::Background));
        if effective_bg != Color::Reset && fg == effective_bg {
            let fallback = self.color(ThemeToken::TextFg);
            if fallback != effective_bg {
                return fallback;
            }
        }
        fg
    }

    /// Style for approved hunks, completed files, and positive progress indicators.
    #[must_use]
    pub fn approved_style(&self) -> Style {
        Style::default().fg(self.color(ThemeToken::Approved))
    }

    /// High-contrast highlight style for non-active in-diff search matches.
    #[must_use]
    pub fn search_match_style(&self) -> Style {
        let bg = self.color(ThemeToken::SmellWarn);
        let fg = self.contrast_fg_for_highlight(bg);
        Style::default().fg(fg).bg(bg)
    }

    /// High-contrast bold highlight style for the currently focused in-diff search match.
    #[must_use]
    pub fn search_current_match_style(&self) -> Style {
        let bg = self.color(ThemeToken::Accent);
        let fg = self.contrast_fg_for_highlight(bg);
        Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD)
    }

    fn contrast_fg_for_highlight(&self, bg: Color) -> Color {
        let candidate = match self.preset {
            ThemePreset::Ansi => Color::Black,
            ThemePreset::Dark
            | ThemePreset::Light
            | ThemePreset::Catppuccin
            | ThemePreset::TokyoNight
            | _ => self.color(ThemeToken::Background),
        };
        if candidate != bg && candidate != Color::Reset {
            candidate
        } else if bg == Color::Black {
            Color::White
        } else {
            Color::Black
        }
    }
}

const fn palette_from_entries(entries: [(ThemeToken, Color); TOKEN_COUNT]) -> [Color; TOKEN_COUNT] {
    let mut palette = [Color::Reset; TOKEN_COUNT];
    let mut i = 0;
    while i < TOKEN_COUNT {
        let (token, color) = entries[i];
        palette[token_index(token)] = color;
        i += 1;
    }
    palette
}

/// Terminal-native ANSI palette inheriting the user's terminal foreground/background colors.
const fn ansi_palette() -> [Color; TOKEN_COUNT] {
    palette_from_entries([
        (ThemeToken::DiffAddFg, Color::Green),
        (ThemeToken::DiffAddBg, Color::Reset),
        (ThemeToken::DiffAddEmphasisBg, Color::Reset),
        (ThemeToken::DiffDelFg, Color::Red),
        (ThemeToken::DiffDelBg, Color::Reset),
        (ThemeToken::DiffDelEmphasisBg, Color::Reset),
        (ThemeToken::DiffHunkHeader, Color::Cyan),
        (ThemeToken::DiffContextFg, Color::Reset),
        (ThemeToken::SmellError, Color::LightRed),
        (ThemeToken::SmellWarn, Color::Yellow),
        (ThemeToken::SmellInfo, Color::Cyan),
        (ThemeToken::LaneFlagged, Color::LightRed),
        (ThemeToken::LaneCore, Color::Cyan),
        (ThemeToken::LaneTests, Color::Magenta),
        (ThemeToken::LaneMechanical, Color::DarkGray),
        (ThemeToken::Accent, Color::Cyan),
        (ThemeToken::Border, Color::DarkGray),
        (ThemeToken::BorderFocused, Color::Cyan),
        (ThemeToken::SelectionFg, Color::Black),
        (ThemeToken::SelectionBg, Color::Cyan),
        (ThemeToken::TextFg, Color::Reset),
        (ThemeToken::TextMuted, Color::DarkGray),
        (ThemeToken::Background, Color::Reset),
        (ThemeToken::LineNumberFg, Color::DarkGray),
        (ThemeToken::LineNumberActive, Color::Yellow),
        (ThemeToken::Approved, Color::Green),
        (ThemeToken::SyntaxKeyword, Color::Magenta),
        (ThemeToken::SyntaxString, Color::Green),
        (ThemeToken::SyntaxComment, Color::DarkGray),
        (ThemeToken::SyntaxFunction, Color::Blue),
        (ThemeToken::SyntaxType, Color::Yellow),
        (ThemeToken::SyntaxNumber, Color::LightMagenta),
        (ThemeToken::SyntaxOperator, Color::Cyan),
    ])
}

/// Built-in high-contrast dark truecolor palette.
const fn dark_palette() -> [Color; TOKEN_COUNT] {
    palette_from_entries([
        (ThemeToken::DiffAddFg, Color::Rgb(0x7e, 0xe7, 0x87)),
        (ThemeToken::DiffAddBg, Color::Rgb(0x12, 0x2b, 0x1e)),
        (ThemeToken::DiffAddEmphasisBg, Color::Rgb(0x24, 0x54, 0x37)),
        (ThemeToken::DiffDelFg, Color::Rgb(0xff, 0x7b, 0x72)),
        (ThemeToken::DiffDelBg, Color::Rgb(0x36, 0x17, 0x1a)),
        (ThemeToken::DiffDelEmphasisBg, Color::Rgb(0x6b, 0x29, 0x30)),
        (ThemeToken::DiffHunkHeader, Color::Rgb(0x79, 0xc0, 0xff)),
        (ThemeToken::DiffContextFg, Color::Rgb(0xc9, 0xd1, 0xd9)),
        (ThemeToken::SmellError, Color::Rgb(0xf8, 0x51, 0x49)),
        (ThemeToken::SmellWarn, Color::Rgb(0xd2, 0x99, 0x22)),
        (ThemeToken::SmellInfo, Color::Rgb(0x58, 0xa6, 0xff)),
        (ThemeToken::LaneFlagged, Color::Rgb(0xf8, 0x51, 0x49)),
        (ThemeToken::LaneCore, Color::Rgb(0x58, 0xa6, 0xff)),
        (ThemeToken::LaneTests, Color::Rgb(0xbc, 0x8c, 0xff)),
        (ThemeToken::LaneMechanical, Color::Rgb(0x8b, 0x94, 0x9e)),
        (ThemeToken::Accent, Color::Rgb(0x58, 0xa6, 0xff)),
        (ThemeToken::Border, Color::Rgb(0x30, 0x36, 0x3d)),
        (ThemeToken::BorderFocused, Color::Rgb(0x58, 0xa6, 0xff)),
        (ThemeToken::SelectionFg, Color::Rgb(0xf0, 0xf6, 0xfc)),
        (ThemeToken::SelectionBg, Color::Rgb(0x1f, 0x3a, 0x5f)),
        (ThemeToken::TextFg, Color::Rgb(0xe6, 0xed, 0xf3)),
        (ThemeToken::TextMuted, Color::Rgb(0x8b, 0x94, 0x9e)),
        (ThemeToken::Background, Color::Rgb(0x0d, 0x11, 0x17)),
        (ThemeToken::LineNumberFg, Color::Rgb(0x6e, 0x76, 0x81)),
        (ThemeToken::LineNumberActive, Color::Rgb(0xf2, 0xcc, 0x60)),
        (ThemeToken::Approved, Color::Rgb(0x3f, 0xb9, 0x50)),
        (ThemeToken::SyntaxKeyword, Color::Rgb(0xff, 0x7b, 0x72)),
        (ThemeToken::SyntaxString, Color::Rgb(0xa5, 0xd6, 0xff)),
        (ThemeToken::SyntaxComment, Color::Rgb(0x8b, 0x94, 0x9e)),
        (ThemeToken::SyntaxFunction, Color::Rgb(0xd2, 0xa8, 0xff)),
        (ThemeToken::SyntaxType, Color::Rgb(0xff, 0xa6, 0x57)),
        (ThemeToken::SyntaxNumber, Color::Rgb(0x79, 0xc0, 0xff)),
        (ThemeToken::SyntaxOperator, Color::Rgb(0x79, 0xc0, 0xff)),
    ])
}

/// Built-in daylight light truecolor palette.
const fn light_palette() -> [Color; TOKEN_COUNT] {
    palette_from_entries([
        (ThemeToken::DiffAddFg, Color::Rgb(0x11, 0x63, 0x29)),
        (ThemeToken::DiffAddBg, Color::Rgb(0xda, 0xfb, 0xe1)),
        (ThemeToken::DiffAddEmphasisBg, Color::Rgb(0xa6, 0xf3, 0xb8)),
        (ThemeToken::DiffDelFg, Color::Rgb(0x82, 0x07, 0x1e)),
        (ThemeToken::DiffDelBg, Color::Rgb(0xff, 0xeb, 0xe9)),
        (ThemeToken::DiffDelEmphasisBg, Color::Rgb(0xff, 0xc1, 0xba)),
        (ThemeToken::DiffHunkHeader, Color::Rgb(0x05, 0x50, 0xae)),
        (ThemeToken::DiffContextFg, Color::Rgb(0x1f, 0x23, 0x28)),
        (ThemeToken::SmellError, Color::Rgb(0xcf, 0x22, 0x2e)),
        (ThemeToken::SmellWarn, Color::Rgb(0x9a, 0x67, 0x00)),
        (ThemeToken::SmellInfo, Color::Rgb(0x09, 0x69, 0xda)),
        (ThemeToken::LaneFlagged, Color::Rgb(0xcf, 0x22, 0x2e)),
        (ThemeToken::LaneCore, Color::Rgb(0x09, 0x69, 0xda)),
        (ThemeToken::LaneTests, Color::Rgb(0x82, 0x50, 0xdf)),
        (ThemeToken::LaneMechanical, Color::Rgb(0x65, 0x6d, 0x76)),
        (ThemeToken::Accent, Color::Rgb(0x09, 0x69, 0xda)),
        (ThemeToken::Border, Color::Rgb(0xd0, 0xd7, 0xde)),
        (ThemeToken::BorderFocused, Color::Rgb(0x09, 0x69, 0xda)),
        (ThemeToken::SelectionFg, Color::Rgb(0x1f, 0x23, 0x28)),
        (ThemeToken::SelectionBg, Color::Rgb(0xdd, 0xf4, 0xff)),
        (ThemeToken::TextFg, Color::Rgb(0x1f, 0x23, 0x28)),
        (ThemeToken::TextMuted, Color::Rgb(0x65, 0x6d, 0x76)),
        (ThemeToken::Background, Color::Rgb(0xff, 0xff, 0xff)),
        (ThemeToken::LineNumberFg, Color::Rgb(0x6e, 0x77, 0x81)),
        (ThemeToken::LineNumberActive, Color::Rgb(0x09, 0x69, 0xda)),
        (ThemeToken::Approved, Color::Rgb(0x1a, 0x7f, 0x37)),
        (ThemeToken::SyntaxKeyword, Color::Rgb(0xcf, 0x22, 0x2e)),
        (ThemeToken::SyntaxString, Color::Rgb(0x0a, 0x30, 0x69)),
        (ThemeToken::SyntaxComment, Color::Rgb(0x6e, 0x77, 0x81)),
        (ThemeToken::SyntaxFunction, Color::Rgb(0x82, 0x50, 0xdf)),
        (ThemeToken::SyntaxType, Color::Rgb(0x95, 0x38, 0x00)),
        (ThemeToken::SyntaxNumber, Color::Rgb(0x05, 0x50, 0xae)),
        (ThemeToken::SyntaxOperator, Color::Rgb(0x05, 0x50, 0xae)),
    ])
}

/// Catppuccin Mocha-inspired palette.
const fn catppuccin_palette() -> [Color; TOKEN_COUNT] {
    palette_from_entries([
        (ThemeToken::DiffAddFg, Color::Rgb(0xa6, 0xe3, 0xa1)),
        (ThemeToken::DiffAddBg, Color::Rgb(0x23, 0x34, 0x2c)),
        (ThemeToken::DiffAddEmphasisBg, Color::Rgb(0x36, 0x55, 0x45)),
        (ThemeToken::DiffDelFg, Color::Rgb(0xf3, 0x8b, 0xa8)),
        (ThemeToken::DiffDelBg, Color::Rgb(0x3a, 0x22, 0x2e)),
        (ThemeToken::DiffDelEmphasisBg, Color::Rgb(0x63, 0x36, 0x4b)),
        (ThemeToken::DiffHunkHeader, Color::Rgb(0x89, 0xb4, 0xfa)),
        (ThemeToken::DiffContextFg, Color::Rgb(0xcd, 0xd6, 0xf4)),
        (ThemeToken::SmellError, Color::Rgb(0xf3, 0x8b, 0xa8)),
        (ThemeToken::SmellWarn, Color::Rgb(0xf9, 0xe2, 0xaf)),
        (ThemeToken::SmellInfo, Color::Rgb(0x74, 0xc7, 0xec)),
        (ThemeToken::LaneFlagged, Color::Rgb(0xf3, 0x8b, 0xa8)),
        (ThemeToken::LaneCore, Color::Rgb(0x89, 0xb4, 0xfa)),
        (ThemeToken::LaneTests, Color::Rgb(0xcb, 0xa6, 0xf7)),
        (ThemeToken::LaneMechanical, Color::Rgb(0x93, 0x99, 0xb2)),
        (ThemeToken::Accent, Color::Rgb(0xcb, 0xa6, 0xf7)),
        (ThemeToken::Border, Color::Rgb(0x45, 0x47, 0x5a)),
        (ThemeToken::BorderFocused, Color::Rgb(0xcb, 0xa6, 0xf7)),
        (ThemeToken::SelectionFg, Color::Rgb(0xcd, 0xd6, 0xf4)),
        (ThemeToken::SelectionBg, Color::Rgb(0x31, 0x32, 0x44)),
        (ThemeToken::TextFg, Color::Rgb(0xcd, 0xd6, 0xf4)),
        (ThemeToken::TextMuted, Color::Rgb(0xa6, 0xad, 0xc8)),
        (ThemeToken::Background, Color::Rgb(0x1e, 0x1e, 0x2e)),
        (ThemeToken::LineNumberFg, Color::Rgb(0x6c, 0x70, 0x86)),
        (ThemeToken::LineNumberActive, Color::Rgb(0xf9, 0xe2, 0xaf)),
        (ThemeToken::Approved, Color::Rgb(0xa6, 0xe3, 0xa1)),
        (ThemeToken::SyntaxKeyword, Color::Rgb(0xcb, 0xa6, 0xf7)),
        (ThemeToken::SyntaxString, Color::Rgb(0xa6, 0xe3, 0xa1)),
        (ThemeToken::SyntaxComment, Color::Rgb(0x6c, 0x70, 0x86)),
        (ThemeToken::SyntaxFunction, Color::Rgb(0x89, 0xb4, 0xfa)),
        (ThemeToken::SyntaxType, Color::Rgb(0xf9, 0xe2, 0xaf)),
        (ThemeToken::SyntaxNumber, Color::Rgb(0xfa, 0xb3, 0x87)),
        (ThemeToken::SyntaxOperator, Color::Rgb(0x94, 0xe2, 0xd5)),
    ])
}

/// Tokyo Night-inspired palette.
const fn tokyo_night_palette() -> [Color; TOKEN_COUNT] {
    palette_from_entries([
        (ThemeToken::DiffAddFg, Color::Rgb(0x9e, 0xce, 0x6a)),
        (ThemeToken::DiffAddBg, Color::Rgb(0x20, 0x30, 0x2b)),
        (ThemeToken::DiffAddEmphasisBg, Color::Rgb(0x32, 0x50, 0x42)),
        (ThemeToken::DiffDelFg, Color::Rgb(0xf7, 0x76, 0x8e)),
        (ThemeToken::DiffDelBg, Color::Rgb(0x37, 0x22, 0x2c)),
        (ThemeToken::DiffDelEmphasisBg, Color::Rgb(0x5e, 0x33, 0x45)),
        (ThemeToken::DiffHunkHeader, Color::Rgb(0x7d, 0xcf, 0xff)),
        (ThemeToken::DiffContextFg, Color::Rgb(0xc0, 0xca, 0xf5)),
        (ThemeToken::SmellError, Color::Rgb(0xf7, 0x76, 0x8e)),
        (ThemeToken::SmellWarn, Color::Rgb(0xe0, 0xaf, 0x68)),
        (ThemeToken::SmellInfo, Color::Rgb(0x7d, 0xcf, 0xff)),
        (ThemeToken::LaneFlagged, Color::Rgb(0xf7, 0x76, 0x8e)),
        (ThemeToken::LaneCore, Color::Rgb(0x7a, 0xa2, 0xf7)),
        (ThemeToken::LaneTests, Color::Rgb(0xbb, 0x9a, 0xf7)),
        (ThemeToken::LaneMechanical, Color::Rgb(0x56, 0x5f, 0x89)),
        (ThemeToken::Accent, Color::Rgb(0x7a, 0xa2, 0xf7)),
        (ThemeToken::Border, Color::Rgb(0x3b, 0x42, 0x61)),
        (ThemeToken::BorderFocused, Color::Rgb(0x7a, 0xa2, 0xf7)),
        (ThemeToken::SelectionFg, Color::Rgb(0xc0, 0xca, 0xf5)),
        (ThemeToken::SelectionBg, Color::Rgb(0x28, 0x34, 0x57)),
        (ThemeToken::TextFg, Color::Rgb(0xc0, 0xca, 0xf5)),
        (ThemeToken::TextMuted, Color::Rgb(0x56, 0x5f, 0x89)),
        (ThemeToken::Background, Color::Rgb(0x1a, 0x1b, 0x26)),
        (ThemeToken::LineNumberFg, Color::Rgb(0x56, 0x5f, 0x89)),
        (ThemeToken::LineNumberActive, Color::Rgb(0xe0, 0xaf, 0x68)),
        (ThemeToken::Approved, Color::Rgb(0x9e, 0xce, 0x6a)),
        (ThemeToken::SyntaxKeyword, Color::Rgb(0xbb, 0x9a, 0xf7)),
        (ThemeToken::SyntaxString, Color::Rgb(0x9e, 0xce, 0x6a)),
        (ThemeToken::SyntaxComment, Color::Rgb(0x56, 0x5f, 0x89)),
        (ThemeToken::SyntaxFunction, Color::Rgb(0x7a, 0xa2, 0xf7)),
        (ThemeToken::SyntaxType, Color::Rgb(0x2a, 0xc3, 0xde)),
        (ThemeToken::SyntaxNumber, Color::Rgb(0xff, 0x9e, 0x64)),
        (ThemeToken::SyntaxOperator, Color::Rgb(0x89, 0xdd, 0xff)),
    ])
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use diffvet_core::{
        AnsiColor, ColorSpec, Config, DiffLineKind, ReviewLane, RuleSeverity, ThemeConfig,
        ThemePreset, ThemeToken,
    };
    use ratatui::style::Color;

    use super::{ResolvedTheme, color_spec_to_ratatui};

    #[test]
    fn ansi_preset_inherits_terminal_palette_without_rgb_backgrounds() {
        let theme = ResolvedTheme::from_preset(ThemePreset::Ansi);
        assert_eq!(theme.preset(), ThemePreset::Ansi);
        assert_eq!(theme.color(ThemeToken::Background), Color::Reset);
        assert_eq!(theme.color(ThemeToken::TextFg), Color::Reset);
        assert_eq!(theme.color(ThemeToken::DiffAddBg), Color::Reset);
        assert_eq!(theme.color(ThemeToken::DiffDelBg), Color::Reset);
        assert_eq!(theme.color(ThemeToken::DiffAddFg), Color::Green);
        assert_eq!(theme.color(ThemeToken::DiffDelFg), Color::Red);
        assert_eq!(theme.color(ThemeToken::Accent), Color::Cyan);
    }

    #[test]
    fn all_five_builtin_presets_define_distinct_palettes() {
        let ansi = ResolvedTheme::from_preset(ThemePreset::Ansi);
        let dark = ResolvedTheme::from_preset(ThemePreset::Dark);
        let light = ResolvedTheme::from_preset(ThemePreset::Light);
        let catppuccin = ResolvedTheme::from_preset(ThemePreset::Catppuccin);
        let tokyo = ResolvedTheme::from_preset(ThemePreset::TokyoNight);

        assert_ne!(
            ansi.color(ThemeToken::Background),
            dark.color(ThemeToken::Background)
        );
        assert_ne!(
            dark.color(ThemeToken::Background),
            light.color(ThemeToken::Background)
        );
        assert_ne!(
            catppuccin.color(ThemeToken::Background),
            tokyo.color(ThemeToken::Background)
        );
        assert_eq!(
            catppuccin.color(ThemeToken::SmellError),
            Color::Rgb(0xf3, 0x8b, 0xa8)
        );
        assert_eq!(
            tokyo.color(ThemeToken::Accent),
            Color::Rgb(0x7a, 0xa2, 0xf7)
        );
    }

    #[test]
    fn per_token_overrides_layer_ansi_indexed_and_hex_on_top_of_preset() {
        let config = Config::from_toml_str(
            r##"
[theme]
preset = "catppuccin"
diff_add_fg = "bright-green"
diff_del_fg = 196
smell_error = "#ff0055"
border_focused = "208"
"##,
            Path::new("config.toml"),
        )
        .unwrap();

        let theme = ResolvedTheme::from_config(&config.theme);
        assert_eq!(theme.preset(), ThemePreset::Catppuccin);
        // Overridden tokens reflect ANSI, 256-color index, and RGB hex accurately.
        assert_eq!(theme.color(ThemeToken::DiffAddFg), Color::LightGreen);
        assert_eq!(theme.color(ThemeToken::DiffDelFg), Color::Indexed(196));
        assert_eq!(
            theme.color(ThemeToken::SmellError),
            Color::Rgb(0xff, 0x00, 0x55)
        );
        assert_eq!(theme.color(ThemeToken::BorderFocused), Color::Indexed(208));
        // Non-overridden tokens retain Catppuccin preset defaults.
        assert_eq!(
            theme.color(ThemeToken::Background),
            Color::Rgb(0x1e, 0x1e, 0x2e)
        );
        assert_eq!(
            theme.color(ThemeToken::SmellWarn),
            Color::Rgb(0xf9, 0xe2, 0xaf)
        );
    }

    #[test]
    fn converts_all_color_spec_variants_and_semantic_styles() {
        assert_eq!(
            color_spec_to_ratatui(ColorSpec::Ansi(AnsiColor::BrightCyan)),
            Color::LightCyan
        );
        assert_eq!(
            color_spec_to_ratatui(ColorSpec::Ansi(AnsiColor::BrightWhite)),
            Color::White
        );
        assert_eq!(
            color_spec_to_ratatui(ColorSpec::Ansi(AnsiColor::White)),
            Color::Gray
        );
        assert_eq!(
            color_spec_to_ratatui(ColorSpec::Indexed(42)),
            Color::Indexed(42)
        );
        assert_eq!(
            color_spec_to_ratatui(ColorSpec::Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56
            }),
            Color::Rgb(0x12, 0x34, 0x56)
        );

        let theme = ResolvedTheme::from_config(&ThemeConfig::default());
        assert_eq!(
            theme.diff_line_style(DiffLineKind::Added).fg,
            Some(Color::Green)
        );
        assert_eq!(
            theme.diff_line_style(DiffLineKind::Removed).fg,
            Some(Color::Red)
        );
        assert_eq!(
            theme.lane_style(ReviewLane::Flagged).fg,
            Some(Color::LightRed)
        );
        assert_eq!(
            theme.severity_style(RuleSeverity::Warn).fg,
            Some(Color::Yellow)
        );
    }

    #[test]
    fn ansi_preset_suppresses_default_cursor_bg_but_respects_explicit_selection_bg_override() {
        let default_ansi = ResolvedTheme::from_config(&ThemeConfig::default());
        assert_eq!(default_ansi.diff_row_bg(DiffLineKind::Context, true), None);

        let overridden_cfg = Config::from_toml_str(
            "[theme]\npreset = \"ansi\"\nselection_bg = \"#1f3a5f\"\nselection_fg = \"#ffffff\"\n",
            Path::new("ansi-sel.toml"),
        )
        .unwrap();
        let overridden_ansi = ResolvedTheme::from_config(&overridden_cfg.theme);
        assert_eq!(
            overridden_ansi.diff_row_bg(DiffLineKind::Context, true),
            Some(Color::Rgb(0x1f, 0x3a, 0x5f))
        );
        assert_eq!(
            overridden_ansi
                .diff_code_base_style(DiffLineKind::Context, true, true)
                .fg,
            Some(Color::Rgb(0xff, 0xff, 0xff))
        );
    }

    #[test]
    fn ansi_intraline_emphasis_uses_modifier_fallback_and_respects_overrides() {
        use diffvet_langs::HighlightKind;
        use ratatui::style::Modifier;

        let ansi = ResolvedTheme::from_preset(ThemePreset::Ansi);
        assert_eq!(ansi.diff_emphasis_bg(DiffLineKind::Added), None);
        assert_eq!(ansi.diff_emphasis_bg(DiffLineKind::Removed), None);
        let ansi_add = ansi.apply_intraline_emphasis(
            ansi.syntax_style(HighlightKind::String, DiffLineKind::Added, false),
            DiffLineKind::Added,
        );
        assert_eq!(ansi_add.bg, None);
        assert_eq!(ansi_add.fg, Some(Color::Green));
        assert!(
            ansi_add
                .add_modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED)
        );

        let custom_ansi_cfg = Config::from_toml_str(
            "[theme]\npreset = \"ansi\"\ndiff_add_emphasis_bg = \"#1f4f32\"\ndiff_del_emphasis_bg = 52\n",
            Path::new("ansi-emph.toml"),
        )
        .unwrap();
        let custom_ansi = ResolvedTheme::from_config(&custom_ansi_cfg.theme);
        assert_eq!(
            custom_ansi.diff_emphasis_bg(DiffLineKind::Added),
            Some(Color::Rgb(0x1f, 0x4f, 0x32))
        );
        assert_eq!(
            custom_ansi.diff_emphasis_bg(DiffLineKind::Removed),
            Some(Color::Indexed(52))
        );
    }

    #[test]
    fn truecolor_presets_define_legible_intraline_emphasis_and_indent_dim() {
        use diffvet_langs::HighlightKind;
        use ratatui::style::Modifier;

        let all_syntax = [
            HighlightKind::Keyword,
            HighlightKind::String,
            HighlightKind::Comment,
            HighlightKind::Function,
            HighlightKind::Type,
            HighlightKind::Number,
            HighlightKind::Operator,
        ];
        for preset in [
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let theme = ResolvedTheme::from_preset(preset);
            let add_emph = theme
                .diff_emphasis_bg(DiffLineKind::Added)
                .expect("truecolor add emphasis");
            let del_emph = theme
                .diff_emphasis_bg(DiffLineKind::Removed)
                .expect("truecolor del emphasis");
            assert_ne!(add_emph, theme.color(ThemeToken::DiffAddBg));
            assert_ne!(del_emph, theme.color(ThemeToken::DiffDelBg));

            for hk in all_syntax {
                for diff_kind in [DiffLineKind::Added, DiffLineKind::Removed] {
                    let styled = theme.apply_intraline_emphasis(
                        theme.syntax_style(hk, diff_kind, false),
                        diff_kind,
                    );
                    assert_ne!(styled.fg, styled.bg);
                }
            }

            let indent_dim = theme.apply_intraline_indent_dim(theme.diff_code_base_style(
                DiffLineKind::Added,
                true,
                true,
            ));
            assert!(indent_dim.add_modifier.contains(Modifier::DIM));
            assert_ne!(indent_dim.bg, Some(add_emph));
        }
    }

    #[test]
    fn breadcrumb_styles_stay_legible_across_all_presets() {
        use diffvet_langs::SymbolKind;
        use ratatui::style::Modifier;

        let ansi = ResolvedTheme::from_preset(ThemePreset::Ansi);
        assert_eq!(ansi.breadcrumb_bar_bg(), None);
        let ansi_fn = ansi.breadcrumb_symbol_style(SymbolKind::Function, true);
        assert_eq!(ansi_fn.bg, None);
        assert!(ansi_fn.add_modifier.contains(Modifier::BOLD));

        for preset in [
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let theme = ResolvedTheme::from_preset(preset);
            let bg = theme
                .breadcrumb_bar_bg()
                .expect("truecolor preset should set breadcrumb bar bg");
            for kind in [SymbolKind::Type, SymbolKind::Function] {
                let style = theme.breadcrumb_symbol_style(kind, true);
                assert_eq!(style.bg, Some(bg));
                assert_ne!(style.fg, Some(bg));
            }
            let sep = theme.breadcrumb_separator_style();
            assert_eq!(sep.bg, Some(bg));
            assert_ne!(sep.fg, Some(bg));
        }
    }

    #[test]
    fn lane_tests_token_is_distinct_and_legible_across_all_five_presets_and_overrides() {
        use diffvet_core::ReviewGroup;

        for preset in [
            ThemePreset::Ansi,
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let theme = ResolvedTheme::from_preset(preset);
            let tests_color = theme.color(ThemeToken::LaneTests);
            assert_ne!(tests_color, Color::Reset, "preset {preset:?}");
            assert_ne!(tests_color, theme.color(ThemeToken::Background));
            assert_ne!(tests_color, theme.color(ThemeToken::LaneFlagged));
            assert_ne!(tests_color, theme.color(ThemeToken::LaneCore));
            assert_ne!(tests_color, theme.color(ThemeToken::LaneMechanical));
            assert_eq!(theme.group_style(ReviewGroup::Tests).fg, Some(tests_color));
        }

        let cfg = Config::from_toml_str(
            "[theme]\npreset = \"dark\"\nlane_tests = \"#39c5cf\"\n",
            Path::new("tests-theme.toml"),
        )
        .unwrap();
        let custom = ResolvedTheme::from_config(&cfg.theme);
        assert_eq!(
            custom.group_style(ReviewGroup::Tests).fg,
            Some(Color::Rgb(0x39, 0xc5, 0xcf))
        );
    }

    #[test]
    fn file_status_style_maps_all_variants_semantically_across_all_five_presets_and_overrides() {
        use diffvet_core::FileStatus;
        use ratatui::style::Modifier;

        for preset in [
            ThemePreset::Ansi,
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let theme = ResolvedTheme::from_preset(preset);

            let added = theme.file_status_style(FileStatus::Added);
            assert_eq!(added.fg, Some(theme.color(ThemeToken::DiffAddFg)));
            assert!(added.add_modifier.contains(Modifier::BOLD));

            let deleted = theme.file_status_style(FileStatus::Deleted);
            assert_eq!(deleted.fg, Some(theme.color(ThemeToken::DiffDelFg)));
            assert!(deleted.add_modifier.contains(Modifier::BOLD));

            let renamed = theme.file_status_style(FileStatus::Renamed);
            assert_eq!(renamed.fg, Some(theme.color(ThemeToken::Accent)));
            assert!(renamed.add_modifier.contains(Modifier::BOLD));

            let modified = theme.file_status_style(FileStatus::Modified);
            assert_eq!(modified.fg, Some(theme.color(ThemeToken::TextMuted)));
            assert!(!modified.add_modifier.contains(Modifier::BOLD));

            let binary = theme.file_status_style(FileStatus::Binary);
            assert_eq!(binary.fg, Some(theme.color(ThemeToken::TextMuted)));
            assert!(!binary.add_modifier.contains(Modifier::BOLD));

            // Added, Deleted, Renamed, and Modified are visually distinct on every preset.
            assert_ne!(added.fg, deleted.fg, "preset {preset:?}");
            assert_ne!(added.fg, modified.fg, "preset {preset:?}");
            assert_ne!(deleted.fg, modified.fg, "preset {preset:?}");
            assert_ne!(renamed.fg, modified.fg, "preset {preset:?}");
        }

        let cfg = Config::from_toml_str(
            "[theme]\npreset = \"dark\"\ndiff_add_fg = \"#00ff88\"\ndiff_del_fg = \"#ff3344\"\naccent = \"#44aaff\"\ntext_muted = \"#778899\"\n",
            Path::new("status-overrides.toml"),
        )
        .unwrap();
        let custom = ResolvedTheme::from_config(&cfg.theme);
        assert_eq!(
            custom.file_status_style(FileStatus::Added).fg,
            Some(Color::Rgb(0x00, 0xff, 0x88))
        );
        assert_eq!(
            custom.file_status_style(FileStatus::Deleted).fg,
            Some(Color::Rgb(0xff, 0x33, 0x44))
        );
        assert_eq!(
            custom.file_status_style(FileStatus::Renamed).fg,
            Some(Color::Rgb(0x44, 0xaa, 0xff))
        );
        assert_eq!(
            custom.file_status_style(FileStatus::Modified).fg,
            Some(Color::Rgb(0x77, 0x88, 0x99))
        );
    }

    #[test]
    fn selected_file_status_style_preserves_contrast_across_all_five_presets() {
        use diffvet_core::FileStatus;
        use ratatui::style::Modifier;

        // Default ANSI uses SelectionFg (Black) on SelectionBg (Cyan) to prevent Cyan-on-Cyan
        // invisibility for Renamed and low contrast on ANSI cyan backgrounds.
        let ansi = ResolvedTheme::from_preset(ThemePreset::Ansi);
        for prominent in [FileStatus::Added, FileStatus::Deleted, FileStatus::Renamed] {
            let style = ansi.selected_file_status_style(prominent);
            assert_eq!(style, ansi.selection_style());
            assert_ne!(style.fg, style.bg);
        }
        for subtle in [FileStatus::Modified, FileStatus::Binary] {
            let style = ansi.selected_file_status_style(subtle);
            assert_eq!(style, ansi.selection_muted_style());
            assert_ne!(style.fg, style.bg);
        }

        // Truecolor presets preserve semantic fg colors for Added/Deleted/Renamed on SelectionBg
        // while keeping Modified/Binary crisp via selection_muted_style().
        for preset in [
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let theme = ResolvedTheme::from_preset(preset);
            let sel_bg = Some(theme.color(ThemeToken::SelectionBg));

            let add = theme.selected_file_status_style(FileStatus::Added);
            let del = theme.selected_file_status_style(FileStatus::Deleted);
            let ren = theme.selected_file_status_style(FileStatus::Renamed);
            let mdf = theme.selected_file_status_style(FileStatus::Modified);
            let bin = theme.selected_file_status_style(FileStatus::Binary);

            assert_eq!(add.fg, Some(theme.color(ThemeToken::DiffAddFg)));
            assert_eq!(del.fg, Some(theme.color(ThemeToken::DiffDelFg)));
            assert_eq!(ren.fg, Some(theme.color(ThemeToken::Accent)));
            assert_eq!(mdf, theme.selection_muted_style());
            assert_eq!(bin, theme.selection_muted_style());

            for style in [add, del, ren] {
                assert_eq!(style.bg, sel_bg, "preset {preset:?}");
                assert_ne!(style.fg, style.bg, "preset {preset:?}");
                assert!(style.add_modifier.contains(Modifier::BOLD));
            }
            for style in [mdf, bin] {
                assert_eq!(style.bg, sel_bg, "preset {preset:?}");
                assert_ne!(style.fg, style.bg, "preset {preset:?}");
                assert!(style.add_modifier.contains(Modifier::DIM));
                assert!(!style.add_modifier.contains(Modifier::BOLD));
            }
        }
    }

    #[test]
    fn selected_file_status_style_guards_override_collisions_and_custom_ansi_selection_bg() {
        use diffvet_core::FileStatus;

        // Explicit collision guard: when accent == selection_bg, fall back to selection_fg.
        let colliding_cfg = Config::from_toml_str(
            "[theme]\npreset = \"dark\"\nselection_bg = \"#58a6ff\"\nselection_fg = \"#0d1117\"\naccent = \"#58a6ff\"\n",
            Path::new("collide.toml"),
        )
        .unwrap();
        let colliding = ResolvedTheme::from_config(&colliding_cfg.theme);
        let ren_colliding = colliding.selected_file_status_style(FileStatus::Renamed);
        assert_eq!(ren_colliding.fg, Some(Color::Rgb(0x0d, 0x11, 0x17)));
        assert_eq!(ren_colliding.bg, Some(Color::Rgb(0x58, 0xa6, 0xff)));
        assert_ne!(ren_colliding.fg, ren_colliding.bg);

        // ANSI with explicit selection_bg override preserves semantic fg unless colliding.
        let ansi_custom_cfg = Config::from_toml_str(
            "[theme]\npreset = \"ansi\"\nselection_bg = \"#1f3a5f\"\nselection_fg = \"#ffffff\"\n",
            Path::new("ansi-custom-sel.toml"),
        )
        .unwrap();
        let ansi_custom = ResolvedTheme::from_config(&ansi_custom_cfg.theme);
        assert_eq!(
            ansi_custom.selected_file_status_style(FileStatus::Added).fg,
            Some(Color::Green)
        );
        assert_eq!(
            ansi_custom.selected_file_status_style(FileStatus::Added).bg,
            Some(Color::Rgb(0x1f, 0x3a, 0x5f))
        );
    }

    #[test]
    fn scrollbar_and_badge_styles_are_legible_and_focus_aware_across_all_five_presets() {
        for preset in [
            ThemePreset::Ansi,
            ThemePreset::Dark,
            ThemePreset::Light,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
        ] {
            let theme = ResolvedTheme::from_preset(preset);
            let bg = theme.color(ThemeToken::Background);

            let focused_thumb = theme.scrollbar_thumb_style(true);
            let unfocused_thumb = theme.scrollbar_thumb_style(false);
            let focused_badge = theme.scroll_badge_style(true);
            let unfocused_badge = theme.scroll_badge_style(false);

            assert_eq!(focused_thumb, focused_badge, "preset {preset:?}");
            assert_eq!(unfocused_thumb, unfocused_badge, "preset {preset:?}");
            assert_eq!(
                focused_thumb.fg,
                Some(theme.color(ThemeToken::BorderFocused)),
                "preset {preset:?}"
            );
            assert_eq!(
                unfocused_thumb.fg,
                Some(theme.color(ThemeToken::TextMuted)),
                "preset {preset:?}"
            );
            assert_ne!(focused_thumb.fg, unfocused_thumb.fg, "preset {preset:?}");
            assert_ne!(focused_thumb.fg, Some(bg), "preset {preset:?}");
            assert_ne!(unfocused_thumb.fg, Some(bg), "preset {preset:?}");
            assert_eq!(focused_thumb.bg, None, "preset {preset:?}");
            assert_eq!(unfocused_thumb.bg, None, "preset {preset:?}");
        }

        // Custom overrides colliding with background fall back cleanly to TextFg.
        let colliding_cfg = Config::from_toml_str(
            "[theme]\npreset = \"dark\"\nbackground = \"#112233\"\nborder_focused = \"#112233\"\ntext_muted = \"#112233\"\ntext_fg = \"#eef0f2\"\n",
            Path::new("scroll-collide.toml"),
        )
        .unwrap();
        let colliding = ResolvedTheme::from_config(&colliding_cfg.theme);
        assert_eq!(
            colliding.scrollbar_thumb_style(true).fg,
            Some(Color::Rgb(0xee, 0xf0, 0xf2))
        );
        assert_eq!(
            colliding.scroll_badge_style(false).fg,
            Some(Color::Rgb(0xee, 0xf0, 0xf2))
        );
    }
}
