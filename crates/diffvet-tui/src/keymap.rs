//! Action-based keybinding resolver, multi-key chord dispatcher, and dynamic help/hint generator.
//!
//! Consumes [`diffvet_core::KeybindingsConfig`] directly so single keys, modifier keys
//! (`ctrl+d`, `alt+j`), and multi-key chords (`gg`, `]h`, `space f`) dispatch identically to
//! layered TOML configuration and dynamically drive both the `?` Help Overlay and status footer.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
};
use diffvet_core::{KeyAction, KeyChord, KeyCode, KeyModifiers, KeyStroke, KeybindingsConfig};

/// Default timeout before an incomplete multi-key chord or numeric count prefix expires.
pub const DEFAULT_CHORD_TIMEOUT: Duration = Duration::from_millis(1000);

/// Upper bound on accumulated numeric Vim motion counts (`e.g., 10j`, `3]h`, `5000G`).
pub const MAX_MOTION_COUNT: usize = 100_000;

/// Validation error returned when constructing a [`Keymap`] directly from conflicting bindings.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapConflictError {
    /// Two actions share the exact same key chord.
    Duplicate {
        /// First action holding the chord.
        first: KeyAction,
        /// Second action attempting to bind the identical chord.
        second: KeyAction,
        /// Conflicting chord string.
        chord: String,
    },
    /// One action's chord is a strict prefix of another action's chord, making dispatch ambiguous.
    Prefix {
        /// Shorter action chord that shadows the longer chord.
        shorter: KeyAction,
        /// Shorter chord string.
        shorter_chord: String,
        /// Longer action chord rendered unreachable by `shorter`.
        longer: KeyAction,
        /// Longer chord string.
        longer_chord: String,
    },
}

impl fmt::Display for KeymapConflictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate {
                first,
                second,
                chord,
            } => write!(
                f,
                "duplicate keybinding `{chord}` shared by `{first}` and `{second}`"
            ),
            Self::Prefix {
                shorter,
                shorter_chord,
                longer,
                longer_chord,
            } => write!(
                f,
                "prefix conflict: `{shorter}` (`{shorter_chord}`) is a prefix of `{longer}` (`{longer_chord}`)"
            ),
        }
    }
}

impl std::error::Error for KeymapConflictError {}

/// Logical grouping for entries displayed in the `?` Help Overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpGroup {
    /// Section heading (e.g., `"Navigation"`, `"Review & Triage"`, `"View & Session"`).
    pub title: &'static str,
    /// Ordered entries with their resolved active key chord string.
    pub entries: Vec<HelpEntry>,
}

/// A single row in the `?` Help Overlay generated from the active [`Keymap`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpEntry {
    /// Action represented by this row (`None` for non-remappable built-in UI controls).
    pub action: Option<KeyAction>,
    /// Resolved human-readable keybinding label (e.g., `"]h"`, `"ctrl+d"`, `"gg"`).
    pub binding: String,
    /// Concise action description.
    pub description: &'static str,
}

/// A compact key/label pair rendered in the status footer reflecting active bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FooterHint {
    /// Active keybinding text (e.g., `"j/k"`, `"]h/[h"`, `"?"`).
    pub keys: String,
    /// Short action label (e.g., `"scroll"`, `"hunk"`, `"help"`).
    pub label: &'static str,
}

/// Resolved, conflict-free keymap linking [`KeyAction`] variants to [`KeyChord`] sequences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    by_action: BTreeMap<KeyAction, KeyChord>,
    by_strokes: BTreeMap<Vec<KeyStroke>, KeyAction>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::from_config(&KeybindingsConfig::default())
    }
}

impl Keymap {
    /// Builds a [`Keymap`] from a validated [`KeybindingsConfig`].
    #[must_use]
    pub fn from_config(config: &KeybindingsConfig) -> Self {
        let by_action = config.bindings().clone();
        let by_strokes = by_action
            .iter()
            .map(|(&action, chord)| (chord.strokes().to_vec(), action))
            .collect();
        Self {
            by_action,
            by_strokes,
        }
    }

    /// Builds a [`Keymap`] from an arbitrary binding map, rejecting exact duplicates and prefix
    /// conflicts so multi-key chord dispatch remains deterministic and unambiguous.
    ///
    /// Missing actions are automatically populated from [`KeybindingsConfig::default`] before
    /// conflict validation runs.
    ///
    /// # Errors
    /// Returns [`KeymapConflictError`] if any two actions share a chord or form a prefix conflict.
    pub fn try_from_overrides(
        overrides: BTreeMap<KeyAction, KeyChord>,
    ) -> Result<Self, KeymapConflictError> {
        let mut merged = KeybindingsConfig::default().bindings().clone();
        for (action, chord) in overrides {
            merged.insert(action, chord);
        }
        Self::try_from_bindings(merged)
    }

