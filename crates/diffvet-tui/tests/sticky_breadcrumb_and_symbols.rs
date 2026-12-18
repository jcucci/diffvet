//! Integration and Ratatui `TestBackend` tests for sticky enclosing-symbol breadcrumbs and
//! symbol-jump navigation (`]m` / `[m`) (#70).

mod common;

use std::path::{Path, PathBuf};

use diffvet_core::{
    Config, DiffLine, DiffLineKind, DiffSet, FileDiff, FileStatus, Hunk, HunkId, KeyAction,
    KeyCode, KeyModifiers, KeyStroke, RuleEngine, parse_unified_diff,
};
use diffvet_tui::{AppState, DiffRow, ReviewSessionInput};

use common::{buffer_to_text, render_to_buffer};

const MULTI_METHOD_BEFORE: &str = concat!(
    "const TOP_LEVEL: i32 = 0;\n",            // 1
    "\n",                                     // 2
    "struct OrderService;\n",                 // 3
    "\n",                                     // 4
    "impl OrderService {\n",                  // 5
    "    fn alpha(&self, x: i32) -> i32 {\n", // 6
    "        let a1 = x + 1;\n",              // 7
    "        let a2 = a1 + 2;\n",             // 8
    "        let a3 = a2 + 3;\n",             // 9
    "        let a4 = a3 + 4;\n",             // 10
    "        let a5 = a4 + 5;\n",             // 11
    "        let a6 = a5 + 6;\n",             // 12
    "        let a7 = a6 + 7;\n",             // 13
    "        let a8 = a7 + 8;\n",             // 14
    "        let a9 = a8 + 9;\n",             // 15
    "        a9\n",                           // 16
    "    }\n",                                // 17
    "\n",                                     // 18
    "    fn beta(&self, y: i32) -> i32 {\n",  // 19
    "        let b1 = y * 2;\n",              // 20
    "        let b2 = b1 + 1;\n",             // 21
    "        b2\n",                           // 22
    "    }\n",                                // 23
    "\n",                                     // 24
    "    fn gamma(&self, z: i32) -> i32 {\n", // 25
    "        let g1 = z - 1;\n",              // 26
    "        let g2 = g1 * 3;\n",             // 27
    "        g2\n",                           // 28
    "    }\n",                                // 29
    "}\n",                                    // 30
);

const MULTI_METHOD_AFTER: &str = concat!(
    "const TOP_LEVEL: i32 = 1;\n",            // 1
    "\n",                                     // 2
    "struct OrderService;\n",                 // 3
    "\n",                                     // 4
    "impl OrderService {\n",                  // 5
    "    fn alpha(&self, x: i32) -> i32 {\n", // 6
    "        let a1 = x + 1;\n",              // 7
    "        let a2 = a1 + 2;\n",             // 8
    "        let a3 = a2 + 3;\n",             // 9
    "        let a4 = a3 + 4;\n",             // 10
    "        let a5 = a4 + 5;\n",             // 11
    "        let a6 = a5 + 6;\n",             // 12
    "        let a7 = a6 + 7;\n",             // 13
    "        let a8 = a7 + 8;\n",             // 14
    "        let a9 = a8 + 90;\n",            // 15
    "        a9\n",                           // 16
    "    }\n",                                // 17
    "\n",                                     // 18
    "    fn beta(&self, y: i32) -> i32 {\n",  // 19
    "        let b1 = y * 20;\n",             // 20
    "        let b2 = b1 + 1;\n",             // 21
    "        b2\n",                           // 22
    "    }\n",                                // 23
    "\n",                                     // 24
    "    fn gamma(&self, z: i32) -> i32 {\n", // 25
    "        let g1 = z - 1;\n",              // 26
    "        let g2 = g1 * 30;\n",            // 27
    "        g2\n",                           // 28
    "    }\n",                                // 29
    "}\n",                                    // 30
);

fn key(ch: char) -> KeyStroke {
    KeyStroke::char(ch)
}

