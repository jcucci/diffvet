//! `[keybindings]` configuration, chord parsing, and conflict detection.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::Serialize;

use super::error::{ConfigError, ConfigSource, KeyConflictKind};

/// Remappable interactive TUI actions in `diffvet review`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyAction {
    /// Move down one line (`j`).
    LineDown,
    /// Move up one line (`k`).
    LineUp,
    /// Scroll horizontally left (`h`).
    ScrollLeft,
    /// Scroll horizontally right (`l`).
    ScrollRight,
    /// Scroll horizontally to the start of the line (`0`).
    ScrollLineStart,
    /// Scroll horizontally to the end of the line (`$`).
    ScrollLineEnd,
    /// Jump to the next hunk (`]h`).
    NextHunk,
    /// Jump to the previous hunk (`[h`).
    PrevHunk,
    /// Jump to the next modified enclosing symbol in the active file (`]m`).
    NextSymbol,
    /// Jump to the previous modified enclosing symbol in the active file (`[m`).
    PrevSymbol,
    /// Jump to the next visible file (`]f`).
    NextFile,
    /// Jump to the previous visible file (`[f`).
    PrevFile,
    /// Scroll down half a page (`ctrl+d`).
    HalfPageDown,
    /// Scroll up half a page (`ctrl+u`).
    HalfPageUp,
    /// Scroll down a full page (`ctrl+f`).
    PageDown,
    /// Scroll up a full page (`ctrl+b`).
    PageUp,
    /// Jump to the top of the current file diff (`gg`).
    Top,
    /// Jump to the bottom of the current file diff (`G`).
    Bottom,
    /// Center the diff viewport on the cursor line (`zz`).
    CenterView,
    /// Align the cursor line to the top of the diff viewport (`zt`).
    TopView,
    /// Align the cursor line to the bottom of the diff viewport (`zb`).
    BottomView,
    /// Focus the file sidebar pane (`ctrl+h`).
    FocusSidebar,
    /// Focus the diff viewer pane (`ctrl+l`).
    FocusDiff,
    /// Start a forward in-diff search (`/`).
    Search,
    /// Start a backward in-diff search (`\`).
    SearchBackward,
    /// Jump to the next search match (`n`).
    SearchNext,
    /// Jump to the previous search match (`N`).
    SearchPrev,
    /// Jump to the next unreviewed hunk across the repo (`space`).
    NextUnreviewed,
    /// Approve the current hunk and advance (`a`).
    ApproveHunk,
    /// Bulk-approve the current file or mechanical lane (`A`).
    ApproveGroup,
    /// Add or edit a line/hunk comment (`c`).
    Comment,
    /// Keep/flag the smell finding under cursor (`f`).
    KeepSmell,
    /// Dismiss the smell finding under cursor (`d`).
    DismissSmell,
    /// Toggle visibility of the Tests review group (`t`).
    ToggleTests,
    /// Toggle visibility of the Mechanical lane (`m`).
    ToggleMechanical,
    /// Toggle visibility of the file sidebar pane (`s`).
    ToggleSidebar,
    /// Widen the file sidebar pane (`>`).
    SidebarGrow,
    /// Narrow the file sidebar pane (`<`).
    SidebarShrink,
    /// Cycle diff pane line-number gutter mode (`#`).
    ToggleLineNumbers,
    /// Toggle unified vs side-by-side split diff layout (`S`).
    ToggleDiffLayout,
    /// Toggle raw uncollapsed unified diff view (`R`).
    ToggleRawDiff,
    /// Toggle opt-in structural tree-diff view (`T`).
    ToggleStructuralDiff,
    /// Expand surrounding diff/AST context (`e`).
    ExpandContext,
    /// Open the Gate Verdict screen (`v`).
    GateVerdict,
    /// Toggle the keybindings help overlay (`?`).
    Help,
    /// Quit the review session (`q`).
    Quit,
}