    /// Validates a complete action map for exact duplicates and strict prefix conflicts.
    ///
    /// # Errors
    /// Returns [`KeymapConflictError`] if any pair of actions conflicts.
    pub fn try_from_bindings(
        by_action: BTreeMap<KeyAction, KeyChord>,
    ) -> Result<Self, KeymapConflictError> {
        let items: Vec<(KeyAction, &KeyChord)> = by_action.iter().map(|(&a, c)| (a, c)).collect();

        for (i, &(action_a, chord_a)) in items.iter().enumerate() {
            for &(action_b, chord_b) in items.iter().skip(i + 1) {
                if chord_a == chord_b {
                    return Err(KeymapConflictError::Duplicate {
                        first: action_a,
                        second: action_b,
                        chord: chord_a.to_string(),
                    });
                }
                if chord_a.is_strict_prefix_of(chord_b) {
                    return Err(KeymapConflictError::Prefix {
                        shorter: action_a,
                        shorter_chord: chord_a.to_string(),
                        longer: action_b,
                        longer_chord: chord_b.to_string(),
                    });
                }
                if chord_b.is_strict_prefix_of(chord_a) {
                    return Err(KeymapConflictError::Prefix {
                        shorter: action_b,
                        shorter_chord: chord_b.to_string(),
                        longer: action_a,
                        longer_chord: chord_a.to_string(),
                    });
                }
            }
        }

        let by_strokes = by_action
            .iter()
            .map(|(&action, chord)| (chord.strokes().to_vec(), action))
            .collect();
        Ok(Self {
            by_action,
            by_strokes,
        })
    }

    /// Returns the active [`KeyChord`] bound to `action`, if present.
    #[must_use]
    pub fn binding_for(&self, action: KeyAction) -> Option<&KeyChord> {
        self.by_action.get(&action)
    }

    /// Returns the formatted display label for `action`'s active binding.
    #[must_use]
    pub fn binding_label(&self, action: KeyAction) -> String {
        self.binding_for(action).map_or_else(
            || action.default_binding_str().to_owned(),
            ToString::to_string,
        )
    }

    /// Returns `true` if `stroke` is bound directly or starts any configured multi-key chord.
    #[must_use]
    pub fn claims_stroke(&self, stroke: KeyStroke) -> bool {
        self.by_strokes
            .keys()
            .any(|seq| seq.first() == Some(&stroke))
    }

    /// Looks up an exact action match for `sequence`.
    #[must_use]
    pub fn exact_match(&self, sequence: &[KeyStroke]) -> Option<KeyAction> {
        self.by_strokes.get(sequence).copied()
    }

    /// Returns `true` if `prefix` is a strict prefix of at least one configured chord.
    #[must_use]
    pub fn has_prefix(&self, prefix: &[KeyStroke]) -> bool {
        !prefix.is_empty()
            && self
                .by_strokes
                .keys()
                .any(|seq| seq.len() > prefix.len() && seq.starts_with(prefix))
    }

    /// Generates structured sections for the `?` Help Overlay using active resolved bindings.
    #[must_use]
    pub fn help_groups(&self) -> Vec<HelpGroup> {
        let nav_actions = [
            (KeyAction::LineDown, "Move down one line / next file"),
            (KeyAction::LineUp, "Move up one line / previous file"),
            (KeyAction::ScrollLeft, "Scroll diff left"),
            (KeyAction::ScrollRight, "Scroll diff right"),
            (KeyAction::ScrollLineStart, "Scroll to start of line"),
            (KeyAction::ScrollLineEnd, "Scroll to end of line"),
            (KeyAction::NextHunk, "Jump to next hunk"),
            (KeyAction::PrevHunk, "Jump to previous hunk"),
            (KeyAction::NextSymbol, "Jump to next modified symbol"),
            (KeyAction::PrevSymbol, "Jump to previous modified symbol"),
            (KeyAction::NextFile, "Jump to next file"),
            (KeyAction::PrevFile, "Jump to previous file"),
            (KeyAction::HalfPageDown, "Scroll down half page"),
            (KeyAction::HalfPageUp, "Scroll up half page"),
            (KeyAction::PageDown, "Scroll down full page"),
            (KeyAction::PageUp, "Scroll up full page"),
            (KeyAction::Top, "Jump to top (or {count}gg)"),
            (KeyAction::Bottom, "Jump to bottom (or {count}G)"),
            (KeyAction::CenterView, "Center viewport on cursor line"),
            (KeyAction::TopView, "Align cursor to top of viewport"),
            (KeyAction::BottomView, "Align cursor to bottom of viewport"),
            (KeyAction::FocusSidebar, "Focus file sidebar pane"),
            (KeyAction::FocusDiff, "Focus diff viewer pane"),
            (KeyAction::NextUnreviewed, "Jump to next unreviewed hunk"),
            (KeyAction::Search, "Search forward in diff"),
            (KeyAction::SearchBackward, "Search backward in diff"),
            (KeyAction::SearchNext, "Next search match (or next hunk)"),
            (
                KeyAction::SearchPrev,
                "Previous search match (or prev hunk)",
            ),
        ];

        let triage_actions = [
            (KeyAction::ApproveHunk, "Approve current hunk & advance"),
            (KeyAction::ApproveGroup, "Approve file or Mechanical lane"),
            (KeyAction::Comment, "Add or edit line/hunk comment"),
            (KeyAction::KeepSmell, "Keep/flag smell under cursor"),
            (KeyAction::DismissSmell, "Dismiss smell under cursor"),
            (KeyAction::GateVerdict, "Open Gate Verdict screen"),
        ];

        let session_actions = [
            (KeyAction::ToggleTests, "Toggle Tests group visibility"),
            (
                KeyAction::ToggleMechanical,
                "Toggle Mechanical lane visibility",
            ),
            (KeyAction::ToggleSidebar, "Toggle file sidebar visibility"),
            (KeyAction::SidebarGrow, "Widen file sidebar pane"),
            (KeyAction::SidebarShrink, "Narrow file sidebar pane"),
            (
                KeyAction::ToggleLineNumbers,
                "Cycle line-number gutter mode",
            ),
            (
                KeyAction::ToggleDiffLayout,
                "Toggle unified / side-by-side diff layout",
            ),
            (
                KeyAction::ToggleRawDiff,
                "Toggle raw uncollapsed unified diff",
            ),
            (
                KeyAction::ToggleStructuralDiff,
                "Toggle structural tree-diff view",
            ),
            (KeyAction::ExpandContext, "Expand surrounding diff context"),
            (KeyAction::Help, "Toggle this keybindings help overlay"),
            (KeyAction::Quit, "Quit review session"),
        ];

        vec![
            HelpGroup {
                title: "Navigation",
                entries: self.build_help_entries(&nav_actions),
            },
            HelpGroup {
                title: "Review & Triage",
                entries: self.build_help_entries(&triage_actions),
            },
            HelpGroup {
                title: "View & Session",
                entries: self.build_help_entries(&session_actions),
            },
            HelpGroup {
                title: "Built-in Controls",
                entries: self.builtin_help_entries(),
            },
        ]
    }

