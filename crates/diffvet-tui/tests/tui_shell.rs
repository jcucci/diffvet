//! Integration and Ratatui `TestBackend` rendering tests for `diffvet-tui`.

use std::fmt::Write as _;
use std::path::Path;

use diffvet_core::{
    CheckpointResolution, Config, DiffSet, FileDiff, FileStatus, KeyCode, KeyModifiers, KeyStroke,
    ResolutionSummary, RuleEngine, parse_unified_diff,
};
use diffvet_tui::{ActiveOverlay, AppState, FocusPane, HunkReviewState, ReviewSessionInput};
use ratatui::style::Color;

#[path = "common/cell_search.rs"]
mod cell_search;
mod common;

#[cfg(test)]
mod helpers {
    use std::time::Duration;

    use diffvet_core::{Config, DiffSet, RuleEngine, parse_unified_diff};
    use diffvet_tui::{AppState, ReviewSessionInput};

    pub fn sample_multi_lane_patch() -> &'static str {
        concat!(
            "diff --git a/Cargo.toml b/Cargo.toml\n",
            "index 1111111..2222222 100644\n",
            "--- a/Cargo.toml\n",
            "+++ b/Cargo.toml\n",
            "@@ -1,4 +1,4 @@\n",
            " [package]\n",
            " name = \"demo\"\n",
            "-version = \"0.1.0\"\n",
            "+version = \"0.2.0\"\n",
            " edition = \"2024\"\n",
            "diff --git a/src/service.rs b/src/service.rs\n",
            "index 3333333..4444444 100644\n",
            "--- a/src/service.rs\n",
            "+++ b/src/service.rs\n",
            "@@ -1,3 +1,4 @@ fn compute()\n",
            " fn compute(x: i32) -> i32 {\n",
            "-    x + 1\n",
            "+    let doubled = x * 2;\n",
            "+    doubled + 1\n",
            " }\n",
            "@@ -20,3 +21,4 @@ fn helper()\n",
            " fn helper(y: i32) -> i32 {\n",
            "-    y\n",
            "+    let adj = y + 3;\n",
            "+    adj\n",
            " }\n",
            "diff --git a/src/auth.rs b/src/auth.rs\n",
            "index 5555555..6666666 100644\n",
            "--- a/src/auth.rs\n",
            "+++ b/src/auth.rs\n",
            "@@ -1,3 +1,4 @@ fn verify()\n",
            " fn verify(token: &str) -> bool {\n",
            "-    !token.is_empty()\n",
            "+    todo!(\"replace with signature check\");\n",
            "+    !token.is_empty()\n",
            " }\n",
            "@@ -12,2 +13,4 @@ fn refresh()\n",
            " fn refresh() {\n",
            "+    let refreshed = true;\n",
            "+    let _ = refreshed;\n",
            " }\n",
        )
    }

    pub fn build_state_with_config(config: Config) -> AppState {
        let files = parse_unified_diff(sample_multi_lane_patch().as_bytes()).unwrap();
        let diff = DiffSet::new("working tree", None, files);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
        state.set_elapsed_override(Duration::from_secs(102)); // 01:42
        state
    }
}

use cell_search::find_substring_cell_pos;
use common::{buffer_to_text, render_to_buffer};
use helpers::build_state_with_config;

#[test]
fn renders_budget_header_risk_lanes_diff_pane_and_footer_at_80x24_and_120x36() {
    let mut state = build_state_with_config(Config::default());

    for (w, h) in [(80, 24), (120, 36)] {
        let buf = render_to_buffer(&mut state, w, h);
        let text = buffer_to_text(&buf);

        // Compact Review Budget header.
        assert!(text.contains("diffvet review"), "screen:\n{text}");
        assert!(text.contains("working tree"), "screen:\n{text}");
        assert!(text.contains("01:42"), "screen:\n{text}");
        assert!(text.contains("3 files"), "screen:\n{text}");
        assert!(text.contains("mech"), "screen:\n{text}");
        assert!(text.contains("Unreviewed: 5/5"), "screen:\n{text}");
        assert!(text.contains("1W"), "screen:\n{text}");

        // Risk-grouped sidebar with all three lanes in priority order.
        let flagged_pos = text.find("Flagged").expect("Flagged lane missing");
        let core_pos = text.find("Core Logic").expect("Core Logic lane missing");
        let mech_pos = text.find("Mechanical").expect("Mechanical lane missing");
        assert!(
            flagged_pos < core_pos && core_pos < mech_pos,
            "lanes should appear in Flagged -> Core Logic -> Mechanical order:\n{text}"
        );
        assert!(text.contains("auth.rs"), "screen:\n{text}");
        assert!(text.contains("service.rs"), "screen:\n{text}");
        assert!(text.contains("Cargo.toml"), "screen:\n{text}");

        // Diff pane shows hunk header, line numbers, diff lines, and inline smell finding.
        assert!(text.contains("@@ -1,3 +1,4 @@"), "screen:\n{text}");
        assert!(text.contains("todo!(\"replace"), "screen:\n{text}");
        assert!(text.contains("[WARN]"), "screen:\n{text}");

        // Footer shows focus badge, theme preset, and active default bindings.
        assert!(text.contains("DIFF"), "screen:\n{text}");
        assert!(text.contains("theme: ansi"), "screen:\n{text}");
        assert!(text.contains("j/k"), "screen:\n{text}");
        assert!(text.contains("]h/[h"), "screen:\n{text}");
    }
}