fn alt(ch: char) -> KeyStroke {
    KeyStroke {
        modifiers: KeyModifiers {
            ctrl: false,
            alt: true,
            shift: false,
        },
        code: KeyCode::Char(ch),
    }
}

fn send_keys(state: &mut AppState, seq: &str) {
    for ch in seq.chars() {
        state.handle_key_stroke(key(ch));
    }
}

#[cfg(test)]
fn config_from_toml(toml_str: &str) -> Config {
    Config::from_toml_str(toml_str, Path::new(".diffvet.toml")).expect("parse test config")
}

fn build_state(files: Vec<FileDiff>, config: Config) -> AppState {
    let diff = DiffSet::new("working tree", None, files);
    let engine = RuleEngine::with_all_defaults();
    let report = engine.analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}

fn make_hunk(
    path: &str,
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    lines: Vec<DiffLine>,
) -> Hunk {
    Hunk {
        id: HunkId::compute(
            Path::new(path),
            old_start,
            old_count,
            new_start,
            new_count,
            &lines,
        ),
        header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
        section_header: None,
        old_start,
        old_count,
        new_start,
        new_count,
        lines,
    }
}

fn line(kind: DiffLineKind, old_no: Option<u32>, new_no: Option<u32>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old_line_no: old_no,
        new_line_no: new_no,
        content: text.to_owned(),
    }
}

fn single_edit_hunk(
    path: &str,
    start: u32,
    before_ctx: (u32, &str),
    edit_line: u32,
    removed: &str,
    added: &str,
    after_ctx: (u32, &str),
) -> Hunk {
    make_hunk(
        path,
        start,
        3,
        start,
        3,
        vec![
            line(
                DiffLineKind::Context,
                Some(before_ctx.0),
                Some(before_ctx.0),
                before_ctx.1,
            ),
            line(DiffLineKind::Removed, Some(edit_line), None, removed),
            line(DiffLineKind::Added, None, Some(edit_line), added),
            line(
                DiffLineKind::Context,
                Some(after_ctx.0),
                Some(after_ctx.0),
                after_ctx.1,
            ),
        ],
    )
}

fn multi_method_rust_file() -> FileDiff {
    let p = "src/orders.rs";
    let hunks = vec![
        make_hunk(
            p,
            1,
            2,
            1,
            2,
            vec![
                line(
                    DiffLineKind::Removed,
                    Some(1),
                    None,
                    "const TOP_LEVEL: i32 = 0;",
                ),
                line(
                    DiffLineKind::Added,
                    None,
                    Some(1),
                    "const TOP_LEVEL: i32 = 1;",
                ),
                line(DiffLineKind::Context, Some(2), Some(2), ""),
            ],
        ),
        single_edit_hunk(
            p,
            14,
            (14, "        let a8 = a7 + 8;"),
            15,
            "        let a9 = a8 + 9;",
            "        let a9 = a8 + 90;",
            (16, "        a9"),
        ),
        single_edit_hunk(
            p,
            19,
            (19, "    fn beta(&self, y: i32) -> i32 {"),
            20,
            "        let b1 = y * 2;",
            "        let b1 = y * 20;",
            (21, "        let b2 = b1 + 1;"),
        ),
        single_edit_hunk(
            p,
            26,
            (26, "        let g1 = z - 1;"),
            27,
            "        let g2 = g1 * 3;",
            "        let g2 = g1 * 30;",
            (28, "        g2"),
        ),
    ];

    FileDiff::new(PathBuf::from(p), None, FileStatus::Modified, hunks).with_contents(
        Some(MULTI_METHOD_BEFORE.as_bytes().to_vec()),
        Some(MULTI_METHOD_AFTER.as_bytes().to_vec()),
    )
}