    fn builtin_help_entries(&self) -> Vec<HelpEntry> {
        let mut builtin_entries = Vec::new();

        if ('1'..='9').any(|d| !self.claims_stroke(KeyStroke::char(d))) {
            builtin_entries.push(HelpEntry {
                action: None,
                binding: "1-9".to_owned(),
                description: "Numeric count prefix (e.g., 10j, 3]h, 150G)",
            });
        }

        // Mention `p` as a convenience previous-hunk alias only when the user has not claimed `p`.
        if !self.claims_stroke(KeyStroke::char('p')) {
            builtin_entries.push(HelpEntry {
                action: None,
                binding: "p".to_owned(),
                description: "Previous hunk (when unbound)",
            });
        }

        if let Some(pane_keys) = self.unclaimed_pane_switch_label() {
            builtin_entries.push(HelpEntry {
                action: None,
                binding: pane_keys,
                description: "Toggle focus between Sidebar and Diff",
            });
        }

        if !self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Enter,
        }) {
            builtin_entries.push(HelpEntry {
                action: None,
                binding: "Enter".to_owned(),
                description: "Open file / toggle collapsed hunk",
            });
        }

        if !self.claims_stroke(KeyStroke::char('r')) {
            builtin_entries.push(HelpEntry {
                action: None,
                binding: "r".to_owned(),
                description: "Open Round-2 checklist (`--since-last`)",
            });
        }

        builtin_entries.push(HelpEntry {
            action: None,
            binding: "Esc".to_owned(),
            description: "Cancel chord/count · clear search · close",
        });
        builtin_entries.push(HelpEntry {
            action: None,
            binding: "ctrl+c".to_owned(),
            description: "Force quit review session",
        });

        builtin_entries
    }

    fn build_help_entries(&self, items: &[(KeyAction, &'static str)]) -> Vec<HelpEntry> {
        items
            .iter()
            .map(|&(action, description)| HelpEntry {
                action: Some(action),
                binding: self.binding_label(action),
                description,
            })
            .collect()
    }

    fn unclaimed_pane_switch_label(&self) -> Option<String> {
        if self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Tab,
        }) {
            None
        } else {
            Some("Tab".to_owned())
        }
    }

    fn footer_pane_hint_key(&self) -> String {
        if self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Tab,
        }) {
            format!(
                "{}/{}",
                self.binding_label(KeyAction::FocusSidebar),
                self.binding_label(KeyAction::FocusDiff)
            )
        } else {
            "Tab".to_owned()
        }
    }

    fn single_hint(&self, action: KeyAction, label: &'static str) -> FooterHint {
        FooterHint {
            keys: self.binding_label(action),
            label,
        }
    }

    fn pair_hint(&self, first: KeyAction, second: KeyAction, label: &'static str) -> FooterHint {
        FooterHint {
            keys: format!(
                "{}/{}",
                self.binding_label(first),
                self.binding_label(second)
            ),
            label,
        }
    }

    /// Generates compact footer key hints dynamically reflecting the active resolved bindings.
    #[must_use]
    pub fn footer_hints(&self, help_open: bool) -> Vec<FooterHint> {
        if help_open {
            return vec![
                self.pair_hint(KeyAction::LineDown, KeyAction::LineUp, "scroll"),
                FooterHint {
                    keys: format!("Esc/{}", self.binding_label(KeyAction::Help)),
                    label: "close help",
                },
            ];
        }

        vec![
            self.pair_hint(KeyAction::LineDown, KeyAction::LineUp, "move"),
            self.pair_hint(KeyAction::NextHunk, KeyAction::PrevHunk, "hunk"),
            self.single_hint(KeyAction::NextUnreviewed, "next"),
            self.single_hint(KeyAction::ToggleTests, "tests"),
            self.single_hint(KeyAction::ToggleMechanical, "mech"),
            FooterHint {
                keys: self.footer_pane_hint_key(),
                label: "pane",
            },
            self.single_hint(KeyAction::Help, "help"),
            self.single_hint(KeyAction::Quit, "quit"),
            self.single_hint(KeyAction::Search, "search"),
            self.pair_hint(KeyAction::ApproveHunk, KeyAction::ApproveGroup, "approve"),
            self.pair_hint(KeyAction::KeepSmell, KeyAction::DismissSmell, "smell"),
            self.single_hint(KeyAction::Comment, "note"),
            self.single_hint(KeyAction::ExpandContext, "ctx"),
            self.single_hint(KeyAction::GateVerdict, "verdict"),
            self.single_hint(KeyAction::ToggleSidebar, "sidebar"),
            self.single_hint(KeyAction::ToggleDiffLayout, "split"),
            self.single_hint(KeyAction::ToggleRawDiff, "raw"),
            self.single_hint(KeyAction::ToggleStructuralDiff, "tree"),
            self.pair_hint(KeyAction::NextSymbol, KeyAction::PrevSymbol, "symbol"),
        ]
    }
}