#[test]
fn switching_theme_presets_and_token_overrides_updates_rendered_cell_colors() {
    // 1. Default `ansi` theme inherits terminal background (`Color::Reset`) and ANSI green/red.
    let mut ansi_state = build_state_with_config(Config::default());
    let ansi_buf = render_to_buffer(&mut ansi_state, 100, 28);
    assert_eq!(ansi_buf[(0, 0)].bg, Color::Reset);
    let (add_x, add_y) =
        find_substring_cell_pos(&ansi_buf, "+    todo!").expect("added line in ansi buffer");
    assert_eq!(ansi_buf[(add_x, add_y)].fg, Color::Green);

    // 2. Built-in `catppuccin` preset applies Mocha RGB palette.
    let cat_cfg =
        Config::from_toml_str("[theme]\npreset = \"catppuccin\"\n", Path::new("c.toml")).unwrap();
    let mut cat_state = build_state_with_config(cat_cfg);
    let cat_buf = render_to_buffer(&mut cat_state, 100, 28);
    assert_eq!(cat_buf[(0, 0)].bg, Color::Rgb(0x1e, 0x1e, 0x2e));
    let (cx, cy) =
        find_substring_cell_pos(&cat_buf, "+    todo!").expect("added line in catppuccin buffer");
    assert_eq!(cat_buf[(cx, cy)].fg, Color::Rgb(0xa6, 0xe3, 0xa1));

    // 3. Built-in `tokyo-night`, `dark`, and `light` presets apply distinct backgrounds.
    let tokyo_cfg =
        Config::from_toml_str("[theme]\npreset = \"tokyo-night\"\n", Path::new("t.toml")).unwrap();
    let mut tokyo_state = build_state_with_config(tokyo_cfg);
    let tokyo_buf = render_to_buffer(&mut tokyo_state, 100, 28);
    assert_eq!(tokyo_buf[(0, 0)].bg, Color::Rgb(0x1a, 0x1b, 0x26));

    let light_cfg =
        Config::from_toml_str("[theme]\npreset = \"light\"\n", Path::new("l.toml")).unwrap();
    let mut light_state = build_state_with_config(light_cfg);
    let light_buf = render_to_buffer(&mut light_state, 100, 28);
    assert_eq!(light_buf[(0, 0)].bg, Color::Rgb(0xff, 0xff, 0xff));

    // 4. Per-token TOML overrides (hex, 256-color index, ANSI name) override preset tokens.
    let custom_cfg = Config::from_toml_str(
        r##"
[theme]
preset = "dark"
diff_add_fg = "#11ee22"
diff_del_fg = 196
smell_warn = "bright-magenta"
"##,
        Path::new("custom.toml"),
    )
    .unwrap();
    let mut custom_state = build_state_with_config(custom_cfg);
    let custom_buf = render_to_buffer(&mut custom_state, 100, 28);
    assert_eq!(custom_buf[(0, 0)].bg, Color::Rgb(0x0d, 0x11, 0x17));

    let (ax, ay) =
        find_substring_cell_pos(&custom_buf, "+    todo!").expect("added line in custom buffer");
    assert_eq!(custom_buf[(ax, ay)].fg, Color::Rgb(0x11, 0xee, 0x22));

    let (dx, dy) = find_substring_cell_pos(&custom_buf, "-    !token.is_empty()")
        .expect("removed line in custom buffer");
    assert_eq!(custom_buf[(dx, dy)].fg, Color::Indexed(196));

    let (wx, wy) =
        find_substring_cell_pos(&custom_buf, "[WARN]").expect("warn badge in custom buffer");
    assert_eq!(custom_buf[(wx, wy)].fg, Color::LightMagenta);
}