#[test]
fn sticky_breadcrumb_pins_when_header_out_of_view_and_respects_config_toggle() {
    let mut state = build_state(vec![multi_method_rust_file()], Config::default());

    // Row 0 is in hunk 0 (`const TOP_LEVEL` outside any named symbol) -> no breadcrumb.
    let buf_top = render_to_buffer(&mut state, 100, 20);
    let text_top = buffer_to_text(&buf_top);
    assert!(
        !text_top.contains("↳ "),
        "top-level lines outside symbols must omit breadcrumb:\n{text_top}"
    );

    // Jump to first modified symbol (`OrderService › alpha`, lines 14..16; headers at L5 & L6 not in view).
    send_keys(&mut state, "]m");
    let buf_alpha = render_to_buffer(&mut state, 100, 20);
    let text_alpha = buffer_to_text(&buf_alpha);
    assert!(
        text_alpha.contains("↳ OrderService › alpha"),
        "expected pinned breadcrumb for OrderService › alpha:\n{text_alpha}"
    );

    // Verify `[ui].sticky_breadcrumb = false` suppresses the breadcrumb while `]m` still works.
    let disabled_cfg = config_from_toml("[ui]\nsticky_breadcrumb = false\n");
    let mut disabled = build_state(vec![multi_method_rust_file()], disabled_cfg);
    send_keys(&mut disabled, "]m");
    let buf_disabled = render_to_buffer(&mut disabled, 100, 20);
    let text_disabled = buffer_to_text(&buf_disabled);
    assert!(
        !text_disabled.contains("↳ "),
        "sticky_breadcrumb = false should suppress breadcrumb:\n{text_disabled}"
    );
    assert!(
        disabled
            .status_message()
            .is_some_and(|msg| msg.contains("OrderService › alpha")),
        "symbol jump should still work when sticky_breadcrumb = false"
    );
}

#[test]
fn sticky_breadcrumb_hides_when_all_symbol_headers_visible_and_pins_after_scrolling() {
    let source = concat!(
        "fn standalone(x: i32) -> i32 {\n", // 1
        "    let l2 = x + 2;\n",            // 2
        "    let l3 = l2 + 3;\n",           // 3
        "    let l4 = l3 + 4;\n",           // 4
        "    let l5 = l4 + 5;\n",           // 5
        "    let l6 = l5 + 6;\n",           // 6
        "    let l7 = l6 + 7;\n",           // 7
        "    let l8 = l7 + 8;\n",           // 8
        "    let l9 = l8 + 9;\n",           // 9
        "    let l10 = l9 + 10;\n",         // 10
        "    let l11 = l10 + 11;\n",        // 11
        "    let l12 = l11 + 12;\n",        // 12
        "    l12\n",                        // 13
        "}\n",                              // 14
    );
    let lines: Vec<DiffLine> = source
        .lines()
        .enumerate()
        .map(|(i, content)| {
            let line_no = u32::try_from(i + 1).unwrap_or(1);
            line(DiffLineKind::Added, None, Some(line_no), content)
        })
        .collect();
    let hunk = make_hunk("src/long_fn.rs", 0, 0, 1, 14, lines);
    let file = FileDiff::new(
        PathBuf::from("src/long_fn.rs"),
        None,
        FileStatus::Added,
        vec![hunk],
    )
    .with_contents(None, Some(source.as_bytes().to_vec()));

    let mut state = build_state(vec![file], Config::default());
    // Render into a short 12-row terminal (diff pane inner height ~6 rows).
    // At scroll=0, row 1 (`fn standalone`) is visible -> breadcrumb omitted.
    state.handle_key_stroke(key('j')); // cursor on line 1
    state.handle_key_stroke(key('j')); // cursor on line 2
    let buf_top = render_to_buffer(&mut state, 90, 12);
    let text_top = buffer_to_text(&buf_top);
    assert!(
        !text_top.contains("↳ standalone"),
        "breadcrumb should stay hidden while `fn standalone` header is visible:\n{text_top}"
    );

    // Scroll down deep into the function so line 1 scrolls off the top of the viewport.
    send_keys(&mut state, "10j");
    let buf_scrolled = render_to_buffer(&mut state, 90, 12);
    let text_scrolled = buffer_to_text(&buf_scrolled);
    assert!(
        text_scrolled.contains("↳ standalone"),
        "breadcrumb should pin once `fn standalone` scrolls out of view:\n{text_scrolled}"
    );

    // Growing the terminal so all lines (including `fn standalone`) fit back into view clears
    // the sticky breadcrumb immediately on that same frame without leaving a stale row.
    let buf_grown = render_to_buffer(&mut state, 90, 28);
    let text_grown = buffer_to_text(&buf_grown);
    assert!(
        !text_grown.contains("↳ standalone"),
        "growing viewport so header is back in view must hide breadcrumb immediately:\n{text_grown}"
    );
}

