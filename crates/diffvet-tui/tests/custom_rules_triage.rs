//! TUI integration tests verifying custom Tree-sitter smell rule findings render inline and
//! support keep/flag (`f`) and dismiss (`d`) triage flowing into the Gate Verdict prompt.

mod common;

use std::path::Path;

use diffvet_core::{
    Config, DiffSet, KeyCode, KeyModifiers, KeyStroke, RuleEngine, parse_unified_diff,
};
use diffvet_tui::{AppState, DiffRow, ReviewSessionInput, SmellTriageState};

use common::{buffer_to_text, render_to_buffer};

#[test]
fn custom_tree_sitter_findings_render_inline_and_support_f_and_d_triage() {
    let after_source = concat!(
        "fn handle() {\n",
        "    let value = Some(42).unwrap();\n",
        "    println!(\"{value}\");\n",
        "}\n",
    );
    let patch = concat!(
        "diff --git a/src/handler.rs b/src/handler.rs\n",
        "--- a/src/handler.rs\n",
        "+++ b/src/handler.rs\n",
        "@@ -1,3 +1,4 @@\n",
        " fn handle() {\n",
        "+    let value = Some(42).unwrap();\n",
        "     println!(\"{value}\");\n",
        " }\n",
    );

    let mut files = parse_unified_diff(patch.as_bytes()).expect("parse patch");
    files[0].set_contents(None, Some(after_source.as_bytes().to_vec()));
    let diff = DiffSet::new("working tree", None, files);

    let config = Config::from_toml_str(
        r#"
[[custom_rules]]
id = "custom.no-unwrap"
languages = ["rust"]
severity = "error"
category = "reliability"
title = "Avoid unwrap() in handler"
remediation_hint = "Propagate error with `?` instead of calling unwrap()."
query = '''
(call_expression
  function: (field_expression
    field: (field_identifier) @_method)
  (#eq? @_method "unwrap")) @match
'''
"#,
        Path::new(".diffvet.toml"),
    )
    .expect("parse config");

    let report = RuleEngine::new(Vec::new()).analyze_report(&diff, &config);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].rule_id.as_str(), "custom.no-unwrap");

    let mut state = AppState::new(ReviewSessionInput::new(diff, report, config));
    let screen = buffer_to_text(&render_to_buffer(&mut state, 120, 28));
    assert!(
        screen.contains("custom.no-unwrap"),
        "expected custom rule ID inline in diff pane:\n{screen}"
    );
    assert!(
        screen.contains("Avoid unwrap() in handler"),
        "expected custom rule title inline in diff pane:\n{screen}"
    );

    // Move cursor to the inline custom finding row.
    let finding_row = state
        .diff_view()
        .rows
        .iter()
        .position(|row| matches!(row, DiffRow::InlineFinding { .. }))
        .expect("inline custom finding row");
    for _ in 0..finding_row {
        state.handle_key_stroke(KeyStroke::char('j'));
    }

    // Press `f` to keep/flag the finding for the agent prompt.
    state.handle_key_stroke(KeyStroke::char('f'));
    assert_eq!(state.smell_state(0), SmellTriageState::Kept);

    // Open Gate Verdict (`v`) and verify the compiled prompt includes the custom rule & hint.
    state.handle_key_stroke(KeyStroke::char('v'));
    let verdict_screen = buffer_to_text(&render_to_buffer(&mut state, 120, 32));
    assert!(
        verdict_screen.contains("custom.no-unwrap"),
        "expected kept custom finding in Gate Verdict prompt:\n{verdict_screen}"
    );
    assert!(
        verdict_screen.contains("Propagate error with"),
        "expected custom remediation hint in Gate Verdict prompt:\n{verdict_screen}"
    );

    // Close Gate Verdict (`Esc`), dismiss finding with `d`, and verify it is excluded.
    state.handle_key_stroke(KeyStroke {
        modifiers: KeyModifiers::NONE,
        code: KeyCode::Esc,
    });
    state.handle_key_stroke(KeyStroke::char('d'));
    assert_eq!(state.smell_state(0), SmellTriageState::Dismissed);

    state.handle_key_stroke(KeyStroke::char('v'));
    let dismissed_screen = buffer_to_text(&render_to_buffer(&mut state, 120, 32));
    assert!(
        !dismissed_screen.contains("custom.no-unwrap"),
        "dismissed custom finding must not appear in Gate Verdict prompt:\n{dismissed_screen}"
    );
}
