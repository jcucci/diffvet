//! Patch-to-[`AppState`] fixture builder shared by `diffvet-tui` integration tests.

use diffvet_core::{Config, DiffSet, RuleEngine, parse_unified_diff};
use diffvet_tui::{AppState, ReviewSessionInput};

/// Parses a unified diff `patch` and constructs a ready-to-render [`AppState`].
#[cfg(test)]
pub fn state_from_patch(patch: &str, config: Config) -> AppState {
    let files = parse_unified_diff(patch.as_bytes()).expect("parse patch");
    let diff = DiffSet::new("working tree", None, files);
    let report = RuleEngine::with_all_defaults().analyze_report(&diff, &config);
    AppState::new(ReviewSessionInput::new(diff, report, config))
}