#[test]
fn symbol_jump_navigation_supports_counts_boundaries_and_side_by_side_parity() {
    let mut state = build_state(vec![multi_method_rust_file()], Config::default());
    let _ = render_to_buffer(&mut state, 140, 24);

    // Start on row 0 (outside named symbols). `]m` jumps to alpha -> beta -> gamma.
    send_keys(&mut state, "]m");
    assert_eq!(
        state.status_message(),
        Some("Symbol 1/3: OrderService › alpha")
    );
    let alpha_row = state.diff_view().cursor;

    // `2]m` from alpha skips beta and lands directly on gamma (3/3).
    send_keys(&mut state, "2]m");
    assert_eq!(
        state.status_message(),
        Some("Symbol 3/3: OrderService › gamma")
    );
    let gamma_row = state.diff_view().cursor;
    assert!(gamma_row > alpha_row);

    // Boundary check at last symbol.
    send_keys(&mut state, "]m");
    assert_eq!(state.diff_view().cursor, gamma_row);
    assert_eq!(
        state.status_message(),
        Some("Already at last modified symbol")
    );

    // Backward `[m` steps gamma -> beta -> alpha, plus boundary check at first symbol.
    send_keys(&mut state, "[m");
    assert_eq!(
        state.status_message(),
        Some("Symbol 2/3: OrderService › beta")
    );
    send_keys(&mut state, "[m");
    assert_eq!(state.diff_view().cursor, alpha_row);
    send_keys(&mut state, "[m");
    assert_eq!(
        state.status_message(),
        Some("Already at first modified symbol")
    );

    // `2]m` then `2[m` round-trips cleanly.
    send_keys(&mut state, "2]m");
    assert_eq!(state.diff_view().cursor, gamma_row);
    send_keys(&mut state, "2[m");
    assert_eq!(state.diff_view().cursor, alpha_row);

    // Toggle to side-by-side layout (`S`) and verify full parity for sticky breadcrumb & `]m`/`[m`.
    state.handle_key_stroke(key('S'));
    let split_buf_alpha = render_to_buffer(&mut state, 140, 24);
    let split_text_alpha = buffer_to_text(&split_buf_alpha);
    assert!(split_text_alpha.contains("[SPLIT]"));
    assert!(
        split_text_alpha.contains("↳ OrderService › alpha"),
        "side-by-side view must render sticky breadcrumb:\n{split_text_alpha}"
    );
    assert!(
        state
            .diff_view()
            .rows
            .iter()
            .any(|row| matches!(row, DiffRow::SplitLine { .. }))
    );

    send_keys(&mut state, "]m");
    let split_buf_beta = render_to_buffer(&mut state, 140, 24);
    assert!(
        buffer_to_text(&split_buf_beta).contains("↳ OrderService › beta"),
        "side-by-side `]m` must advance to beta with sticky breadcrumb"
    );
}

