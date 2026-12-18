//! Core library for `diffvet`.
//!
//! Houses the pure, presentation-independent domain model and analysis engine:
//! diff ingestion abstractions, normalized diff types, deterministic smell rules,
//! mechanical churn classifiers, risk-lane ordering, checkpoints, layered TOML
//! configuration, and the AIDLC prompt compiler.

pub mod analysis;
pub mod analyzer;
pub mod checkpoint;
pub mod config;
pub mod diff;
pub mod error;
pub mod prompt;
pub mod rules;

pub use analysis::{
    AnalysisReport, FileAnalysis, FlagReason, HunkAnalysis, HunkMoveProvenance, HunkSliderShift,
    MechanicalReason, MoveDirection, MoveKind, MovedBlockKind, MovedBlockRecord, ReindentedBlock,
    ReindentedLinePair, ReviewBudget, ReviewLane, apply_slider_shifts, build_analysis_report,
    build_analysis_report_with_analyzers,
};
pub use analyzer::{
    AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest, AnalyzerDiagnostic,
    AnalyzerDiagnosticKind, AnalyzerDiagnosticLevel, AnalyzerDoctorCheck, AnalyzerDoctorReport,
    AnalyzerMetadata, AnalyzerRunOutput, DEEP_ANALYZER_PROTOCOL_VERSION, DoctorCheckStatus,
    DoctorSummary, SidecarDiagnostic, SidecarDiagnosticLevel, SidecarDone, SidecarFinding,
    SidecarHello, SidecarMessage, SidecarMetadata, doctor_analyzers, doctor_single_analyzer,
    resolve_executable, resolve_executable_in_path, run_analyzers, run_single_analyzer,
};
pub use checkpoint::{
    CHECKPOINT_SCHEMA_VERSION, CHECKPOINTS_SUBDIR, Checkpoint, CheckpointDelta, CheckpointInput,
    CheckpointResolution, CheckpointStore, CommentResolution, FindingResolution, ResolutionStatus,
    ResolutionSummary, evaluate_checkpoint_resolution,
    evaluate_checkpoint_resolution_with_delta_findings,
};

pub use config::{
    AidlcConfig, AnalyzerConfig, AnalyzerConfigLayer, AnalyzerPreset, AnalyzerTrustStatus,
    AnsiColor, BorderStyle, CliOverrides, ColorSpec, CompiledLanguageOverrides, Config,
    ConfigError, ConfigLoadOptions, ConfigSource, CustomRuleConfig, CustomRuleMatchMode,
    DEFAULT_ANALYZER_TIMEOUT_MS, DEFAULT_MOVE_SIMILARITY_THRESHOLD_BPS,
    DEFAULT_SIDE_BY_SIDE_MIN_WIDTH, DEFAULT_STRUCTURAL_GRAPH_LIMIT,
    DEFAULT_STRUCTURAL_MAX_FILE_BYTES, DEFAULT_STRUCTURAL_PARSE_ERROR_LIMIT, DiffAlgorithm,
    DiffConfig, DiffLayout, EditorMode, ExternalRuleConfig, FindingRuleId, KeyAction, KeyChord,
    KeyCode, KeyConflictKind, KeyModifiers, KeyStroke, KeybindingsConfig, LanguagesConfig,
    LineNumberMode, LoadedConfig, MAX_CUSTOM_QUERY_FILE_BYTES, MAX_MOVE_SIMILARITY_THRESHOLD_BPS,
    MIN_MOVE_SIMILARITY_THRESHOLD_BPS, MIN_SIDE_BY_SIDE_MIN_WIDTH, MIN_SIDEBAR_WIDTH,
    MechanicalConfig, OutputConfig, OutputTarget, REPO_CONFIG_FILE_NAME, RuleConfig, RuleId,
    RuleSeverity, RuleThresholds, RulesConfig, ThemeConfig, ThemePreset, ThemeToken,
    USER_CONFIG_SUBPATH, UiConfig, discover_repo_config, discover_user_config, find_repo_root,
    install_hint_for_command, resolve_user_config_path, starter_repo_config,
    starter_repo_config_with_analyzers, suggest_language_id, write_starter_config,
    write_starter_config_with_analyzers,
};
pub use diff::{
    CommitRange, DiffLine, DiffLineKind, DiffSet, DiffSource, FileDiff, FileStatus, Hunk, HunkId,
    Staged, StdinPatch, WorkingTree, parse_unified_diff,
};
pub use error::{Error, Result};
pub use prompt::{
    ClipboardProvider, CommentAnchor, CompiledPrompt, DeliveryOptions, DeliveryReport,
    DiffScopeSummary, GateVerdict, LAST_PROMPT_JSON_FILE, LAST_PROMPT_MARKDOWN_FILE, PromptInput,
    PromptStore, ReviewComment, SystemClipboard, compile_prompt, deliver_prompt,
    deliver_prompt_with, format_line_anchor, normalize_display_path, normalize_line_span,
};
pub use rules::{
    AnalysisContext, ApiVisibilityWidenedRule, AstDiffRunner, AstDiffSet, AstFileDiff,
    AstSkipReason, CodeComplexitySpikeRule, CodeDuplicateBlockRule, CodeMatchKind, CodePattern,
    CodeStubOrSleepRule, CommentDirective, CommentDirectiveKind, DeletedFileMoveBlocks,
    DepsUnexpectedLockfileRule, ErrSwallowedCatchRule, Finding, HeuristicRegistry, HunkLineMap,
    LanguageHeuristics, LintSuppressionAddedRule, LockfileSpec, LogRemovedLoggingRule,
    LogVerboseDebugRule, RULE_CATALOG_HELP_URI, Rule, RuleCategory, RuleEngine, RuleMetadata,
    SecEnvOrSecretRule, SingleQuoteMode, SyntaxHook, TestAssertionDropRule,
    TestSkippedOrDisabledRule, all_rule_metadata, all_rules, builtin_language_heuristics,
    builtin_lockfile_specs, evaluate_custom_rules, rule_metadata, tier1_rules, tier2_rules,
};

/// Package version of `diffvet-core`.
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::{CRATE_VERSION, Error};

    #[test]
    fn exposes_non_empty_crate_version() {
        assert_ne!(CRATE_VERSION, "");
    }

    #[test]
    fn formats_not_implemented_error() {
        let err = Error::NotImplemented("rule engine");
        assert_eq!(err.to_string(), "rule engine is not yet implemented");
    }
}