impl KeyAction {
    /// Complete ordered list of all remappable TUI actions.
    pub const ALL: &[Self] = &[
        Self::LineDown,
        Self::LineUp,
        Self::ScrollLeft,
        Self::ScrollRight,
        Self::ScrollLineStart,
        Self::ScrollLineEnd,
        Self::NextHunk,
        Self::PrevHunk,
        Self::NextSymbol,
        Self::PrevSymbol,
        Self::NextFile,
        Self::PrevFile,
        Self::HalfPageDown,
        Self::HalfPageUp,
        Self::PageDown,
        Self::PageUp,
        Self::Top,
        Self::Bottom,
        Self::CenterView,
        Self::TopView,
        Self::BottomView,
        Self::FocusSidebar,
        Self::FocusDiff,
        Self::Search,
        Self::SearchBackward,
        Self::SearchNext,
        Self::SearchPrev,
        Self::NextUnreviewed,
        Self::ApproveHunk,
        Self::ApproveGroup,
        Self::Comment,
        Self::KeepSmell,
        Self::DismissSmell,
        Self::ToggleTests,
        Self::ToggleMechanical,
        Self::ToggleSidebar,
        Self::SidebarGrow,
        Self::SidebarShrink,
        Self::ToggleLineNumbers,
        Self::ToggleDiffLayout,
        Self::ToggleRawDiff,
        Self::ToggleStructuralDiff,
        Self::ExpandContext,
        Self::GateVerdict,
        Self::Help,
        Self::Quit,
    ];

    /// Canonical TOML key name for this action.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LineDown => "line_down",
            Self::LineUp => "line_up",
            Self::ScrollLeft => "scroll_left",
            Self::ScrollRight => "scroll_right",
            Self::ScrollLineStart => "scroll_line_start",
            Self::ScrollLineEnd => "scroll_line_end",
            Self::NextHunk => "next_hunk",
            Self::PrevHunk => "prev_hunk",
            Self::NextSymbol => "next_symbol",
            Self::PrevSymbol => "prev_symbol",
            Self::NextFile => "next_file",
            Self::PrevFile => "prev_file",
            Self::HalfPageDown => "half_page_down",
            Self::HalfPageUp => "half_page_up",
            Self::PageDown => "page_down",
            Self::PageUp => "page_up",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::CenterView => "center_view",
            Self::TopView => "top_view",
            Self::BottomView => "bottom_view",
            Self::FocusSidebar => "focus_sidebar",
            Self::FocusDiff => "focus_diff",
            Self::Search => "search",
            Self::SearchBackward => "search_backward",
            Self::SearchNext => "search_next",
            Self::SearchPrev => "search_prev",
            Self::NextUnreviewed => "next_unreviewed",
            Self::ApproveHunk => "approve_hunk",
            Self::ApproveGroup => "approve_group",
            Self::Comment => "comment",
            Self::KeepSmell => "keep_smell",
            Self::DismissSmell => "dismiss_smell",
            Self::ToggleTests => "toggle_tests",
            Self::ToggleMechanical => "toggle_mechanical",
            Self::ToggleSidebar => "toggle_sidebar",
            Self::SidebarGrow => "sidebar_grow",
            Self::SidebarShrink => "sidebar_shrink",
            Self::ToggleLineNumbers => "toggle_line_numbers",
            Self::ToggleDiffLayout => "toggle_diff_layout",
            Self::ToggleRawDiff => "toggle_raw_diff",
            Self::ToggleStructuralDiff => "toggle_structural_diff",
            Self::ExpandContext => "expand_context",
            Self::GateVerdict => "gate_verdict",
            Self::Help => "help",
            Self::Quit => "quit",
        }
    }

    /// Default keybinding string for this action per `PRD.md` section 4.1 & 5.
    #[must_use]
    pub const fn default_binding_str(self) -> &'static str {
        match self {
            Self::LineDown => "j",
            Self::LineUp => "k",
            Self::ScrollLeft => "h",
            Self::ScrollRight => "l",
            Self::ScrollLineStart => "0",
            Self::ScrollLineEnd => "$",
            Self::NextHunk => "]h",
            Self::PrevHunk => "[h",
            Self::NextSymbol => "]m",
            Self::PrevSymbol => "[m",
            Self::NextFile => "]f",
            Self::PrevFile => "[f",
            Self::HalfPageDown => "ctrl+d",
            Self::HalfPageUp => "ctrl+u",
            Self::PageDown => "ctrl+f",
            Self::PageUp => "ctrl+b",
            Self::Top => "gg",
            Self::Bottom => "G",
            Self::CenterView => "zz",
            Self::TopView => "zt",
            Self::BottomView => "zb",
            Self::FocusSidebar => "ctrl+h",
            Self::FocusDiff => "ctrl+l",
            Self::Search => "/",
            Self::SearchBackward => "\\",
            Self::SearchNext => "n",
            Self::SearchPrev => "N",
            Self::NextUnreviewed => "space",
            Self::ApproveHunk => "a",
            Self::ApproveGroup => "A",
            Self::Comment => "c",
            Self::KeepSmell => "f",
            Self::DismissSmell => "d",
            Self::ToggleTests => "t",
            Self::ToggleMechanical => "m",
            Self::ToggleSidebar => "s",
            Self::SidebarGrow => ">",
            Self::SidebarShrink => "<",
            Self::ToggleLineNumbers => "#",
            Self::ToggleDiffLayout => "S",
            Self::ToggleRawDiff => "R",
            Self::ToggleStructuralDiff => "T",
            Self::ExpandContext => "e",
            Self::GateVerdict => "v",
            Self::Help => "?",
            Self::Quit => "q",
        }
    }
}