#[test]
fn remapped_symbol_jump_bindings_dispatch_and_update_help_overlay() {
    let remap_cfg =
        config_from_toml("[keybindings]\nnext_symbol = \"alt+n\"\nprev_symbol = \"alt+p\"\n");
    let mut remapped = build_state(vec![multi_method_rust_file()], remap_cfg);

    // Old `]m` no longer jumps.
    send_keys(&mut remapped, "]m");
    assert_eq!(remapped.diff_view().cursor, 0);

    // New `alt+n` jumps to alpha, then `alt+n` to beta, then `alt+p` back to alpha.
    remapped.handle_key_stroke(alt('n'));
    assert_eq!(
        remapped.status_message(),
        Some("Symbol 1/3: OrderService › alpha")
    );
    remapped.handle_key_stroke(alt('n'));
    assert_eq!(
        remapped.status_message(),
        Some("Symbol 2/3: OrderService › beta")
    );
    remapped.handle_key_stroke(alt('p'));
    assert_eq!(
        remapped.status_message(),
        Some("Symbol 1/3: OrderService › alpha")
    );

    // Open `?` help overlay and assert the remapped bindings appear dynamically.
    remapped.handle_key_stroke(key('?'));
    let help_buf = render_to_buffer(&mut remapped, 100, 40);
    let help_text = buffer_to_text(&help_buf);
    assert!(
        help_text.contains("alt+n") && help_text.contains("Jump to next modified symbol"),
        "help overlay should display remapped next_symbol:\n{help_text}"
    );
    assert!(
        help_text.contains("alt+p") && help_text.contains("Jump to previous modified symbol"),
        "help overlay should display remapped prev_symbol:\n{help_text}"
    );
    assert_eq!(
        remapped.keymap().binding_label(KeyAction::NextSymbol),
        "alt+n"
    );
    assert_eq!(
        remapped.keymap().binding_label(KeyAction::PrevSymbol),
        "alt+p"
    );
}

#[test]
fn sticky_breadcrumb_integrates_with_expanded_context() {
    let source = concat!(
        "struct Service;\n",                        // 1
        "\n",                                       // 2
        "impl Service {\n",                         // 3
        "    fn compute(&self, x: i32) -> i32 {\n", // 4
        "        let s1 = x + 1;\n",                // 5
        "        let s2 = s1 + 2;\n",               // 6
        "        let s3 = s2 + 3;\n",               // 7
        "        let s4 = s3 + 4;\n",               // 8
        "        s4\n",                             // 9
        "    }\n",                                  // 10
        "}\n",                                      // 11
    );
    let hunk = make_hunk(
        "src/service.rs",
        7,
        2,
        7,
        2,
        vec![
            line(
                DiffLineKind::Context,
                Some(7),
                Some(7),
                "        let s3 = s2 + 3;",
            ),
            line(
                DiffLineKind::Added,
                None,
                Some(8),
                "        let s4 = s3 + 4;",
            ),
        ],
    );
    let file = FileDiff::new(
        PathBuf::from("src/service.rs"),
        None,
        FileStatus::Modified,
        vec![hunk],
    )
    .with_contents(
        Some(source.as_bytes().to_vec()),
        Some(source.as_bytes().to_vec()),
    );

    let mut state = build_state(vec![file], Config::default());
    send_keys(&mut state, "]m"); // lands on line 8
    let buf_before = render_to_buffer(&mut state, 100, 24);
    assert!(buffer_to_text(&buf_before).contains("↳ Service › compute"));

    // 1st `e`: expands `fn compute` (L4..=10); `impl Service` (L3) is still hidden -> stays pinned.
    state.handle_key_stroke(key('e'));
    let buf_after_fn = render_to_buffer(&mut state, 100, 24);
    assert!(buffer_to_text(&buf_after_fn).contains("↳ Service › compute"));

    // 2nd `e`: expands `impl Service` (L3..=11); both L3 and L4 are now visible -> hides cleanly.
    state.handle_key_stroke(key('e'));
    let buf_after_impl = render_to_buffer(&mut state, 100, 24);
    assert!(
        !buffer_to_text(&buf_after_impl).contains("↳ Service › compute"),
        "breadcrumb should hide once both `impl Service` and `fn compute` are visible:\n{}",
        buffer_to_text(&buf_after_impl)
    );
}

