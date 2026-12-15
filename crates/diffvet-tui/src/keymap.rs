//! Action-based keybinding resolver, multi-key chord dispatcher, and dynamic help/hint generator.
//!
//! Consumes [`diffvet_core::KeybindingsConfig`] directly so single keys, modifier keys
//! (`ctrl+d`, `alt+j`), and multi-key chords (`gg`, `]h`, `space f`) dispatch identically to
//! layered TOML configuration and dynamically drive both the `?` Help Overlay and status footer.

use std::collections::BTreeMap;
use std::fmt;

use crossterm::event::{
    KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
};
use diffvet_core::{KeyAction, KeyChord, KeyCode, KeyModifiers, KeyStroke, KeybindingsConfig};

/// Validation error returned when constructing a [`Keymap`] directly from conflicting bindings.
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
            (KeyAction::NextHunk, "Jump to next hunk"),
            (KeyAction::PrevHunk, "Jump to previous hunk"),
            (KeyAction::HalfPageDown, "Scroll down half page"),
            (KeyAction::HalfPageUp, "Scroll up half page"),
            (KeyAction::PageDown, "Scroll down full page"),
            (KeyAction::PageUp, "Scroll up full page"),
            (KeyAction::Top, "Jump to top of diff / file list"),
            (KeyAction::Bottom, "Jump to bottom of diff / file list"),
            (KeyAction::NextUnreviewed, "Jump to next unreviewed hunk"),
            (KeyAction::Search, "Search within diff"),
            (KeyAction::SearchNext, "Next search match (or next hunk)"),
            (KeyAction::SearchPrev, "Previous search match"),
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
            (
                KeyAction::ToggleMechanical,
                "Toggle Mechanical lane visibility",
            ),
            (
                KeyAction::ToggleLineNumbers,
                "Cycle line-number gutter mode",
            ),
            (KeyAction::ExpandContext, "Expand surrounding diff context"),
            (KeyAction::Help, "Toggle this keybindings help overlay"),
            (KeyAction::Quit, "Quit review session"),
        ];

        let mut builtin_entries = Vec::new();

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
                description: "Switch focus between Sidebar and Diff",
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
            description: "Cancel chord / close overlay",
        });
        builtin_entries.push(HelpEntry {
            action: None,
            binding: "ctrl+c".to_owned(),
            description: "Force quit review session",
        });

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
                entries: builtin_entries,
            },
        ]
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
        let mut keys = Vec::new();
        if !self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Tab,
        }) {
            keys.push("Tab");
        }
        if !self.claims_stroke(KeyStroke::char('h')) {
            keys.push("h");
        }
        if !self.claims_stroke(KeyStroke::char('l')) {
            keys.push("l");
        }
        if keys.is_empty() {
            if !self.claims_stroke(KeyStroke {
                modifiers: KeyModifiers::NONE,
                code: KeyCode::Left,
            }) && !self.claims_stroke(KeyStroke {
                modifiers: KeyModifiers::NONE,
                code: KeyCode::Right,
            }) {
                keys.push("left / right");
            } else {
                return None;
            }
        }
        Some(keys.join(" / "))
    }

    fn footer_pane_hint_key(&self) -> Option<&'static str> {
        if !self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Tab,
        }) {
            Some("Tab")
        } else if !self.claims_stroke(KeyStroke::char('h'))
            && !self.claims_stroke(KeyStroke::char('l'))
        {
            Some("h/l")
        } else if !self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Left,
        }) && !self.claims_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Right,
        }) {
            Some("←/→")
        } else {
            None
        }
    }

    /// Generates compact footer key hints dynamically reflecting the active resolved bindings.
    #[must_use]
    pub fn footer_hints(&self, help_open: bool) -> Vec<FooterHint> {
        if help_open {
            return vec![
                FooterHint {
                    keys: format!(
                        "{}/{}",
                        self.binding_label(KeyAction::LineDown),
                        self.binding_label(KeyAction::LineUp)
                    ),
                    label: "scroll",
                },
                FooterHint {
                    keys: format!("Esc/{}", self.binding_label(KeyAction::Help)),
                    label: "close help",
                },
            ];
        }

        let mut hints = vec![
            FooterHint {
                keys: format!(
                    "{}/{}",
                    self.binding_label(KeyAction::LineDown),
                    self.binding_label(KeyAction::LineUp)
                ),
                label: "move",
            },
            FooterHint {
                keys: format!(
                    "{}/{}",
                    self.binding_label(KeyAction::NextHunk),
                    self.binding_label(KeyAction::PrevHunk)
                ),
                label: "hunk",
            },
            FooterHint {
                keys: self.binding_label(KeyAction::NextUnreviewed),
                label: "next",
            },
            FooterHint {
                keys: self.binding_label(KeyAction::ToggleMechanical),
                label: "mech",
            },
        ];

        if let Some(pane_key) = self.footer_pane_hint_key() {
            hints.push(FooterHint {
                keys: pane_key.to_owned(),
                label: "pane",
            });
        }

        hints.push(FooterHint {
            keys: self.binding_label(KeyAction::Help),
            label: "help",
        });
        hints.push(FooterHint {
            keys: self.binding_label(KeyAction::Quit),
            label: "quit",
        });
        hints.push(FooterHint {
            keys: format!(
                "{}/{}",
                self.binding_label(KeyAction::ApproveHunk),
                self.binding_label(KeyAction::ApproveGroup)
            ),
            label: "approve",
        });
        hints.push(FooterHint {
            keys: format!(
                "{}/{}",
                self.binding_label(KeyAction::KeepSmell),
                self.binding_label(KeyAction::DismissSmell)
            ),
            label: "smell",
        });
        hints.push(FooterHint {
            keys: self.binding_label(KeyAction::Comment),
            label: "note",
        });
        hints.push(FooterHint {
            keys: self.binding_label(KeyAction::ExpandContext),
            label: "ctx",
        });
        hints.push(FooterHint {
            keys: self.binding_label(KeyAction::GateVerdict),
            label: "verdict",
        });

        hints
    }
}