#[test]
fn navigation_transitions_cover_lines_hunks_sidebar_mechanical_toggle_and_chords() {
    let mut state = build_state_with_config(Config::default());

    // Initially focused on Diff pane with highest-risk Flagged file (`src/auth.rs`) selected.
    assert_eq!(state.focus(), FocusPane::Diff);
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/auth.rs")
    );
    assert_eq!(state.diff_view().cursor, 0);

    // `j` / `k` move line-by-line in the diff pane.
    state.handle_key_stroke(KeyStroke::char('j'));
    state.handle_key_stroke(KeyStroke::char('j'));
    assert_eq!(state.diff_view().cursor, 2);
    state.handle_key_stroke(KeyStroke::char('k'));
    assert_eq!(state.diff_view().cursor, 1);

    // `]h` jumps to hunk 2 in `src/auth.rs`.
    state.handle_key_stroke(KeyStroke::char(']'));
    assert!(state.dispatcher().has_pending());
    let pending_buf = render_to_buffer(&mut state, 100, 24);
    assert!(buffer_to_text(&pending_buf).contains("Chord: ]…"));
    state.handle_key_stroke(KeyStroke::char('h'));
    assert!(!state.dispatcher().has_pending());
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));

    // `n` advances past hunk 2 of `src/auth.rs` smoothly into the next file (`src/service.rs`).
    state.handle_key_stroke(KeyStroke::char('n'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(0));

    // `p` jumps back to the previous file (`src/auth.rs`, last hunk).
    state.handle_key_stroke(KeyStroke::char('p'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/auth.rs")
    );
    assert_eq!(state.diff_view().active_hunk_index(), Some(1));

    // `G` jumps to bottom, `gg` jumps to top.
    state.handle_key_stroke(KeyStroke::char('G'));
    assert_eq!(
        state.diff_view().cursor,
        state.diff_view().rows.len().saturating_sub(1)
    );
    state.handle_key_stroke(KeyStroke::char('g'));
    state.handle_key_stroke(KeyStroke::char('g'));
    assert_eq!(state.diff_view().cursor, 0);

    // `Tab` focuses Sidebar; `j` moves to `src/service.rs`, `j` moves to `Cargo.toml`.
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Tab,
    });
    assert_eq!(state.focus(), FocusPane::Sidebar);
    state.handle_key_stroke(KeyStroke::char('j'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
    state.handle_key_stroke(KeyStroke::char('j'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("Cargo.toml")
    );

    // `m` hides Mechanical lane and falls back cleanly from `Cargo.toml` to `src/service.rs`.
    state.handle_key_stroke(KeyStroke::char('m'));
    assert!(!state.show_mechanical());
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
    let hidden_buf = render_to_buffer(&mut state, 100, 24);
    let hidden_text = buffer_to_text(&hidden_buf);
    assert!(hidden_text.contains("(1 hidden)"), "screen:\n{hidden_text}");

    // `m` again reveals Mechanical lane.
    state.handle_key_stroke(KeyStroke::char('m'));
    assert!(state.show_mechanical());

    // Mark first hunk of `src/auth.rs` approved and verify header unreviewed count drops to 4/5.
    let first_hunk_id = state.report().files[0].hunks[0].hunk_id.clone();
    state.set_hunk_state(first_hunk_id, HunkReviewState::Approved);
    assert_eq!(state.remaining_unreviewed_hunks(), 4);
    let prog_buf = render_to_buffer(&mut state, 100, 24);
    let prog_text = buffer_to_text(&prog_buf);
    assert!(
        prog_text.contains("Unreviewed: 4/5"),
        "screen:\n{prog_text}"
    );
    assert!(prog_text.contains("◐"), "screen:\n{prog_text}");
}

#[test]
fn remapped_keybindings_work_end_to_end_and_update_help_overlay_and_footer() {
    let config = Config::from_toml_str(
        r#"
[keybindings]
next_hunk = "ctrl+n"
prev_hunk = "ctrl+p"
help = "f1"
quit = "ctrl+q"
toggle_mechanical = "space m"
next_unreviewed = "enter"
"#,
        Path::new("custom-keys.toml"),
    )
    .unwrap();

    let mut state = build_state_with_config(config);

    // Footer reflects remapped bindings rather than defaults.
    let main_buf = render_to_buffer(&mut state, 110, 24);
    let main_text = buffer_to_text(&main_buf);
    assert!(
        main_text.contains("ctrl+n/ctrl+p hunk"),
        "screen:\n{main_text}"
    );
    assert!(main_text.contains("space m mech"), "screen:\n{main_text}");
    assert!(main_text.contains("f1 help"), "screen:\n{main_text}");
    assert!(main_text.contains("ctrl+q quit"), "screen:\n{main_text}");

    // Old `?` no longer opens help; old `q` no longer quits.
    state.handle_key_stroke(KeyStroke::char('?'));
    assert_eq!(state.overlay(), ActiveOverlay::None);
    state.handle_key_stroke(KeyStroke::char('q'));
    assert!(!state.should_quit());

    // Remapped `f1` opens Help Overlay, which dynamically displays custom bindings.
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::F(1),
    });
    assert_eq!(state.overlay(), ActiveOverlay::Help { scroll: 0 });

    let help_buf = render_to_buffer(&mut state, 80, 24);
    let help_text = buffer_to_text(&help_buf);
    assert!(
        help_text.contains("Keybindings Help (Esc or `f1` to close)"),
        "help:\n{help_text}"
    );
    assert!(help_text.contains("ctrl+n"), "help:\n{help_text}");
    assert!(help_text.contains("ctrl+p"), "help:\n{help_text}");

    // Scrolling inside Help Overlay reaches the bottom section (`View & Session`).
    state.handle_key_stroke(KeyStroke::char('G'));
    let scrolled_help = buffer_to_text(&render_to_buffer(&mut state, 80, 26));
    assert!(scrolled_help.contains("space m"), "help:\n{scrolled_help}");
    assert!(scrolled_help.contains("ctrl+q"), "help:\n{scrolled_help}");

    // `Esc` closes Help Overlay; remapped `space m` toggles Mechanical; `ctrl+q` quits.
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Esc,
    });
    assert_eq!(state.overlay(), ActiveOverlay::None);

    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Space,
    });
    state.handle_key_stroke(KeyStroke::char('m'));
    assert!(!state.show_mechanical());

    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('q'),
    });
    assert!(state.should_quit());
}

#[test]
fn handles_empty_diffs_binary_files_tiny_terminals_and_checkpoint_header() {
    // 1. Empty diff renders cleanly.
    let empty_diff = DiffSet::new("working tree", None, Vec::new());
    let empty_report =
        RuleEngine::with_all_defaults().analyze_report(&empty_diff, &Config::default());
    let mut empty_state = AppState::new(ReviewSessionInput::new(
        empty_diff,
        empty_report,
        Config::default(),
    ));
    let empty_text = buffer_to_text(&render_to_buffer(&mut empty_state, 80, 24));
    assert!(empty_text.contains("No changes to review"));
    assert!(empty_text.contains("Working tree is clean"));

    // 2. Binary file + round-2 CheckpointResolution badge renders cleanly even on tiny terminals.
    let binary_diff = DiffSet::new(
        "since checkpoint cp-001",
        None,
        vec![FileDiff::new(
            Path::new("assets/logo.png").to_path_buf(),
            None,
            FileStatus::Binary,
            Vec::new(),
        )],
    );
    let binary_report =
        RuleEngine::with_all_defaults().analyze_report(&binary_diff, &Config::default());
    let resolution = CheckpointResolution {
        checkpoint_id: "cp-001".to_owned(),
        checkpoint_tree_sha: "abcdef123456".to_owned(),
        checkpoint_created_at: "2026-12-14T22:00:00Z".to_owned(),
        checkpoint_branch: Some("main".to_owned()),
        checkpoint_head_sha: Some("1234567890ab".to_owned()),
        findings: Vec::new(),
        comments: Vec::new(),
        summary: ResolutionSummary {
            total: 3,
            resolved: 2,
            modified: 1,
            unchanged: 0,
        },
    };
    let mut bin_state = AppState::new(
        ReviewSessionInput::new(binary_diff, binary_report, Config::default())
            .with_checkpoint_resolution(resolution),
    );
    let bin_text = buffer_to_text(&render_to_buffer(&mut bin_state, 80, 24));
    assert!(
        bin_text.contains("round-2 (2/3 resolved)"),
        "screen:\n{bin_text}"
    );
    assert!(
        bin_text.contains("Binary file changed"),
        "screen:\n{bin_text}"
    );

    // Ultra-small terminals never panic.
    for (w, h) in [(30, 8), (10, 4), (1, 1)] {
        let _ = render_to_buffer(&mut bin_state, w, h);
    }

    // `Ctrl+C` exits even while Help Overlay is open.
    bin_state.handle_key_stroke(KeyStroke::char('?'));
    assert!(matches!(bin_state.overlay(), ActiveOverlay::Help { .. }));
    bin_state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('c'),
    });
    assert!(bin_state.should_quit());
}