impl FromStr for KeyAction {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "line_down" => Ok(Self::LineDown),
            "line_up" => Ok(Self::LineUp),
            "scroll_left" => Ok(Self::ScrollLeft),
            "scroll_right" => Ok(Self::ScrollRight),
            "scroll_line_start" => Ok(Self::ScrollLineStart),
            "scroll_line_end" => Ok(Self::ScrollLineEnd),
            "next_hunk" => Ok(Self::NextHunk),
            "prev_hunk" => Ok(Self::PrevHunk),
            "next_symbol" => Ok(Self::NextSymbol),
            "prev_symbol" => Ok(Self::PrevSymbol),
            "next_file" => Ok(Self::NextFile),
            "prev_file" => Ok(Self::PrevFile),
            "half_page_down" => Ok(Self::HalfPageDown),
            "half_page_up" => Ok(Self::HalfPageUp),
            "page_down" => Ok(Self::PageDown),
            "page_up" => Ok(Self::PageUp),
            "top" => Ok(Self::Top),
            "bottom" => Ok(Self::Bottom),
            "center_view" => Ok(Self::CenterView),
            "top_view" => Ok(Self::TopView),
            "bottom_view" => Ok(Self::BottomView),
            "focus_sidebar" => Ok(Self::FocusSidebar),
            "focus_diff" => Ok(Self::FocusDiff),
            "search" => Ok(Self::Search),
            "search_backward" => Ok(Self::SearchBackward),
            "search_next" => Ok(Self::SearchNext),
            "search_prev" => Ok(Self::SearchPrev),
            "next_unreviewed" => Ok(Self::NextUnreviewed),
            "approve_hunk" => Ok(Self::ApproveHunk),
            "approve_group" => Ok(Self::ApproveGroup),
            "comment" => Ok(Self::Comment),
            "keep_smell" => Ok(Self::KeepSmell),
            "dismiss_smell" => Ok(Self::DismissSmell),
            "toggle_tests" => Ok(Self::ToggleTests),
            "toggle_mechanical" => Ok(Self::ToggleMechanical),
            "toggle_sidebar" => Ok(Self::ToggleSidebar),
            "sidebar_grow" => Ok(Self::SidebarGrow),
            "sidebar_shrink" => Ok(Self::SidebarShrink),
            "toggle_line_numbers" => Ok(Self::ToggleLineNumbers),
            "toggle_diff_layout" => Ok(Self::ToggleDiffLayout),
            "toggle_raw_diff" => Ok(Self::ToggleRawDiff),
            "toggle_structural_diff" => Ok(Self::ToggleStructuralDiff),
            "expand_context" => Ok(Self::ExpandContext),
            "gate_verdict" => Ok(Self::GateVerdict),
            "help" => Ok(Self::Help),
            "quit" => Ok(Self::Quit),
            _ => Err(()),
        }
    }
}

impl fmt::Display for KeyAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for KeyAction {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Keyboard modifier flags on a [`KeyStroke`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct KeyModifiers {
    /// Control modifier (`ctrl`).
    pub ctrl: bool,
    /// Alt / Meta modifier (`alt`).
    pub alt: bool,
    /// Shift modifier (`shift`).
    pub shift: bool,
}

impl KeyModifiers {
    /// No active modifiers.
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
    };

    /// Returns `true` when no modifiers are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !self.ctrl && !self.alt && !self.shift
    }
}