#[test]
fn sticky_breadcrumb_resolves_collapsed_reindented_rows() {
    let before_wrap = concat!(
        "struct Worker;\n",             // 1
        "impl Worker {\n",              // 2
        "    fn run(&self) {\n",        // 3
        "        let a = 1;\n",         // 4
        "        let b = 2;\n",         // 5
        "        let c = 3;\n",         // 6
        "        let d = a + b + c;\n", // 7
        "        println!(\"{d}\");\n", // 8
        "    }\n",                      // 9
        "}\n",                          // 10
    );
    let after_wrap = concat!(
        "struct Worker;\n",                 // 1
        "impl Worker {\n",                  // 2
        "    fn run(&self) {\n",            // 3
        "        if true {\n",              // 4
        "            let a = 1;\n",         // 5
        "            let b = 2;\n",         // 6
        "            let c = 3;\n",         // 7
        "            let d = a + b + c;\n", // 8
        "            println!(\"{d}\");\n", // 9
        "        }\n",                      // 10
        "    }\n",                          // 11
        "}\n",                              // 12
    );
    let wrap_hunk = make_hunk(
        "src/worker.rs",
        4,
        5,
        4,
        7,
        vec![
            line(DiffLineKind::Added, None, Some(4), "        if true {"),
            line(DiffLineKind::Removed, Some(4), None, "        let a = 1;"),
            line(DiffLineKind::Removed, Some(5), None, "        let b = 2;"),
            line(DiffLineKind::Removed, Some(6), None, "        let c = 3;"),
            line(
                DiffLineKind::Removed,
                Some(7),
                None,
                "        let d = a + b + c;",
            ),
            line(
                DiffLineKind::Removed,
                Some(8),
                None,
                "        println!(\"{d}\");",
            ),
            line(DiffLineKind::Added, None, Some(5), "            let a = 1;"),
            line(DiffLineKind::Added, None, Some(6), "            let b = 2;"),
            line(DiffLineKind::Added, None, Some(7), "            let c = 3;"),
            line(
                DiffLineKind::Added,
                None,
                Some(8),
                "            let d = a + b + c;",
            ),
            line(
                DiffLineKind::Added,
                None,
                Some(9),
                "            println!(\"{d}\");",
            ),
            line(DiffLineKind::Added, None, Some(10), "        }"),
        ],
    );
    let wrap_file = FileDiff::new(
        PathBuf::from("src/worker.rs"),
        None,
        FileStatus::Modified,
        vec![wrap_hunk],
    )
    .with_contents(
        Some(before_wrap.as_bytes().to_vec()),
        Some(after_wrap.as_bytes().to_vec()),
    );

    let mut wrap_state = build_state(vec![wrap_file], Config::default());
    let collapsed_row = wrap_state
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::CollapsedReindented { .. }))
        .expect("expected collapsed re-indented row");
    wrap_state.diff_view_mut().jump_to_row(collapsed_row);
    let wrap_buf = render_to_buffer(&mut wrap_state, 100, 20);
    let wrap_text = buffer_to_text(&wrap_buf);
    assert!(
        wrap_text.contains("↳ Worker › run"),
        "collapsed re-indented row should resolve enclosing breadcrumb:\n{wrap_text}"
    );
}