/// Outcome of feeding a single [`KeyStroke`] into [`KeyDispatcher`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// A configured [`KeyAction`] chord completed, optionally preceded by a Vim numeric count.
    Action {
        /// Resolved action to execute.
        action: KeyAction,
        /// Optional numeric count prefix (e.g., `Some(10)` for `10j`, `Some(3)` for `3]h`).
        count: Option<usize>,
    },
    /// The input buffer holds a pending numeric count prefix and/or partial multi-key chord.
    Pending,
    /// An in-progress chord or count was aborted by `Esc` or a non-matching stroke.
    Cancelled,
    /// The stroke did not match any configured chord or chord prefix (no chord was pending).
    /// Carries any accumulated count prefix so built-in navigation aliases (e.g. `3p`, `5↓`)
    /// can honor counts cleanly.
    Unmatched {
        /// The unmatched keystroke.
        stroke: KeyStroke,
        /// Optional numeric count prefix that preceded `stroke`.
        count: Option<usize>,
    },
}

/// Stateful multi-key chord and numeric count-prefix dispatcher operating against a [`Keymap`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyDispatcher {
    pending: Vec<KeyStroke>,
    pending_count: Option<usize>,
    last_input_at: Option<Instant>,
    timeout: Duration,
}

impl Default for KeyDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyDispatcher {
    /// Creates an idle [`KeyDispatcher`] using [`DEFAULT_CHORD_TIMEOUT`].
    #[must_use]
    pub const fn new() -> Self {
        Self::with_timeout(DEFAULT_CHORD_TIMEOUT)
    }

    /// Creates an idle [`KeyDispatcher`] with a custom pending chord/count `timeout`.
    #[must_use]
    pub const fn with_timeout(timeout: Duration) -> Self {
        Self {
            pending: Vec::new(),
            pending_count: None,
            last_input_at: None,
            timeout,
        }
    }