/// Terminal-independent key code for a single [`KeyStroke`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyCode {
    /// Printable character key (case-sensitive when unmodified).
    Char(char),
    /// Space bar (`space`).
    Space,
    /// Enter / Return (`enter`).
    Enter,
    /// Escape (`esc`).
    Esc,
    /// Tab (`tab`).
    Tab,
    /// Shift-Tab / `BackTab` (`backtab`).
    BackTab,
    /// Backspace (`backspace`).
    Backspace,
    /// Delete (`delete`).
    Delete,
    /// Insert (`insert`).
    Insert,
    /// Up arrow (`up`).
    Up,
    /// Down arrow (`down`).
    Down,
    /// Left arrow (`left`).
    Left,
    /// Right arrow (`right`).
    Right,
    /// Home (`home`).
    Home,
    /// End (`end`).
    End,
    /// Page Up (`pageup`).
    PageUp,
    /// Page Down (`pagedown`).
    PageDown,
    /// Function key (`f1`..=`f12`).
    F(u8),
}

impl fmt::Display for KeyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Char(ch) => write!(f, "{ch}"),
            Self::Space => f.write_str("space"),
            Self::Enter => f.write_str("enter"),
            Self::Esc => f.write_str("esc"),
            Self::Tab => f.write_str("tab"),
            Self::BackTab => f.write_str("backtab"),
            Self::Backspace => f.write_str("backspace"),
            Self::Delete => f.write_str("delete"),
            Self::Insert => f.write_str("insert"),
            Self::Up => f.write_str("up"),
            Self::Down => f.write_str("down"),
            Self::Left => f.write_str("left"),
            Self::Right => f.write_str("right"),
            Self::Home => f.write_str("home"),
            Self::End => f.write_str("end"),
            Self::PageUp => f.write_str("pageup"),
            Self::PageDown => f.write_str("pagedown"),
            Self::F(n) => write!(f, "f{n}"),
        }
    }
}

/// A single keypress with optional modifiers (e.g. `a`, `G`, `ctrl+d`, `space`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyStroke {
    /// Active modifier keys.
    pub modifiers: KeyModifiers,
    /// Base key pressed.
    pub code: KeyCode,
}

impl KeyStroke {
    /// Creates an unmodified character keystroke.
    #[must_use]
    pub const fn char(ch: char) -> Self {
        Self {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Char(ch),
        }
    }
}

impl fmt::Display for KeyStroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.ctrl {
            f.write_str("ctrl+")?;
        }
        if self.modifiers.alt {
            f.write_str("alt+")?;
        }
        if self.modifiers.shift {
            f.write_str("shift+")?;
        }
        write!(f, "{}", self.code)
    }
}

/// An ordered non-empty sequence of one or more [`KeyStroke`]s (e.g. `gg`, `]h`, `ctrl+d`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyChord {
    strokes: Vec<KeyStroke>,
}

impl KeyChord {
    /// Returns the ordered sequence of keystrokes in this chord.
    #[must_use]
    pub fn strokes(&self) -> &[KeyStroke] {
        &self.strokes
    }

    /// Returns `true` if `self` is a strict prefix of `other`.
    #[must_use]
    pub fn is_strict_prefix_of(&self, other: &Self) -> bool {
        self.strokes.len() < other.strokes.len() && other.strokes.starts_with(&self.strokes)
    }

    /// Parses a chord string with structured config error context.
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

impl FromStr for KeyChord {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.chars().any(char::is_control) {
            return Err(format!(
                "invalid keybinding `{s}`; control characters are not allowed (use named keys such as `enter`, `tab`, or `esc`)"
            ));
        }

        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err("keybinding cannot be empty".to_owned());
        }

        if trimmed.contains(char::is_whitespace) {
            let mut strokes = Vec::new();
            for token in trimmed.split_whitespace() {
                strokes.push(parse_single_stroke(token)?);
            }
            return Ok(Self { strokes });
        }

        // Single token with no whitespace.
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() > 2 && trimmed.contains('+') {
            return Ok(Self {
                strokes: vec![parse_single_stroke(trimmed)?],
            });
        }

        if let Some(code) = parse_named_key(trimmed) {
            return Ok(Self {
                strokes: vec![KeyStroke {
                    modifiers: KeyModifiers::NONE,
                    code,
                }],
            });
        }