#[test]
fn gracefully_omits_breadcrumb_on_unsupported_patch_only_binary_and_tiny_viewports() {
    // 1. Patch-only diff (no full file contents attached).
    let raw_patch = concat!(
        "diff --git a/src/calc.rs b/src/calc.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/calc.rs\n",
        "+++ b/src/calc.rs\n",
        "@@ -20,2 +20,3 @@ impl Calc\n",
        "     let x = 1;\n",
        "+    let y = x + 2;\n",
        "     y\n",
    );
    let patch_files = parse_unified_diff(raw_patch.as_bytes()).expect("parse patch");
    let mut patch_state = build_state(patch_files, Config::default());
    patch_state.handle_key_stroke(key('j'));
    let patch_buf = render_to_buffer(&mut patch_state, 100, 20);
    assert!(!buffer_to_text(&patch_buf).contains("↳ "));
    send_keys(&mut patch_state, "]m");
    assert_eq!(
        patch_state.status_message(),
        Some("No modified symbols in this file")
    );

    // 2. Unsupported language file with full contents.
    let txt_file = FileDiff::new(
        PathBuf::from("docs/notes.txt"),
        None,
        FileStatus::Modified,
        vec![make_hunk(
            "docs/notes.txt",
            1,
            1,
            1,
            2,
            vec![
                line(DiffLineKind::Context, Some(1), Some(1), "hello"),
                line(DiffLineKind::Added, None, Some(2), "world"),
            ],
        )],
    )
    .with_contents(Some(b"hello\n".to_vec()), Some(b"hello\nworld\n".to_vec()));
    let mut txt_state = build_state(vec![txt_file], Config::default());
    txt_state.handle_key_stroke(key('j'));
    let txt_buf = render_to_buffer(&mut txt_state, 100, 20);
    assert!(!buffer_to_text(&txt_buf).contains("↳ "));
    send_keys(&mut txt_state, "]m");
    assert_eq!(
        txt_state.status_message(),
        Some("No modified symbols in this file")
    );

    // 3. Binary file.
    let bin_file = FileDiff::new(
        PathBuf::from("assets/icon.png"),
        None,
        FileStatus::Binary,
        vec![],
    );
    let mut bin_state = build_state(vec![bin_file], Config::default());
    let bin_buf = render_to_buffer(&mut bin_state, 100, 20);
    assert!(!buffer_to_text(&bin_buf).contains("↳ "));
    send_keys(&mut bin_state, "]m");
    assert_eq!(
        bin_state.status_message(),
        Some("No modified symbols in this file")
    );

    // 4. Narrow truncation and ultra-narrow / ultra-short viewport omission with zero panics.
    let mut narrow_state = build_state(vec![multi_method_rust_file()], Config::default());
    send_keys(&mut narrow_state, "]m");
    narrow_state.handle_key_stroke(key('s'));

    let narrow_buf = render_to_buffer(&mut narrow_state, 20, 14);
    let narrow_text = buffer_to_text(&narrow_buf);
    assert!(
        narrow_text.contains("↳ … › alpha") || narrow_text.contains("↳ OrderService"),
        "expected elided breadcrumb on narrow terminal:\n{narrow_text}"
    );

    for (w, h) in [(12, 14), (10, 10), (80, 9), (80, 8), (6, 6), (4, 4)] {
        let tiny_buf = render_to_buffer(&mut narrow_state, w, h);
        let tiny_text = buffer_to_text(&tiny_buf);
        if w < 14 || h < 10 {
            assert!(
                !tiny_text.contains("↳ "),
                "unexpected breadcrumb at {w}x{h}:\n{tiny_text}"
            );
        }
    }
}

fn shebang_python_file() -> FileDiff {
    let py_script = concat!(
        "#!/usr/bin/env python3\n", // 1
        "class Deployer:\n",        // 2
        "    def prepare(self):\n", // 3
        "        step = 1\n",       // 4
        "        return step\n",    // 5
        "\n",                       // 6
        "    def execute(self):\n", // 7
        "        run = True\n",     // 8
        "        return run\n",     // 9
    );
    FileDiff::new(
        PathBuf::from("scripts/deploy"),
        None,
        FileStatus::Modified,
        vec![
            make_hunk(
                "scripts/deploy",
                4,
                2,
                4,
                2,
                vec![
                    line(DiffLineKind::Added, None, Some(4), "        step = 1"),
                    line(
                        DiffLineKind::Context,
                        Some(5),
                        Some(5),
                        "        return step",
                    ),
                ],
            ),
            make_hunk(
                "scripts/deploy",
                8,
                2,
                8,
                2,
                vec![
                    line(DiffLineKind::Added, None, Some(8), "        run = True"),
                    line(
                        DiffLineKind::Context,
                        Some(9),
                        Some(9),
                        "        return run",
                    ),
                ],
            ),
        ],
    )
    .with_contents(
        Some(py_script.as_bytes().to_vec()),
        Some(py_script.as_bytes().to_vec()),
    )
}