#[test]
fn supports_page_scrolling_next_unreviewed_and_line_number_modes() {
    // Build a tall single-file diff to verify smooth viewport scrolling with `ctrl+d`/`ctrl+u`.
    let mut patch = String::from(
        "diff --git a/src/long.rs b/src/long.rs\n--- a/src/long.rs\n+++ b/src/long.rs\n@@ -1,2 +1,42 @@\n fn long_fn() {\n",
    );
    for i in 1..=40 {
        let _ = writeln!(patch, "+    let line_{i} = {i};");
    }
    patch.push_str(" }\n");

    let files = match parse_unified_diff(patch.as_bytes()) {
        Ok(files) => files,
        Err(err) => unreachable!("valid static unified diff fixture: {err}"),
    };
    let diff = DiffSet::new("working tree", None, files);
    let config =
        Config::from_toml_str("[ui]\nline_numbers = \"absolute\"\n", Path::new("u.toml")).unwrap();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));

    let initial = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(initial.contains("line_1 = 1"), "screen:\n{initial}");
    assert!(!initial.contains("line_35 = 35"), "screen:\n{initial}");

    // Half-page down scrolls viewport smoothly.
    let ctrl_d = KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('d'),
    };
    let ctrl_u = KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('u'),
    };
    state.handle_key_stroke(ctrl_d);
    state.handle_key_stroke(ctrl_d);
    state.handle_key_stroke(ctrl_d);
    let scrolled = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(state.diff_view().scroll_offset > 0);
    assert!(scrolled.contains("line_25 = 25"), "screen:\n{scrolled}");

    state.handle_key_stroke(ctrl_u);
    state.handle_key_stroke(ctrl_u);
    state.handle_key_stroke(ctrl_u);
    let back_top = buffer_to_text(&render_to_buffer(&mut state, 80, 24));
    assert!(back_top.contains("line_1 = 1"), "screen:\n{back_top}");

    // `Off` mode hides the `│` line-number gutter cleanly; `Relative` mode renders cleanly.
    for mode in ["off", "relative", "hybrid"] {
        let cfg = Config::from_toml_str(
            &format!("[ui]\nline_numbers = \"{mode}\"\n"),
            Path::new("m.toml"),
        )
        .unwrap();
        let mut s = build_state_with_config(cfg);
        let txt = buffer_to_text(&render_to_buffer(&mut s, 80, 24));
        assert!(txt.contains("todo!(\"replace"), "mode={mode}:\n{txt}");
    }

    // `Space` (`NextUnreviewed`) skips approved hunks and jumps directly to the next unreviewed hunk.
    let mut multi = build_state_with_config(Config::default());
    let auth_hunk0 = multi.report().files[0].hunks[0].hunk_id.clone();
    let auth_hunk1 = multi.report().files[0].hunks[1].hunk_id.clone();
    multi.set_hunk_state(auth_hunk0, HunkReviewState::Approved);
    multi.set_hunk_state(auth_hunk1, HunkReviewState::Approved);
    multi.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Space,
    });
    assert_eq!(
        multi.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
    assert_eq!(multi.diff_view().active_hunk_index(), Some(0));
}

#[test]
fn regression_tiny_help_overlay_narrow_focus_and_remapped_builtins() {
    // 1. Help Overlay on tiny terminals (<38 cols / <12 rows) never panics in `centered_rect`.
    let mut state = build_state_with_config(Config::default());
    state.handle_key_stroke(KeyStroke::char('?'));
    assert!(matches!(state.overlay(), ActiveOverlay::Help { .. }));
    for (w, h) in [(37, 11), (20, 10), (10, 4), (2, 2), (1, 1)] {
        let _ = render_to_buffer(&mut state, w, h);
    }
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Esc,
    });

    // 2. Ultra-narrow terminal (<46 cols) renders the focused pane (Sidebar vs Diff).
    let narrow_diff = buffer_to_text(&render_to_buffer(&mut state, 40, 20));
    assert!(narrow_diff.contains("src/auth.rs"), "diff:\n{narrow_diff}");
    assert!(!narrow_diff.contains("Files (3)"), "diff:\n{narrow_diff}");

    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Tab,
    });
    assert_eq!(state.focus(), FocusPane::Sidebar);
    let narrow_sidebar = buffer_to_text(&render_to_buffer(&mut state, 40, 20));
    assert!(
        narrow_sidebar.contains("Files (3)"),
        "sidebar:\n{narrow_sidebar}"
    );
    assert!(
        narrow_sidebar.contains("Flagged"),
        "sidebar:\n{narrow_sidebar}"
    );

    // 3. `ctrl+shift+c` works as a custom binding without triggering force-quit, and claiming
    //    `tab`/`enter` hides conflicting built-in controls from help & footer.
    let custom_cfg = Config::from_toml_str(
        r#"
[keybindings]
toggle_mechanical = "ctrl+shift+c"
next_unreviewed = "enter"
help = "tab"
"#,
        Path::new("builtins.toml"),
    )
    .unwrap();
    let mut custom_state = build_state_with_config(custom_cfg);
    custom_state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: true,
        },
        code: KeyCode::Char('c'),
    });
    assert!(!custom_state.should_quit());
    assert!(!custom_state.show_mechanical());

    let footer_text = buffer_to_text(&render_to_buffer(&mut custom_state, 100, 24));
    assert!(
        footer_text.contains("ctrl+h/ctrl+l pane"),
        "expected ctrl+h/ctrl+l pane hint when Tab is claimed:\n{footer_text}"
    );
    assert!(
        footer_text.contains("tab help"),
        "expected remapped tab help hint:\n{footer_text}"
    );

    let help_groups = custom_state.keymap().help_groups();
    let builtin_group = help_groups
        .iter()
        .find(|g| g.title == "Built-in Controls")
        .unwrap();
    assert!(
        !builtin_group.entries.iter().any(|e| e.binding == "Enter"),
        "claimed Enter should not appear as built-in control"
    );
    assert!(
        !builtin_group.entries.iter().any(|e| e.binding == "Tab"),
        "claimed Tab should be omitted from built-in controls"
    );
    let nav_group = help_groups
        .iter()
        .find(|g| g.title == "Navigation")
        .unwrap();
    assert!(
        nav_group.entries.iter().any(|e| e.binding == "ctrl+h")
            && nav_group.entries.iter().any(|e| e.binding == "ctrl+l"),
        "Navigation help group should expose ctrl+h and ctrl+l pane focus actions"
    );
}