        match chars.len() {
            1 => Ok(Self {
                strokes: vec![KeyStroke::char(chars[0])],
            }),
            2 => Ok(Self {
                strokes: vec![KeyStroke::char(chars[0]), KeyStroke::char(chars[1])],
            }),
            _ => {
                if looks_like_hyphen_modifier(trimmed) {
                    return Err(format!(
                        "invalid keybinding `{s}`; use `+` for modifiers (for example, `ctrl+d` instead of `ctrl-d`)"
                    ));
                }
                Err(format!(
                    "invalid keybinding `{s}`; expected a single key, named key (e.g. `space`, `enter`), modified key (e.g. `ctrl+d`), 2-character chord (e.g. `gg`, `]h`), or space-separated chord"
                ))
            }
        }
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.strokes.len() == 1 {
            return write!(f, "{}", self.strokes[0]);
        }

        if self.strokes.len() == 2 {
            if let (
                KeyStroke {
                    modifiers: m1,
                    code: KeyCode::Char(c1),
                },
                KeyStroke {
                    modifiers: m2,
                    code: KeyCode::Char(c2),
                },
            ) = (self.strokes[0], self.strokes[1])
            {
                if m1.is_empty() && m2.is_empty() && c1 != '+' && c2 != '+' {
                    let mut compact = String::with_capacity(c1.len_utf8() + c2.len_utf8());
                    compact.push(c1);
                    compact.push(c2);
                    if parse_named_key(&compact).is_none() {
                        return f.write_str(&compact);
                    }
                }
            }
        }

        for (idx, stroke) in self.strokes.iter().enumerate() {
            if idx > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{stroke}")?;
        }
        Ok(())
    }
}

impl Serialize for KeyChord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

fn looks_like_hyphen_modifier(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.starts_with("ctrl-")
        || lower.starts_with("control-")
        || lower.starts_with("alt-")
        || lower.starts_with("meta-")
        || lower.starts_with("shift-")
}

fn parse_single_stroke(token: &str) -> Result<KeyStroke, String> {
    if token.is_empty() {
        return Err("keystroke cannot be empty".to_owned());
    }

    // Handle literal `+` key when unmodified.
    if token == "+" {
        return Ok(KeyStroke::char('+'));
    }

    // Handle trailing literal `+` with modifiers like `ctrl++` or `ctrl+shift++`.
    let (prefix_parts, key_part) = if let Some(prefix) = token.strip_suffix("++") {
        (prefix.split('+').collect::<Vec<_>>(), "+")
    } else if token.contains('+') {
        let mut parts: Vec<&str> = token.split('+').collect();
        let Some(last) = parts.pop() else {
            return Err(format!("invalid keystroke `{token}`"));
        };
        (parts, last)
    } else {
        (Vec::new(), token)
    };

    if key_part.is_empty() {
        return Err(format!(
            "invalid keystroke `{token}`; missing base key after `+`"
        ));
    }

    let mut modifiers = KeyModifiers::NONE;
    for raw_mod in prefix_parts {
        if raw_mod.is_empty() {
            return Err(format!(
                "invalid keystroke `{token}`; empty modifier segment"
            ));
        }
        match raw_mod.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                if modifiers.ctrl {
                    return Err(format!(
                        "invalid keystroke `{token}`; duplicate `ctrl` modifier"
                    ));
                }
                modifiers.ctrl = true;
            }
            "alt" | "meta" => {
                if modifiers.alt {
                    return Err(format!(
                        "invalid keystroke `{token}`; duplicate `alt` modifier"
                    ));
                }
                modifiers.alt = true;
            }
            "shift" => {
                if modifiers.shift {
                    return Err(format!(
                        "invalid keystroke `{token}`; duplicate `shift` modifier"
                    ));
                }
                modifiers.shift = true;
            }
            other => {
                return Err(format!(
                    "invalid modifier `{other}` in keystroke `{token}`; expected `ctrl`, `alt`, or `shift`"
                ));
            }
        }
    }

    let code = if let Some(named) = parse_named_key(key_part) {
        named
    } else {
        let mut chars = key_part.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) => KeyCode::Char(ch),
            _ => {
                return Err(format!("unknown key `{key_part}` in keystroke `{token}`"));
            }
        }
    };

    Ok(normalize_stroke(KeyStroke { modifiers, code }))
}