    /// Clears any buffered chord prefix and numeric count.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.pending_count = None;
        self.last_input_at = None;
    }

    /// Returns `true` when waiting for the remainder of a multi-key chord or numeric count.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || self.pending_count.is_some()
    }

    /// Returns `true` when waiting specifically for the remainder of a multi-key chord.
    #[must_use]
    pub fn has_pending_chord(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Returns the buffered keystrokes waiting for chord completion.
    #[must_use]
    pub fn pending_strokes(&self) -> &[KeyStroke] {
        &self.pending
    }

    /// Returns the buffered numeric count prefix, if any.
    #[must_use]
    pub const fn pending_count(&self) -> Option<usize> {
        self.pending_count
    }

    /// Returns the configured chord/count inactivity timeout.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Returns `true` if buffered chord/count input has exceeded [`Self::timeout`] at `now`.
    #[must_use]
    pub fn is_timed_out(&self, now: Instant) -> bool {
        self.has_pending()
            && self
                .last_input_at
                .is_some_and(|last| now.saturating_duration_since(last) >= self.timeout)
    }

    /// Clears buffered chord/count input if it has timed out at `now`, returning `true` if cleared.
    pub fn expire_if_timed_out(&mut self, now: Instant) -> bool {
        if self.is_timed_out(now) {
            self.clear();
            true
        } else {
            false
        }
    }

    /// Formats the buffered count and/or chord prefix for status bar display
    /// (e.g., `"g…"`, `"]…"`, `"10…"`, `"3]…"`).
    #[must_use]
    pub fn pending_display(&self) -> Option<String> {
        if !self.has_pending() {
            return None;
        }
        let mut out = String::new();
        if let Some(count) = self.pending_count {
            out.push_str(&count.to_string());
        }
        for (idx, stroke) in self.pending.iter().enumerate() {
            let formatted = stroke.to_string();
            if idx > 0 || (self.pending_count.is_some() && formatted.chars().count() > 1) {
                out.push(' ');
            }
            out.push_str(&formatted);
        }
        out.push('…');
        Some(out)
    }

    /// Feeds `stroke` into the chord/count state machine using `keymap` at [`Instant::now`].
    pub fn feed(&mut self, stroke: KeyStroke, keymap: &Keymap) -> DispatchOutcome {
        self.feed_at(stroke, keymap, Instant::now())
    }

    /// Feeds `stroke` into the chord/count state machine using `keymap` at timestamp `now`.
    pub fn feed_at(&mut self, stroke: KeyStroke, keymap: &Keymap, now: Instant) -> DispatchOutcome {
        if self.is_timed_out(now) {
            self.clear();
        }

        let had_pending_chord = !self.pending.is_empty();
        let had_pending = had_pending_chord || self.pending_count.is_some();

        // `Esc` always cancels an in-progress chord or count immediately.
        if had_pending && stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            self.clear();
            return DispatchOutcome::Cancelled;
        }

        // Accumulate Vim-style numeric count prefixes when not mid-chord:
        // - `1`..=`9` start (or continue) a count unless explicitly claimed in `[keybindings]`.
        // - `0` continues an active count (`10`, `200`), while bare `0` dispatches normally
        //   (`ScrollLineStart`).
        if !had_pending_chord && stroke.modifiers.is_empty() {
            match stroke.code {
                KeyCode::Char(ch @ '1'..='9')
                    if self.pending_count.is_some() || !keymap.claims_stroke(stroke) =>
                {
                    let digit = usize::from((ch as u8) - b'0');
                    let next = self
                        .pending_count
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(digit)
                        .min(MAX_MOTION_COUNT);
                    self.pending_count = Some(next);
                    self.last_input_at = Some(now);
                    return DispatchOutcome::Pending;
                }
                KeyCode::Char('0') if self.pending_count.is_some() => {
                    let next = self
                        .pending_count
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .min(MAX_MOTION_COUNT);
                    self.pending_count = Some(next);
                    self.last_input_at = Some(now);
                    return DispatchOutcome::Pending;
                }
                _ => {}
            }
        }

        self.pending.push(stroke);

        if let Some(action) = keymap.exact_match(&self.pending) {
            let count = self.pending_count.take();
            self.pending.clear();
            self.last_input_at = None;
            return DispatchOutcome::Action { action, count };
        }

        if keymap.has_prefix(&self.pending) {
            self.last_input_at = Some(now);
            return DispatchOutcome::Pending;
        }

        let count = self.pending_count.take();
        self.pending.clear();
        self.last_input_at = None;
        if had_pending_chord {
            DispatchOutcome::Cancelled
        } else {
            DispatchOutcome::Unmatched { stroke, count }
        }
    }
}