#[test]
fn regression_sanitizes_control_escapes_and_anchors_replacement_hunk_findings() {
    // Replacement hunk anchors added-line finding under the `+` line, not the `-` line,
    // and strips raw ANSI escape / CR control chars from untrusted diff content.
    let escape_patch = concat!(
        "diff --git a/src/日本語_module.rs b/src/日本語_module.rs\n",
        "--- a/src/日本語_module.rs\n",
        "+++ b/src/日本語_module.rs\n",
        "@@ -1,3 +1,3 @@\n",
        " fn check() {\n",
        "-    let old_val = 1;\n",
        "+    todo!(\"\x1b[31mINJECTED\x1b[0m\r\");\n",
        " }\n",
    );
    let files = parse_unified_diff(escape_patch.as_bytes()).unwrap();
    let diff = DiffSet::new("working tree", None, files);
    let config = Config::default();
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    let mut esc_state = AppState::new(ReviewSessionInput::new(diff, report, config));

    // Verify finding sits right after the Added line, not the Removed line.
    let rows = &esc_state.diff_view().rows;
    let removed_pos = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                diffvet_tui::DiffRow::DiffLine {
                    kind: diffvet_core::DiffLineKind::Removed,
                    ..
                }
            )
        })
        .unwrap();
    let added_pos = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                diffvet_tui::DiffRow::DiffLine {
                    kind: diffvet_core::DiffLineKind::Added,
                    ..
                }
            )
        })
        .unwrap();
    let finding_pos = rows
        .iter()
        .position(|r| matches!(r, diffvet_tui::DiffRow::InlineFinding { .. }))
        .unwrap();
    assert!(
        removed_pos < added_pos && finding_pos == added_pos + 1,
        "expected finding right after added line ({added_pos}), got {finding_pos}"
    );

    // Rendered cells contain zero raw ESC or CR control bytes and render CJK path cleanly.
    let buf = render_to_buffer(&mut esc_state, 80, 24);
    let rendered = buffer_to_text(&buf);
    assert!(
        !rendered.contains('\x1b') && !rendered.contains('\r'),
        "control characters leaked into buffer:\n{rendered}"
    );
    assert!(rendered.contains("INJECTED"), "screen:\n{rendered}");
    assert!(rendered.contains("日本語"), "screen:\n{rendered}");
}

#[test]
fn supports_rounded_and_configurable_borders_pane_spacing_and_readable_cursor_hunk_header() {
    // 1. Default config uses rounded corners (`╭`/`╮`) and breathing space between panes.
    let mut default_state = build_state_with_config(Config::default());
    let text_80 = buffer_to_text(&render_to_buffer(&mut default_state, 80, 24));
    assert!(
        text_80.contains("╮ ╭"),
        "expected 1-col pane gap at 80w:\n{text_80}"
    );
    let text_120 = buffer_to_text(&render_to_buffer(&mut default_state, 120, 30));
    assert!(
        text_120.contains("╮  ╭"),
        "expected 2-col pane gap at 120w:\n{text_120}"
    );

    // 2. Configurable `[ui].border_style` supports plain, double, and thick corners.
    for (style, expected_corner) in [("plain", "┌"), ("double", "╔"), ("thick", "┏")] {
        let cfg = Config::from_toml_str(
            &format!("[ui]\nborder_style = \"{style}\"\n"),
            Path::new("borders.toml"),
        )
        .unwrap();
        let mut s = build_state_with_config(cfg);
        let txt = buffer_to_text(&render_to_buffer(&mut s, 80, 24));
        assert!(
            txt.contains(expected_corner),
            "expected `{expected_corner}` for border_style={style}:\n{txt}"
        );
    }
    assert!(
        Config::from_toml_str("[ui]\nborder_style = \"dotted\"\n", Path::new("bad.toml")).is_err()
    );

    // 3. First row (active cursor hunk header) always has distinct fg != bg across every preset.
    for preset in ["ansi", "dark", "light", "catppuccin", "tokyo-night"] {
        let cfg = Config::from_toml_str(
            &format!("[theme]\npreset = \"{preset}\"\n"),
            Path::new("preset.toml"),
        )
        .unwrap();
        let mut s = build_state_with_config(cfg);
        let buf = render_to_buffer(&mut s, 100, 24);
        let (hx, hy) =
            find_substring_cell_pos(&buf, "@@ -1,3 +1,4 @@").expect("cursor hunk header");
        let cell = &buf[(hx, hy)];
        assert_ne!(
            cell.fg, cell.bg,
            "preset `{preset}` rendered unreadable cursor hunk header with fg == bg == {:?}",
            cell.fg
        );
    }
}