fn normalize_stroke(mut stroke: KeyStroke) -> KeyStroke {
    // Normalize `shift+tab` -> `backtab`.
    if stroke.code == KeyCode::Tab && stroke.modifiers.shift {
        stroke.code = KeyCode::BackTab;
        stroke.modifiers.shift = false;
    }

    // Normalize character casing so `G` and `shift+g` compare equal, while `ctrl+D` normalizes
    // to `ctrl+d` unless `shift` is explicitly combined with `ctrl`/`alt`.
    if let KeyCode::Char(ch) = stroke.code {
        if !stroke.modifiers.ctrl && !stroke.modifiers.alt {
            if stroke.modifiers.shift && ch.is_ascii_lowercase() {
                stroke.code = KeyCode::Char(ch.to_ascii_uppercase());
                stroke.modifiers.shift = false;
            } else if stroke.modifiers.shift && ch.is_ascii_uppercase() {
                stroke.modifiers.shift = false;
            }
        } else if ch.is_ascii_uppercase() {
            stroke.code = KeyCode::Char(ch.to_ascii_lowercase());
        }
    }

    stroke
}

fn parse_named_key(token: &str) -> Option<KeyCode> {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "space" | "spc" => Some(KeyCode::Space),
        "enter" | "return" | "cr" => Some(KeyCode::Enter),
        "esc" | "escape" => Some(KeyCode::Esc),
        "tab" => Some(KeyCode::Tab),
        "backtab" => Some(KeyCode::BackTab),
        "backspace" | "bs" => Some(KeyCode::Backspace),
        "delete" | "del" => Some(KeyCode::Delete),
        "insert" | "ins" => Some(KeyCode::Insert),
        "up" => Some(KeyCode::Up),
        "down" => Some(KeyCode::Down),
        "left" => Some(KeyCode::Left),
        "right" => Some(KeyCode::Right),
        "home" => Some(KeyCode::Home),
        "end" => Some(KeyCode::End),
        "pageup" | "pgup" => Some(KeyCode::PageUp),
        "pagedown" | "pgdn" => Some(KeyCode::PageDown),
        _ => {
            let digits = lower.strip_prefix('f')?;
            let num: u8 = digits.parse().ok()?;
            if (1..=12).contains(&num) {
                Some(KeyCode::F(num))
            } else {
                None
            }
        }
    }
}

/// Resolved `[keybindings]` configuration mapping every [`KeyAction`] to a conflict-free [`KeyChord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeybindingsConfig {
    bindings: BTreeMap<KeyAction, KeyChord>,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        let mut bindings = BTreeMap::new();
        for &action in KeyAction::ALL {
            let chord = action
                .default_binding_str()
                .parse::<KeyChord>()
                .unwrap_or_else(|err| unreachable!("invalid built-in default keybinding: {err}"));
            bindings.insert(action, chord);
        }
        Self { bindings }
    }
}

impl KeybindingsConfig {
    /// Returns the active key chord bound to `action`.
    #[must_use]
    pub fn get(&self, action: KeyAction) -> &KeyChord {
        self.bindings
            .get(&action)
            .unwrap_or_else(|| unreachable!("all KeyAction variants are pre-populated"))
    }

    /// Returns the complete map of actions to their active key chords.
    #[must_use]
    pub const fn bindings(&self) -> &BTreeMap<KeyAction, KeyChord> {
        &self.bindings
    }
}

/// Tracks keybindings together with their originating [`ConfigSource`] across layers so
/// final conflict diagnostics point to the file that introduced a collision.
#[derive(Debug)]
pub(crate) struct KeybindingsBuilder {
    entries: BTreeMap<KeyAction, (KeyChord, ConfigSource, usize)>,
    layer_seq: usize,
}

impl KeybindingsBuilder {
    pub(crate) fn new() -> Self {
        let defaults = KeybindingsConfig::default();
        let entries = defaults
            .bindings
            .into_iter()
            .map(|(action, chord)| (action, (chord, ConfigSource::Defaults, 0)))
            .collect();
        Self {
            entries,
            layer_seq: 0,
        }
    }