#[test]
fn language_overrides_and_shebang_scripts_power_breadcrumb_and_symbol_jumps() {
    let custom_rs = concat!(
        "struct Engine;\n",       // 1
        "impl Engine {\n",        // 2
        "    fn tick(&self) {\n", // 3
        "        let v = 1;\n",   // 4
        "    }\n",                // 5
        "}\n",                    // 6
    );
    let custom_file = FileDiff::new(
        PathBuf::from("src/engine.rscode"),
        None,
        FileStatus::Modified,
        vec![make_hunk(
            "src/engine.rscode",
            4,
            1,
            4,
            1,
            vec![line(
                DiffLineKind::Added,
                None,
                Some(4),
                "        let v = 1;",
            )],
        )],
    )
    .with_contents(
        Some(custom_rs.as_bytes().to_vec()),
        Some(custom_rs.as_bytes().to_vec()),
    );

    let cfg = config_from_toml("[languages.overrides]\n\"*.rscode\" = \"rust\"\n");
    let mut state = build_state(vec![shebang_python_file(), custom_file], cfg);

    let buf_py1 = render_to_buffer(&mut state, 100, 20);
    assert!(buffer_to_text(&buf_py1).contains("↳ Deployer › prepare"));

    send_keys(&mut state, "]m");
    let buf_py2 = render_to_buffer(&mut state, 100, 20);
    assert!(buffer_to_text(&buf_py2).contains("↳ Deployer › execute"));

    send_keys(&mut state, "]f");
    let buf_rs = render_to_buffer(&mut state, 100, 20);
    assert!(buffer_to_text(&buf_rs).contains("↳ Engine › tick"));
}

#[test]
fn deleted_file_uses_before_side_symbols_and_inline_comments_preserve_breadcrumb() {
    let deleted_src = concat!(
        "class LegacyClient {\n", // 1
        "  connect() {\n",        // 2
        "    const a = 1;\n",     // 3
        "    const b = 2;\n",     // 4
        "    return a + b;\n",    // 5
        "  }\n",                  // 6
        "\n",                     // 7
        "  disconnect() {\n",     // 8
        "    const c = 3;\n",     // 9
        "    return c;\n",        // 10
        "  }\n",                  // 11
        "}\n",                    // 12
    );
    let deleted_file = FileDiff::new(
        PathBuf::from("src/legacy.ts"),
        None,
        FileStatus::Deleted,
        vec![
            make_hunk(
                "src/legacy.ts",
                4,
                2,
                0,
                0,
                vec![
                    line(DiffLineKind::Removed, Some(4), None, "    const b = 2;"),
                    line(DiffLineKind::Removed, Some(5), None, "    return a + b;"),
                ],
            ),
            make_hunk(
                "src/legacy.ts",
                9,
                2,
                0,
                0,
                vec![
                    line(DiffLineKind::Removed, Some(9), None, "    const c = 3;"),
                    line(DiffLineKind::Removed, Some(10), None, "    return c;"),
                ],
            ),
        ],
    )
    .with_contents(Some(deleted_src.as_bytes().to_vec()), None);

    let mut state = build_state(vec![deleted_file], Config::default());
    let buf1 = render_to_buffer(&mut state, 100, 20);
    assert!(buffer_to_text(&buf1).contains("↳ LegacyClient › connect"));

    send_keys(&mut state, "]m");
    assert_eq!(
        state.status_message(),
        Some("Symbol 2/2: LegacyClient › disconnect")
    );
    let buf2 = render_to_buffer(&mut state, 100, 20);
    assert!(buffer_to_text(&buf2).contains("↳ LegacyClient › disconnect"));

    // Inline comment row inherits the preceding line's enclosing symbol breadcrumb cleanly.
    let mut commented = build_state(vec![multi_method_rust_file()], Config::default());
    send_keys(&mut commented, "]m");
    commented.handle_key_stroke(key('c'));
    commented.handle_key_stroke(key('i'));
    send_keys(&mut commented, "check overflow");
    commented.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers {
            ctrl: true,
            alt: false,
            shift: false,
        },
        code: KeyCode::Char('s'),
    });
    let comment_row = commented
        .diff_view()
        .rows
        .iter()
        .position(|r| matches!(r, DiffRow::InlineComment { .. }))
        .expect("expected inline comment row");
    commented.diff_view_mut().jump_to_row(comment_row);
    let comment_buf = render_to_buffer(&mut commented, 100, 20);
    assert!(buffer_to_text(&comment_buf).contains("↳ OrderService › alpha"));
}