fn make_four_group_state(config: Config) -> AppState {
    let patch = concat!(
        "diff --git a/Cargo.toml b/Cargo.toml\n",
        "index 1111111..2222222 100644\n",
        "--- a/Cargo.toml\n",
        "+++ b/Cargo.toml\n",
        "@@ -1,4 +1,4 @@\n",
        " [package]\n",
        " name = \"demo\"\n",
        "-version = \"0.1.0\"\n",
        "+version = \"0.2.0\"\n",
        " edition = \"2024\"\n",
        "diff --git a/tests/math_test.rs b/tests/math_test.rs\n",
        "index 7777777..8888888 100644\n",
        "--- a/tests/math_test.rs\n",
        "+++ b/tests/math_test.rs\n",
        "@@ -1,3 +1,4 @@\n",
        " #[test]\n",
        " fn checks_add() {\n",
        "     assert_eq!(1 + 1, 2);\n",
        "+    assert_eq!(2 + 2, 4);\n",
        " }\n",
        "diff --git a/src/service.rs b/src/service.rs\n",
        "index 3333333..4444444 100644\n",
        "--- a/src/service.rs\n",
        "+++ b/src/service.rs\n",
        "@@ -1,3 +1,4 @@ fn compute()\n",
        " fn compute(x: i32) -> i32 {\n",
        "-    x + 1\n",
        "+    let doubled = x * 2;\n",
        "+    doubled + 1\n",
        " }\n",
        "diff --git a/src/auth.rs b/src/auth.rs\n",
        "index 5555555..6666666 100644\n",
        "--- a/src/auth.rs\n",
        "+++ b/src/auth.rs\n",
        "@@ -1,3 +1,4 @@ fn verify()\n",
        " fn verify(token: &str) -> bool {\n",
        "-    !token.is_empty()\n",
        "+    to",
        "do!(\"replace with signature check\");\n",
        "+    !token.is_empty()\n",
        " }\n",
    );
    let files = match parse_unified_diff(patch.as_bytes()) {
        Ok(files) => files,
        Err(err) => unreachable!("valid static unified diff fixture: {err}"),
    };
    let diff = DiffSet::new("working tree", None, files);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

#[test]
fn dedicated_tests_group_renders_expanded_toggles_cleanly_and_advances_in_order() {
    // 1. Sidebar renders Flagged -> Core Logic -> Tests -> Mechanical, expanded by default.
    let mut state = make_four_group_state(Config::default());
    assert!(state.show_tests());
    assert!(state.show_mechanical());
    let text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    let flagged_pos = text.find("▼ Flagged (1)").expect("Flagged header");
    let core_pos = text.find("▼ Core Logic (1)").expect("Core Logic header");
    let tests_pos = text.find("▼ Tests (1)").expect("Tests header");
    let mech_pos = text.find("▼ Mechanical (1)").expect("Mechanical header");
    assert!(flagged_pos < core_pos && core_pos < tests_pos && tests_pos < mech_pos);
    assert!(text.contains("math_test.rs"), "screen:\n{text}");

    // 2. `n` / `p` traverse Flagged -> Core Logic -> Tests -> Mechanical.
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/auth.rs")
    );
    state.handle_key_stroke(KeyStroke::char('n'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("src/service.rs")
    );
    state.handle_key_stroke(KeyStroke::char('n'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("tests/math_test.rs")
    );
    let tests_pane_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(tests_pane_text.contains("[Tests]"), "{tests_pane_text}");
    state.handle_key_stroke(KeyStroke::char('n'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("Cargo.toml")
    );
    state.handle_key_stroke(KeyStroke::char('p'));
    assert_eq!(
        state.selected_file_analysis().unwrap().path,
        Path::new("tests/math_test.rs")
    );

    // 3. `t` collapses/expands Tests cleanly while keeping Mechanical visible.
    state.handle_key_stroke(KeyStroke::char('t'));
    assert!(!state.show_tests());
    assert!(state.show_mechanical());
    let collapsed_text = buffer_to_text(&render_to_buffer(&mut state, 100, 28));
    assert!(collapsed_text.contains("▶ Tests (1 hidden)"));
    assert!(!collapsed_text.contains("math_test.rs"));
    state.handle_key_stroke(KeyStroke::char('t'));
    assert!(state.show_tests());

    // 4. `a` approve-and-advance walks Flagged -> Core Logic -> Tests -> Mechanical.
    let mut advance = make_four_group_state(Config::default());
    for expected in [
        "src/auth.rs",
        "src/service.rs",
        "tests/math_test.rs",
        "Cargo.toml",
    ] {
        assert_eq!(
            advance.selected_file_analysis().unwrap().path,
            Path::new(expected)
        );
        advance.handle_key_stroke(KeyStroke::char('a'));
    }
}

#[test]
fn dedicated_tests_group_styles_all_five_presets_and_supports_theme_and_keymap_overrides() {
    for (preset, expected_fg) in [
        ("ansi", Color::Magenta),
        ("dark", Color::Rgb(0xbc, 0x8c, 0xff)),
        ("light", Color::Rgb(0x82, 0x50, 0xdf)),
        ("catppuccin", Color::Rgb(0xcb, 0xa6, 0xf7)),
        ("tokyo-night", Color::Rgb(0xbb, 0x9a, 0xf7)),
    ] {
        let cfg = Config::from_toml_str(
            &format!("[theme]\npreset = \"{preset}\"\n"),
            Path::new("preset.toml"),
        )
        .unwrap();
        let mut s = make_four_group_state(cfg);
        let b = render_to_buffer(&mut s, 100, 28);
        let (tx, ty) = find_substring_cell_pos(&b, "▼ Tests").expect("Tests header in buffer");
        assert_eq!(b[(tx, ty)].fg, expected_fg, "preset `{preset}`");
    }

    let custom_cfg = Config::from_toml_str(
        "[theme]\npreset = \"dark\"\nlane_tests = \"#39c5cf\"\n[keybindings]\ntoggle_tests = \"alt+t\"\n",
        Path::new("custom-tests.toml"),
    )
    .unwrap();
    let mut custom_state = make_four_group_state(custom_cfg);
    let custom_buf = render_to_buffer(&mut custom_state, 100, 28);
    let (cx, cy) = find_substring_cell_pos(&custom_buf, "▼ Tests").expect("Tests header");
    assert_eq!(custom_buf[(cx, cy)].fg, Color::Rgb(0x39, 0xc5, 0xcf));
    custom_state.handle_key_stroke(KeyStroke::char('?'));
    let help_text = buffer_to_text(&render_to_buffer(&mut custom_state, 100, 80));
    assert!(
        help_text.contains("alt+t") && help_text.contains("Toggle Tests group"),
        "help overlay should show remapped toggle_tests:\n{help_text}"
    );
    custom_state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Esc,
    });
    custom_state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: false,
            alt: true,
            shift: false,
        },
        code: KeyCode::Char('t'),
    });
    assert!(!custom_state.show_tests());
}