    pub(crate) fn merge_raw(
        &mut self,
        raw: BTreeMap<String, String>,
        source: &ConfigSource,
    ) -> Result<(), ConfigError> {
        self.layer_seq += 1;
        let seq = self.layer_seq;
        for (raw_action, raw_chord) in raw {
            let action =
                raw_action
                    .parse::<KeyAction>()
                    .map_err(|()| ConfigError::UnknownKeyAction {
                        origin: source.clone(),
                        action: raw_action.clone(),
                    })?;
            let field = format!("keybindings.{raw_action}");
            let chord = KeyChord::parse_with_context(&raw_chord, source, &field)?;
            self.entries.insert(action, (chord, source.clone(), seq));
        }
        Ok(())
    }

    pub(crate) fn build(self) -> Result<KeybindingsConfig, ConfigError> {
        let items: Vec<(KeyAction, &KeyChord, &ConfigSource, usize)> = self
            .entries
            .iter()
            .map(|(&action, (chord, source, seq))| (action, chord, source, *seq))
            .collect();

        for (i, &(action_a, chord_a, source_a, seq_a)) in items.iter().enumerate() {
            for &(action_b, chord_b, source_b, seq_b) in items.iter().skip(i + 1) {
                let conflict = if chord_a == chord_b {
                    Some((KeyConflictKind::Duplicate, KeyConflictKind::Duplicate))
                } else if chord_a.is_strict_prefix_of(chord_b) {
                    Some((
                        KeyConflictKind::PrefixOfOther,
                        KeyConflictKind::PrefixedByOther,
                    ))
                } else if chord_b.is_strict_prefix_of(chord_a) {
                    Some((
                        KeyConflictKind::PrefixedByOther,
                        KeyConflictKind::PrefixOfOther,
                    ))
                } else {
                    None
                };

                if let Some((kind_for_a, kind_for_b)) = conflict {
                    // Attribute the conflict to the higher-precedence (later) layer so the user
                    // sees the exact file/action that broke the keymap.
                    if seq_b >= seq_a {
                        return Err(ConfigError::KeybindingConflict {
                            origin: source_b.clone(),
                            action: action_b,
                            binding: chord_b.to_string(),
                            conflicts_with: action_a,
                            other_binding: chord_a.to_string(),
                            kind: kind_for_b,
                        });
                    }
                    return Err(ConfigError::KeybindingConflict {
                        origin: source_a.clone(),
                        action: action_a,
                        binding: chord_a.to_string(),
                        conflicts_with: action_b,
                        other_binding: chord_b.to_string(),
                        kind: kind_for_a,
                    });
                }
            }
        }

        let bindings = self
            .entries
            .into_iter()
            .map(|(action, (chord, _, _))| (action, chord))
            .collect();
        Ok(KeybindingsConfig { bindings })
    }
}

#[cfg(test)]
mod tests {
    use super::{KeyAction, KeyChord, KeyCode, KeyModifiers, KeyStroke, KeybindingsBuilder};