/// Converts a Crossterm [`KeyEvent`] into a normalized [`diffvet_core::KeyStroke`].
///
/// Ignores key-release events (emitted by terminals supporting Kitty keyboard protocol / Windows)
/// and normalizes shifted characters to match `diffvet-core`'s [`KeyChord`] parser.
#[must_use]
pub fn key_event_to_stroke(event: KeyEvent) -> Option<KeyStroke> {
    if event.kind == KeyEventKind::Release {
        return None;
    }

    let ctrl = event.modifiers.contains(CrosstermModifiers::CONTROL);
    let alt = event.modifiers.contains(CrosstermModifiers::ALT);
    let shift = event.modifiers.contains(CrosstermModifiers::SHIFT);

    let (code, modifiers) = match event.code {
        CrosstermKeyCode::Char(' ') => (KeyCode::Space, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Char(ch) => {
            if !ctrl && !alt {
                // Match `diffvet-core` normalization: shifted symbols (`?`, `]`, `[`, `A`, `G`)
                // carry their character identity without a redundant `shift` modifier flag.
                let normalized_ch = if shift && ch.is_ascii_lowercase() {
                    ch.to_ascii_uppercase()
                } else {
                    ch
                };
                (KeyCode::Char(normalized_ch), KeyModifiers::NONE)
            } else {
                let normalized_ch = if ch.is_ascii_uppercase() {
                    ch.to_ascii_lowercase()
                } else {
                    ch
                };
                (
                    KeyCode::Char(normalized_ch),
                    KeyModifiers { ctrl, alt, shift },
                )
            }
        }
        CrosstermKeyCode::Enter => (KeyCode::Enter, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Esc => (KeyCode::Esc, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Tab => {
            if shift {
                (
                    KeyCode::BackTab,
                    KeyModifiers {
                        ctrl,
                        alt,
                        shift: false,
                    },
                )
            } else {
                (KeyCode::Tab, KeyModifiers { ctrl, alt, shift })
            }
        }
        CrosstermKeyCode::BackTab => (
            KeyCode::BackTab,
            KeyModifiers {
                ctrl,
                alt,
                shift: false,
            },
        ),
        CrosstermKeyCode::Backspace => (KeyCode::Backspace, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Delete => (KeyCode::Delete, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Insert => (KeyCode::Insert, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Up => (KeyCode::Up, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Down => (KeyCode::Down, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Left => (KeyCode::Left, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Right => (KeyCode::Right, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::Home => (KeyCode::Home, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::End => (KeyCode::End, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::PageUp => (KeyCode::PageUp, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::PageDown => (KeyCode::PageDown, KeyModifiers { ctrl, alt, shift }),
        CrosstermKeyCode::F(n) if (1..=12).contains(&n) => {
            (KeyCode::F(n), KeyModifiers { ctrl, alt, shift })
        }
        _ => return None,
    };

    Some(KeyStroke { modifiers, code })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use crossterm::event::{
        KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
    };
    use diffvet_core::{Config, KeyAction, KeyChord, KeyCode, KeyModifiers, KeyStroke};

    use super::{
        DEFAULT_CHORD_TIMEOUT, DispatchOutcome, KeyDispatcher, Keymap, KeymapConflictError,
        MAX_MOTION_COUNT, key_event_to_stroke,
    };

    #[test]
    fn dispatches_single_keys_modifiers_and_multi_key_chords() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        // Single key `j` -> LineDown.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('j'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::LineDown,
                count: None,
            }
        );
        assert!(!dispatcher.has_pending());

        // Modified key `ctrl+d` -> HalfPageDown.
        let ctrl_d = KeyStroke {
            modifiers: KeyModifiers {
                ctrl: true,
                alt: false,
                shift: false,
            },
            code: KeyCode::Char('d'),
        };
        assert_eq!(
            dispatcher.feed(ctrl_d, &keymap),
            DispatchOutcome::Action {
                action: KeyAction::HalfPageDown,
                count: None,
            }
        );

        // Two-key chord `gg` -> Top.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('g'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(dispatcher.pending_display().as_deref(), Some("g…"));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('g'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::Top,
                count: None,
            }
        );
        assert!(!dispatcher.has_pending());

        // Two-key chord `]h` -> NextHunk, `]f` -> NextFile, `zz`/`zt`/`zb` -> viewport alignment.
        assert_eq!(
            dispatcher.feed(KeyStroke::char(']'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('h'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::NextHunk,
                count: None,
            }
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char(']'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('f'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::NextFile,
                count: None,
            }
        );
        for (second, expected) in [
            ('z', KeyAction::CenterView),
            ('t', KeyAction::TopView),
            ('b', KeyAction::BottomView),
        ] {
            assert_eq!(
                dispatcher.feed(KeyStroke::char('z'), &keymap),
                DispatchOutcome::Pending
            );
            assert_eq!(dispatcher.pending_display().as_deref(), Some("z…"));
            assert_eq!(
                dispatcher.feed(KeyStroke::char(second), &keymap),
                DispatchOutcome::Action {
                    action: expected,
                    count: None,
                }
            );
        }
    }

    #[test]
    fn accumulates_numeric_count_prefixes_and_preserves_bare_zero_motion() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        // Bare `0` dispatches `ScrollLineStart` immediately.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('0'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::ScrollLineStart,
                count: None,
            }
        );

        // `10j` accumulates count=10 then dispatches `LineDown`.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('1'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(dispatcher.pending_count(), Some(1));
        assert_eq!(dispatcher.pending_display().as_deref(), Some("1…"));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('0'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(dispatcher.pending_count(), Some(10));
        assert_eq!(dispatcher.pending_display().as_deref(), Some("10…"));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('j'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::LineDown,
                count: Some(10),
            }
        );
        assert!(!dispatcher.has_pending());

        // `3]h` combines count prefix with a two-key chord.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('3'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char(']'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(dispatcher.pending_display().as_deref(), Some("3]…"));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('h'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::NextHunk,
                count: Some(3),
            }
        );
    }

    #[test]
    fn passes_counts_through_unmatched_aliases_and_saturates_huge_counts() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        // `3p` passes count through `Unmatched` for built-in fallback aliases and clears buffer.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('3'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(dispatcher.pending_count(), Some(3));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('p'), &keymap),
            DispatchOutcome::Unmatched {
                stroke: KeyStroke::char('p'),
                count: Some(3),
            }
        );
        assert!(!dispatcher.has_pending());

        // Huge digit runs saturate cleanly at `MAX_MOTION_COUNT` and reset on dispatch.
        for _ in 0..10 {
            assert_eq!(
                dispatcher.feed(KeyStroke::char('9'), &keymap),
                DispatchOutcome::Pending
            );
        }
        assert_eq!(dispatcher.pending_count(), Some(MAX_MOTION_COUNT));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('G'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::Bottom,
                count: Some(MAX_MOTION_COUNT),
            }
        );
        assert_eq!(dispatcher.pending_count(), None);
        assert!(!dispatcher.has_pending());
    }

    #[test]
    fn expires_stale_chords_and_counts_cleanly_after_timeout() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();
        let t0 = Instant::now();

        assert_eq!(
            dispatcher.feed_at(KeyStroke::char('g'), &keymap, t0),
            DispatchOutcome::Pending
        );
        assert!(!dispatcher.expire_if_timed_out(t0 + Duration::from_millis(500)));
        assert!(dispatcher.has_pending());
        assert!(dispatcher.expire_if_timed_out(t0 + DEFAULT_CHORD_TIMEOUT));
        assert!(!dispatcher.has_pending());

        // Feeding a key after timeout clears stale count and dispatches fresh stroke cleanly.
        assert_eq!(
            dispatcher.feed_at(KeyStroke::char('5'), &keymap, t0),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed_at(
                KeyStroke::char('j'),
                &keymap,
                t0 + DEFAULT_CHORD_TIMEOUT + Duration::from_millis(50)
            ),
            DispatchOutcome::Action {
                action: KeyAction::LineDown,
                count: None,
            }
        );
    }

    #[test]
    fn cancels_pending_chord_and_count_on_esc_or_invalid_continuation() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        assert_eq!(
            dispatcher.feed(KeyStroke::char('g'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(
                KeyStroke {
                    modifiers: KeyModifiers::NONE,
                    code: KeyCode::Esc,
                },
                &keymap
            ),
            DispatchOutcome::Cancelled
        );
        assert!(!dispatcher.has_pending());

        // Count + Esc cancels cleanly.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('4'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(
                KeyStroke {
                    modifiers: KeyModifiers::NONE,
                    code: KeyCode::Esc,
                },
                &keymap
            ),
            DispatchOutcome::Cancelled
        );
        assert!(!dispatcher.has_pending());

        // Count + invalid chord continuation cancels both count and chord.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('2'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('['), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('x'), &keymap),
            DispatchOutcome::Cancelled
        );
        assert!(!dispatcher.has_pending());

        // Unmatched stroke with empty buffer returns Unmatched.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('x'), &keymap),
            DispatchOutcome::Unmatched {
                stroke: KeyStroke::char('x'),
                count: None,
            }
        );
    }

    #[test]
    fn remapped_toml_bindings_update_dispatch_help_and_footer() {
        let config = Config::from_toml_str(
            r#"
[keybindings]
next_hunk = "ctrl+n"
prev_hunk = "ctrl+p"
help = "f1"
quit = "ctrl+q"
top = "space t"
next_unreviewed = "enter"
"#,
            Path::new("config.toml"),
        )
        .unwrap();

        let keymap = Keymap::from_config(&config.keybindings);
        let mut dispatcher = KeyDispatcher::new();

        // Multi-key named chord `space t` -> Top.
        assert_eq!(
            dispatcher.feed(
                KeyStroke {
                    modifiers: KeyModifiers::NONE,
                    code: KeyCode::Space,
                },
                &keymap
            ),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('t'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::Top,
                count: None,
            }
        );

        // Remapped `f1` triggers Help; old `?` is now unmatched.
        assert_eq!(
            dispatcher.feed(
                KeyStroke {
                    modifiers: KeyModifiers::NONE,
                    code: KeyCode::F(1),
                },
                &keymap
            ),
            DispatchOutcome::Action {
                action: KeyAction::Help,
                count: None,
            }
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('?'), &keymap),
            DispatchOutcome::Unmatched {
                stroke: KeyStroke::char('?'),
                count: None,
            }
        );

        // Help groups and footer hints reflect remapped bindings dynamically.
        let help_groups = keymap.help_groups();
        let all_entries: Vec<_> = help_groups.iter().flat_map(|g| &g.entries).collect();
        assert!(
            all_entries
                .iter()
                .any(|e| e.action == Some(KeyAction::Help) && e.binding == "f1")
        );
        assert!(
            all_entries
                .iter()
                .any(|e| e.action == Some(KeyAction::Quit) && e.binding == "ctrl+q")
        );
        assert!(
            all_entries
                .iter()
                .any(|e| e.action == Some(KeyAction::NextHunk) && e.binding == "ctrl+n")
        );

        let footer = keymap.footer_hints(false);
        assert!(
            footer
                .iter()
                .any(|h| h.label == "hunk" && h.keys == "ctrl+n/ctrl+p")
        );
        assert!(footer.iter().any(|h| h.label == "help" && h.keys == "f1"));
        assert!(
            footer
                .iter()
                .any(|h| h.label == "quit" && h.keys == "ctrl+q")
        );
    }

    #[test]
    fn detects_duplicate_and_prefix_conflicts_in_keymap_builder() {
        let dup = Keymap::try_from_overrides(BTreeMap::from([(
            KeyAction::Comment,
            "a".parse::<KeyChord>().unwrap(),
        )]));
        assert!(matches!(dup, Err(KeymapConflictError::Duplicate { .. })));

        let prefix = Keymap::try_from_overrides(BTreeMap::from([(
            KeyAction::Comment,
            "g".parse::<KeyChord>().unwrap(),
        )]));
        assert!(matches!(prefix, Err(KeymapConflictError::Prefix { .. })));
    }

    #[test]
    fn normalizes_crossterm_key_events_and_ignores_releases() {
        // Shifted `?` normalizes to unmodified `Char('?')` so it matches default Help binding.
        let help_event = KeyEvent::new(CrosstermKeyCode::Char('?'), CrosstermModifiers::SHIFT);
        assert_eq!(key_event_to_stroke(help_event), Some(KeyStroke::char('?')));

        // Shifted lowercase `g` normalizes to `Char('G')`.
        let bottom_event = KeyEvent::new(CrosstermKeyCode::Char('g'), CrosstermModifiers::SHIFT);
        assert_eq!(
            key_event_to_stroke(bottom_event),
            Some(KeyStroke::char('G'))
        );

        // `Ctrl+D` normalizes to `ctrl+d`.
        let ctrl_d = KeyEvent::new(CrosstermKeyCode::Char('D'), CrosstermModifiers::CONTROL);
        assert_eq!(
            key_event_to_stroke(ctrl_d),
            Some(KeyStroke {
                modifiers: KeyModifiers {
                    ctrl: true,
                    alt: false,
                    shift: false,
                },
                code: KeyCode::Char('d'),
            })
        );

        // Space normalizes to `KeyCode::Space`.
        let space = KeyEvent::new(CrosstermKeyCode::Char(' '), CrosstermModifiers::NONE);
        assert_eq!(
            key_event_to_stroke(space),
            Some(KeyStroke {
                modifiers: KeyModifiers::NONE,
                code: KeyCode::Space,
            })
        );

        // Key release events are ignored.
        let mut release = KeyEvent::new(CrosstermKeyCode::Char('q'), CrosstermModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(key_event_to_stroke(release), None);
    }

    #[test]
    fn dispatches_sidebar_toggle_and_counted_resize_actions_and_exposes_help_entries() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        // Default `s` -> ToggleSidebar.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('s'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::ToggleSidebar,
                count: None,
            }
        );

        // Shifted Crossterm `>` / `<` normalize cleanly and honor numeric count prefixes (`5>`, `3<`).
        let grow_stroke = key_event_to_stroke(KeyEvent::new(
            CrosstermKeyCode::Char('>'),
            CrosstermModifiers::SHIFT,
        ))
        .expect("shifted `>` should normalize");
        assert_eq!(grow_stroke, KeyStroke::char('>'));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('5'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(grow_stroke, &keymap),
            DispatchOutcome::Action {
                action: KeyAction::SidebarGrow,
                count: Some(5),
            }
        );

        let shrink_stroke = key_event_to_stroke(KeyEvent::new(
            CrosstermKeyCode::Char('<'),
            CrosstermModifiers::SHIFT,
        ))
        .expect("shifted `<` should normalize");
        assert_eq!(shrink_stroke, KeyStroke::char('<'));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('3'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(shrink_stroke, &keymap),
            DispatchOutcome::Action {
                action: KeyAction::SidebarShrink,
                count: Some(3),
            }
        );

        // Help overlay exposes all three sidebar actions under "View & Session".
        let help_groups = keymap.help_groups();
        let session = help_groups
            .iter()
            .find(|g| g.title == "View & Session")
            .expect("View & Session help group");
        assert!(
            session
                .entries
                .iter()
                .any(|e| e.action == Some(KeyAction::ToggleSidebar) && e.binding == "s")
        );
        assert!(
            session
                .entries
                .iter()
                .any(|e| e.action == Some(KeyAction::SidebarGrow) && e.binding == ">")
        );
        assert!(
            session
                .entries
                .iter()
                .any(|e| e.action == Some(KeyAction::SidebarShrink) && e.binding == "<")
        );
    }

    #[test]
    fn dispatches_symbol_jump_chords_with_counts_and_exposes_help_entries() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        // `]m` -> NextSymbol, `[m` -> PrevSymbol, `2]m` -> NextSymbol with count 2.
        assert_eq!(
            dispatcher.feed(KeyStroke::char(']'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('m'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::NextSymbol,
                count: None,
            }
        );

        assert_eq!(
            dispatcher.feed(KeyStroke::char('2'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char(']'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('m'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::NextSymbol,
                count: Some(2),
            }
        );

        assert_eq!(
            dispatcher.feed(KeyStroke::char('['), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('m'), &keymap),
            DispatchOutcome::Action {
                action: KeyAction::PrevSymbol,
                count: None,
            }
        );

        let help_groups = keymap.help_groups();
        let nav = help_groups
            .iter()
            .find(|g| g.title == "Navigation")
            .expect("Navigation help group");
        assert!(
            nav.entries
                .iter()
                .any(|e| e.action == Some(KeyAction::NextSymbol) && e.binding == "]m")
        );
        assert!(
            nav.entries
                .iter()
                .any(|e| e.action == Some(KeyAction::PrevSymbol) && e.binding == "[m")
        );
    }
}