/// Outcome of feeding a single [`KeyStroke`] into [`KeyDispatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// A configured [`KeyAction`] chord completed.
    Action(KeyAction),
    /// The input buffer is a valid prefix of one or more configured chords.
    Pending,
    /// An in-progress chord was aborted by `Esc` or a non-matching stroke.
    Cancelled,
    /// The stroke did not match any configured chord or chord prefix (buffer was empty).
    Unmatched(KeyStroke),
}

/// Stateful multi-key chord dispatcher operating against a [`Keymap`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyDispatcher {
    pending: Vec<KeyStroke>,
}

impl KeyDispatcher {
    /// Creates an idle [`KeyDispatcher`] with no buffered chord strokes.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    /// Clears any buffered chord prefix.
    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Returns `true` when waiting for the remainder of a multi-key chord.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Returns the buffered keystrokes waiting for chord completion.
    #[must_use]
    pub fn pending_strokes(&self) -> &[KeyStroke] {
        &self.pending
    }

    /// Formats the buffered chord prefix for display in the status footer (e.g., `"g…"`, `"]…"`).
    #[must_use]
    pub fn pending_display(&self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let mut out = String::new();
        for (idx, stroke) in self.pending.iter().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            out.push_str(&stroke.to_string());
        }
        out.push('…');
        Some(out)
    }

    /// Feeds `stroke` into the chord state machine using `keymap`.
    pub fn feed(&mut self, stroke: KeyStroke, keymap: &Keymap) -> DispatchOutcome {
        let had_pending = !self.pending.is_empty();

        // `Esc` always cancels an in-progress chord immediately.
        if had_pending && stroke.code == KeyCode::Esc && stroke.modifiers.is_empty() {
            self.pending.clear();
            return DispatchOutcome::Cancelled;
        }

        self.pending.push(stroke);

        if let Some(action) = keymap.exact_match(&self.pending) {
            self.pending.clear();
            return DispatchOutcome::Action(action);
        }

        if keymap.has_prefix(&self.pending) {
            return DispatchOutcome::Pending;
        }

        self.pending.clear();
        if had_pending {
            DispatchOutcome::Cancelled
        } else {
            DispatchOutcome::Unmatched(stroke)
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

    use crossterm::event::{
        KeyCode as CrosstermKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CrosstermModifiers,
    };
    use diffvet_core::{Config, KeyAction, KeyChord, KeyCode, KeyModifiers, KeyStroke};

    use super::{DispatchOutcome, KeyDispatcher, Keymap, KeymapConflictError, key_event_to_stroke};

    #[test]
    fn dispatches_single_keys_modifiers_and_multi_key_chords() {
        let keymap = Keymap::default();
        let mut dispatcher = KeyDispatcher::new();

        // Single key `j` -> LineDown.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('j'), &keymap),
            DispatchOutcome::Action(KeyAction::LineDown)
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
            DispatchOutcome::Action(KeyAction::HalfPageDown)
        );

        // Two-key chord `gg` -> Top.
        assert_eq!(
            dispatcher.feed(KeyStroke::char('g'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(dispatcher.pending_display().as_deref(), Some("g…"));
        assert_eq!(
            dispatcher.feed(KeyStroke::char('g'), &keymap),
            DispatchOutcome::Action(KeyAction::Top)
        );
        assert!(!dispatcher.has_pending());

        // Two-key chord `]h` -> NextHunk.
        assert_eq!(
            dispatcher.feed(KeyStroke::char(']'), &keymap),
            DispatchOutcome::Pending
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('h'), &keymap),
            DispatchOutcome::Action(KeyAction::NextHunk)
        );
    }

    #[test]
    fn cancels_pending_chord_on_esc_or_invalid_continuation() {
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
            dispatcher.feed(KeyStroke::char('z'), &keymap),
            DispatchOutcome::Unmatched(KeyStroke::char('z'))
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
            DispatchOutcome::Action(KeyAction::Top)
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
            DispatchOutcome::Action(KeyAction::Help)
        );
        assert_eq!(
            dispatcher.feed(KeyStroke::char('?'), &keymap),
            DispatchOutcome::Unmatched(KeyStroke::char('?'))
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
}