    #[test]
    fn default_keybindings_are_valid_and_conflict_free() {
        let config = KeybindingsBuilder::new().build().unwrap();
        assert_eq!(config.bindings().len(), KeyAction::ALL.len());
        assert_eq!(config.get(KeyAction::NextHunk).to_string(), "]h");
        assert_eq!(config.get(KeyAction::NextSymbol).to_string(), "]m");
        assert_eq!(config.get(KeyAction::PrevSymbol).to_string(), "[m");
        assert_eq!(config.get(KeyAction::NextFile).to_string(), "]f");
        assert_eq!(config.get(KeyAction::PrevFile).to_string(), "[f");
        assert_eq!(config.get(KeyAction::HalfPageDown).to_string(), "ctrl+d");
        assert_eq!(config.get(KeyAction::Top).to_string(), "gg");
        assert_eq!(config.get(KeyAction::CenterView).to_string(), "zz");
        assert_eq!(config.get(KeyAction::TopView).to_string(), "zt");
        assert_eq!(config.get(KeyAction::BottomView).to_string(), "zb");
        assert_eq!(config.get(KeyAction::ScrollLeft).to_string(), "h");
        assert_eq!(config.get(KeyAction::ScrollRight).to_string(), "l");
        assert_eq!(config.get(KeyAction::ScrollLineStart).to_string(), "0");
        assert_eq!(config.get(KeyAction::ScrollLineEnd).to_string(), "$");
        assert_eq!(config.get(KeyAction::FocusSidebar).to_string(), "ctrl+h");
        assert_eq!(config.get(KeyAction::FocusDiff).to_string(), "ctrl+l");
        assert_eq!(config.get(KeyAction::SearchBackward).to_string(), "\\");
        assert_eq!(config.get(KeyAction::NextUnreviewed).to_string(), "space");
        assert_eq!(config.get(KeyAction::ToggleTests).to_string(), "t");
        assert_eq!(config.get(KeyAction::ToggleMechanical).to_string(), "m");
        assert_eq!(config.get(KeyAction::ToggleSidebar).to_string(), "s");
        assert_eq!(
            "toggle_tests".parse::<KeyAction>(),
            Ok(KeyAction::ToggleTests)
        );
        assert_eq!(config.get(KeyAction::SidebarGrow).to_string(), ">");
        assert_eq!(config.get(KeyAction::SidebarShrink).to_string(), "<");
        assert_eq!(config.get(KeyAction::ToggleLineNumbers).to_string(), "#");
        assert_eq!(config.get(KeyAction::ToggleDiffLayout).to_string(), "S");
        assert_eq!(config.get(KeyAction::ToggleStructuralDiff).to_string(), "T");
        assert_eq!(
            "toggle_sidebar".parse::<KeyAction>(),
            Ok(KeyAction::ToggleSidebar)
        );
        assert_eq!(
            "sidebar_grow".parse::<KeyAction>(),
            Ok(KeyAction::SidebarGrow)
        );
        assert_eq!(
            "sidebar_shrink".parse::<KeyAction>(),
            Ok(KeyAction::SidebarShrink)
        );
        assert_eq!(
            "toggle_line_numbers".parse::<KeyAction>(),
            Ok(KeyAction::ToggleLineNumbers)
        );
        assert_eq!(
            "toggle_diff_layout".parse::<KeyAction>(),
            Ok(KeyAction::ToggleDiffLayout)
        );
        assert_eq!(
            "toggle_structural_diff".parse::<KeyAction>(),
            Ok(KeyAction::ToggleStructuralDiff)
        );
        assert_eq!(
            "next_symbol".parse::<KeyAction>(),
            Ok(KeyAction::NextSymbol)
        );
        assert_eq!(
            "prev_symbol".parse::<KeyAction>(),
            Ok(KeyAction::PrevSymbol)
        );
        for &action in KeyAction::ALL {
            assert_eq!(action.as_str().parse::<KeyAction>(), Ok(action));
        }
    }

    #[test]
    fn parses_single_modified_named_and_chord_keybindings() {
        assert_eq!(
            "ctrl+d".parse::<KeyChord>().unwrap().strokes(),
            &[KeyStroke {
                modifiers: KeyModifiers {
                    ctrl: true,
                    alt: false,
                    shift: false,
                },
                code: KeyCode::Char('d'),
            }]
        );
        assert_eq!(
            "G".parse::<KeyChord>().unwrap(),
            "shift+g".parse::<KeyChord>().unwrap()
        );
        assert_eq!(
            "gg".parse::<KeyChord>().unwrap(),
            "g g".parse::<KeyChord>().unwrap()
        );
        assert_eq!(
            "shift+tab".parse::<KeyChord>().unwrap(),
            "backtab".parse::<KeyChord>().unwrap()
        );
        assert_eq!("ctrl++".parse::<KeyChord>().unwrap().to_string(), "ctrl++");
        assert_eq!(
            "space f".parse::<KeyChord>().unwrap().to_string(),
            "space f"
        );

        // 2-character chords containing `+` parse cleanly and round-trip without ambiguity.
        for (input, expected_display) in [
            ("++", "+ +"),
            ("+h", "+ h"),
            ("g+", "g +"),
            ("u p", "u p"),
            ("c r", "c r"),
            ("f 1", "f 1"),
        ] {
            let chord = input.parse::<KeyChord>().unwrap();
            assert_eq!(chord.to_string(), expected_display);
            assert_eq!(expected_display.parse::<KeyChord>().unwrap(), chord);
        }
    }

    #[test]
    fn rejects_invalid_keybinding_strings() {
        for bad in [
            "",
            "   ",
            "ctrl-d",
            "spcae",
            "ctrl+",
            "ctrl+ctrl+d",
            "meta+foo+x",
            "f13",
            "a\nb",
        ] {
            assert!(
                bad.parse::<KeyChord>().is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }
}