#[cfg(test)]
mod status_indicator_helpers {
    use std::path::PathBuf;

    use diffvet_core::{
        Config, DiffLayout, DiffSet, FileDiff, FileStatus, KeyStroke, RuleEngine, ThemePreset,
        parse_unified_diff,
    };
    use diffvet_tui::{AppState, ResolvedTheme, ReviewSessionInput};
    use ratatui::buffer::Buffer;
    use ratatui::style::{Modifier, Style};

    use super::{buffer_to_text, find_substring_cell_pos, render_to_buffer};

    pub fn build_all_statuses_state(config: Config) -> AppState {
        let patch = concat!(
            "diff --git a/src/new_module.rs b/src/new_module.rs\n",
            "new file mode 100644\n",
            "index 0000000..1111111\n",
            "--- /dev/null\n",
            "+++ b/src/new_module.rs\n",
            "@@ -0,0 +1,3 @@\n",
            "+pub fn greet(name: &str) -> String {\n",
            "+    format!(\"hi {name}\")\n",
            "+}\n",
            "diff --git a/src/existing.rs b/src/existing.rs\n",
            "index 2222222..3333333 100644\n",
            "--- a/src/existing.rs\n",
            "+++ b/src/existing.rs\n",
            "@@ -1,3 +1,3 @@\n",
            " pub fn calc(x: i32) -> i32 {\n",
            "-    x + 1\n",
            "+    x * 2\n",
            " }\n",
            "diff --git a/src/obsolete.rs b/src/obsolete.rs\n",
            "deleted file mode 100644\n",
            "index 4444444..0000000\n",
            "--- a/src/obsolete.rs\n",
            "+++ /dev/null\n",
            "@@ -1,3 +0,0 @@\n",
            "-pub fn legacy() -> i32 {\n",
            "-    42\n",
            "-}\n",
            "diff --git a/src/old_name.rs b/src/renamed.rs\n",
            "similarity index 80%\n",
            "rename from src/old_name.rs\n",
            "rename to src/renamed.rs\n",
            "--- a/src/old_name.rs\n",
            "+++ b/src/renamed.rs\n",
            "@@ -1,3 +1,3 @@\n",
            " pub fn helper() -> i32 {\n",
            "-    1\n",
            "+    2\n",
            " }\n",
        );

        let mut files = parse_unified_diff(patch.as_bytes()).unwrap();
        for file in &mut files {
            match file.path.to_str() {
                Some("src/new_module.rs") => file.set_contents(
                    None,
                    Some(
                        b"pub fn greet(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n"
                            .to_vec(),
                    ),
                ),
                Some("src/existing.rs") => file.set_contents(
                    Some(b"pub fn calc(x: i32) -> i32 {\n    x + 1\n}\n".to_vec()),
                    Some(b"pub fn calc(x: i32) -> i32 {\n    x * 2\n}\n".to_vec()),
                ),
                Some("src/obsolete.rs") => file.set_contents(
                    Some(b"pub fn legacy() -> i32 {\n    42\n}\n".to_vec()),
                    None,
                ),
                Some("src/renamed.rs") => file.set_contents(
                    Some(b"pub fn helper() -> i32 {\n    1\n}\n".to_vec()),
                    Some(b"pub fn helper() -> i32 {\n    2\n}\n".to_vec()),
                ),
                _ => {}
            }
        }
        files.push(FileDiff::new(
            PathBuf::from("assets/icon.png"),
            None,
            FileStatus::Binary,
            Vec::new(),
        ));

        let diff = DiffSet::new("working tree", None, files);
        let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
        AppState::new(ReviewSessionInput::new(diff, report, config))
    }

    fn assert_title_tag_style(buf: &Buffer, title_needle: &str, expected: Style, context: &str) {
        let (tx, ty) = find_substring_cell_pos(buf, title_needle)
            .unwrap_or_else(|| panic!("{context}: missing title tag `{title_needle}`"));
        let cell = &buf[(tx + 1, ty)];
        assert_eq!(Some(cell.fg), expected.fg, "{context}: title fg mismatch");
        assert_eq!(
            cell.modifier.contains(Modifier::BOLD),
            expected.add_modifier.contains(Modifier::BOLD),
            "{context}: title bold mismatch"
        );
    }

    fn assert_sidebar_status_cells(
        buf: &Buffer,
        sidebar_needle: &str,
        status: FileStatus,
        theme: &ResolvedTheme,
        preset: ThemePreset,
    ) {
        let expected_sel = theme.selected_file_status_style(status);
        let (sx, sy) = find_substring_cell_pos(buf, sidebar_needle).expect("selected sidebar row");
        let sel_cell = &buf[(sx + 2, sy)];
        assert_eq!(
            Some(sel_cell.fg),
            expected_sel.fg,
            "preset={preset:?} status={status:?} selected sidebar fg"
        );
        assert_eq!(
            Some(sel_cell.bg),
            expected_sel.bg,
            "preset={preset:?} status={status:?} selected sidebar bg"
        );
        assert_ne!(
            sel_cell.fg, sel_cell.bg,
            "preset={preset:?} status={status:?} selected sidebar contrast"
        );

        let (unsel_needle, unsel_status) = if status == FileStatus::Added {
            ("○ D obsolete.rs", FileStatus::Deleted)
        } else {
            ("○ A new_module.rs", FileStatus::Added)
        };
        let (ux, uy) = find_substring_cell_pos(buf, unsel_needle).expect("unselected sidebar row");
        let unsel_cell = &buf[(ux + 2, uy)];
        let expected_unsel = theme.file_status_style(unsel_status);
        assert_eq!(
            Some(unsel_cell.fg),
            expected_unsel.fg,
            "preset={preset:?} unselected {unsel_status:?} sidebar fg"
        );
        assert!(
            unsel_cell.modifier.contains(Modifier::BOLD),
            "preset={preset:?} unselected {unsel_status:?} should be bold"
        );
    }

    pub fn assert_selected_file_status_across_modes(
        state: &mut AppState,
        theme: &ResolvedTheme,
        preset: ThemePreset,
    ) {
        let status = state
            .selected_file_analysis()
            .expect("selected file")
            .status;
        let (sidebar_needle, title_needle) = match status {
            FileStatus::Added => ("○ A new_module.rs", "[A]"),
            FileStatus::Modified => ("○ M existing.rs", "[M]"),
            FileStatus::Deleted => ("○ D obsolete.rs", "[D]"),
            FileStatus::Renamed => ("○ R renamed.rs", "[R]"),
            FileStatus::Binary => ("· B icon.png", "[BIN]"),
            _ => unreachable!("unexpected FileStatus variant"),
        };
        let expected_title = theme.file_status_style(status);

        // 1. Unified mode + sidebar selected/unselected cell verification.
        let unified_buf = render_to_buffer(state, 140, 28);
        assert_sidebar_status_cells(&unified_buf, sidebar_needle, status, theme, preset);
        assert_title_tag_style(
            &unified_buf,
            title_needle,
            expected_title,
            &format!("preset={preset:?} status={status:?} unified"),
        );

        // 2. Side-by-side split mode (`S`).
        state.handle_key_stroke(KeyStroke::char('S'));
        assert_eq!(state.diff_layout(), DiffLayout::SideBySide);
        let split_buf = render_to_buffer(state, 140, 28);
        let split_text = buffer_to_text(&split_buf);
        assert!(
            split_text.contains("[SPLIT]"),
            "preset={preset:?} status={status:?} missing [SPLIT] badge:\n{split_text}"
        );
        assert_title_tag_style(
            &split_buf,
            title_needle,
            expected_title,
            &format!("preset={preset:?} status={status:?} split"),
        );

        // 3. Structural tree-diff mode (`T`).
        state.handle_key_stroke(KeyStroke::char('T'));
        assert!(state.is_structural_diff_mode());
        let tree_buf = render_to_buffer(state, 140, 28);
        let tree_text = buffer_to_text(&tree_buf);
        assert!(
            tree_text.contains("[TREE"),
            "preset={preset:?} status={status:?} missing [TREE] badge:\n{tree_text}"
        );
        assert_title_tag_style(
            &tree_buf,
            title_needle,
            expected_title,
            &format!("preset={preset:?} status={status:?} structural"),
        );

        // Restore unified non-structural mode before advancing to the next file.
        state.handle_key_stroke(KeyStroke::char('T'));
        state.handle_key_stroke(KeyStroke::char('S'));
        assert!(!state.is_structural_diff_mode());
        assert_eq!(state.diff_layout(), DiffLayout::Unified);
    }
}

#[test]
fn renders_compact_color_coded_file_status_indicators_across_modes_and_presets() {
    use diffvet_core::ThemePreset;
    use diffvet_tui::ResolvedTheme;
    use status_indicator_helpers::{
        assert_selected_file_status_across_modes, build_all_statuses_state,
    };

    for preset in [
        ThemePreset::Ansi,
        ThemePreset::Dark,
        ThemePreset::Light,
        ThemePreset::Catppuccin,
        ThemePreset::TokyoNight,
    ] {
        let mut cfg = Config::default();
        cfg.theme.preset = preset;
        let theme = ResolvedTheme::from_config(&cfg.theme);
        let mut state = build_all_statuses_state(cfg);

        // Focus sidebar so we can step through every file and verify both selected and unselected
        // sidebar rows alongside the diff pane title.
        state.handle_key_stroke(KeyStroke {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Tab,
        });
        assert_eq!(state.focus(), FocusPane::Sidebar);

        let file_count = state.report().files.len();
        assert_eq!(file_count, 5);

        // Verify all 5 status indicators appear in the sidebar on the initial frame.
        let initial_buf = render_to_buffer(&mut state, 140, 28);
        let initial_text = buffer_to_text(&initial_buf);
        for needle in [
            "○ A new_module.rs",
            "○ M existing.rs",
            "○ D obsolete.rs",
            "○ R renamed.rs",
            "· B icon.png",
        ] {
            assert!(
                initial_text.contains(needle),
                "preset={preset:?} missing sidebar row `{needle}`:\n{initial_text}"
            );
        }

        for step in 0..file_count {
            if step > 0 {
                state.handle_key_stroke(KeyStroke::char('j'));
            }
            assert_selected_file_status_across_modes(&mut state, &theme, preset);
        }
    }
}
