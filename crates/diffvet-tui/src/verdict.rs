//! Gate Verdict state, session recap metrics, prompt compilation preview, and delivery dispatch.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use diffvet_core::{
    Checkpoint, CheckpointInput, CheckpointStore, ClipboardProvider, CompiledPrompt, Config,
    DeliveryOptions, DeliveryReport, Finding, GateVerdict, PromptInput, PromptStore, ReviewComment,
    SystemClipboard, compile_prompt, deliver_prompt_with,
};

/// Snapshot of review session metrics rendered in the Gate Verdict summary card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// Number of files with all hunks reviewed (plus visited zero-hunk files).
    pub files_reviewed: usize,
    /// Total changed files in the diff.
    pub total_files: usize,
    /// Number of hunks reviewed (`Approved` or `Commented`).
    pub hunks_reviewed: usize,
    /// Total hunks in the diff.
    pub total_hunks: usize,
    /// Elapsed session duration.
    pub elapsed: Duration,
    /// Number of mechanical files collapsed/approved.
    pub mechanical_files_collapsed: usize,
    /// Number of mechanical hunks collapsed/approved.
    pub mechanical_hunks_collapsed: usize,
    /// Number of automated smell findings kept/flagged for the agent prompt.
    pub smells_kept: usize,
    /// Number of automated smell findings dismissed.
    pub smells_dismissed: usize,
    /// Total automated smell findings detected.
    pub total_smells: usize,
    /// Number of human reviewer comments added.
    pub comments_added: usize,
}

impl SessionSummary {
    /// Formats a human-readable duration such as `"1m 42s"` or `"38s"`.
    #[must_use]
    pub fn format_duration(&self) -> String {
        let total = self.elapsed.as_secs();
        let hours = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hours > 0 {
            format!("{hours}h {mins:02}m {secs:02}s")
        } else if mins > 0 {
            format!("{mins}m {secs:02}s")
        } else {
            format!("{secs}s")
        }
    }

    /// Formats the compact one-line recap string shown at the top of the Gate Verdict card.
    #[must_use]
    pub fn recap_line(&self) -> String {
        let file_word = if self.files_reviewed == 1 {
            "file"
        } else {
            "files"
        };
        let smell_word = if self.smells_kept == 1 {
            "smell"
        } else {
            "smells"
        };
        let note_word = if self.comments_added == 1 {
            "note"
        } else {
            "notes"
        };
        format!(
            "{}/{} {file_word} reviewed in {} · {} mechanical collapsed · {} {smell_word} kept · {} {note_word} added",
            self.files_reviewed,
            self.total_files,
            self.format_duration(),
            self.mechanical_files_collapsed,
            self.smells_kept,
            self.comments_added,
        )
    }
}

/// Interactive state for the centered Gate Verdict modal overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateVerdictState {
    /// Currently highlighted gate verdict (`REQUEST_CHANGES` or `APPROVE`).
    pub selected: GateVerdict,
    /// Session recap metrics captured when opening the verdict modal.
    pub summary: SessionSummary,
    /// Exact compiled prompt for `REQUEST_CHANGES`.
    pub request_changes_prompt: CompiledPrompt,
    /// Exact compiled prompt for `APPROVE`.
    pub approve_prompt: CompiledPrompt,
    /// Kept automated smell findings ready for local checkpointing on `REQUEST_CHANGES`.
    pub kept_findings: Vec<Finding>,
    /// Reviewer-authored comments ready for local checkpointing on `REQUEST_CHANGES`.
    pub comments: Vec<ReviewComment>,
    /// Vertical scroll offset for the compiled Markdown preview pane.
    pub preview_scroll: usize,
}

impl GateVerdictState {
    /// Builds a [`GateVerdictState`] by compiling both `REQUEST_CHANGES` and `APPROVE` prompts
    /// against `config`.
    ///
    /// Defaults to [`GateVerdict::RequestChanges`] when any smells were kept or comments were
    /// added, and [`GateVerdict::Approve`] otherwise.
    #[must_use]
    pub fn new(
        scope_label: &str,
        diff_summary: diffvet_core::DiffScopeSummary,
        summary: SessionSummary,
        kept_findings: Vec<Finding>,
        comments: Vec<ReviewComment>,
        config: &Config,
    ) -> Self {
        let rc_input = PromptInput::request_changes(scope_label)
            .with_diff_summary(diff_summary)
            .with_findings(kept_findings.clone())
            .with_comments(comments.clone());
        let approve_input = PromptInput::approve(scope_label).with_diff_summary(diff_summary);

        let request_changes_prompt = compile_prompt(&rc_input, &config.aidlc);
        let approve_prompt = compile_prompt(&approve_input, &config.aidlc);

        let selected = if !kept_findings.is_empty() || !comments.is_empty() {
            GateVerdict::RequestChanges
        } else {
            GateVerdict::Approve
        };

        Self {
            selected,
            summary,
            request_changes_prompt,
            approve_prompt,
            kept_findings,
            comments,
            preview_scroll: 0,
        }
    }

    /// Returns the compiled Markdown prompt corresponding to [`Self::selected`].
    #[must_use]
    pub const fn active_prompt(&self) -> &CompiledPrompt {
        match self.selected {
            GateVerdict::RequestChanges => &self.request_changes_prompt,
            GateVerdict::Approve => &self.approve_prompt,
        }
    }

    /// Switches between [`GateVerdict::RequestChanges`] and [`GateVerdict::Approve`], resetting
    /// the preview scroll offset.
    pub fn select(&mut self, verdict: GateVerdict) {
        if self.selected != verdict {
            self.selected = verdict;
            self.preview_scroll = 0;
        }
    }

    /// Toggles the active verdict between `REQUEST_CHANGES` and `APPROVE`.
    pub fn toggle(&mut self) {
        let next = match self.selected {
            GateVerdict::RequestChanges => GateVerdict::Approve,
            GateVerdict::Approve => GateVerdict::RequestChanges,
        };
        self.select(next);
    }

    /// Converts this interactive state into a confirmed [`VerdictSubmission`].
    #[must_use]
    pub fn into_submission(self) -> VerdictSubmission {
        let compiled_prompt = match self.selected {
            GateVerdict::RequestChanges => self.request_changes_prompt,
            GateVerdict::Approve => self.approve_prompt,
        };
        VerdictSubmission {
            verdict: self.selected,
            compiled_prompt,
            kept_findings: self.kept_findings,
            comments: self.comments,
            summary: self.summary,
        }
    }
}

/// Confirmed review gate verdict returned by [`crate::run_review`] once the terminal is restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictSubmission {
    /// Confirmed gate verdict (`REQUEST_CHANGES` or `APPROVE`).
    pub verdict: GateVerdict,
    /// Exact compiled Markdown prompt previewed by the reviewer.
    pub compiled_prompt: CompiledPrompt,
    /// Kept automated smell findings (persisted into the checkpoint on `REQUEST_CHANGES`).
    pub kept_findings: Vec<Finding>,
    /// Reviewer-authored comments (persisted into the checkpoint on `REQUEST_CHANGES`).
    pub comments: Vec<ReviewComment>,
    /// Session recap captured when the reviewer confirmed the gate verdict.
    pub summary: SessionSummary,
}

/// Result of persisting, checkpointing, and delivering a confirmed [`VerdictSubmission`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictDispatchResult {
    /// Delivery report for the configured output target and optional command hook.
    pub delivery: DeliveryReport,
    /// Path to the persisted `last-prompt.json` metadata file.
    pub saved_prompt_path: PathBuf,
    /// Newly saved local checkpoint when `verdict == GateVerdict::RequestChanges` inside a git repo.
    pub saved_checkpoint: Option<Checkpoint>,
}

/// Persists the compiled prompt, auto-saves a local checkpoint on `REQUEST_CHANGES` (when inside
/// a git repository), and dispatches the prompt to the configured output target and optional hook.
///
/// # Errors
/// Returns [`diffvet_core::Error`] if prompt persistence, checkpoint creation, primary delivery,
/// or command hook execution fails.
pub fn finalize_verdict(
    submission: &VerdictSubmission,
    config: &Config,
    base_dir: &Path,
) -> diffvet_core::Result<VerdictDispatchResult> {
    let prompt_store = PromptStore::resolve(base_dir);
    let checkpoint_store = match CheckpointStore::resolve(base_dir) {
        Ok(store) => Some(store),
        Err(diffvet_core::Error::NotAGitRepository { .. }) => None,
        Err(err) => return Err(err),
    };
    let mut stdout = io::stdout().lock();
    let mut clipboard = SystemClipboard;

    finalize_verdict_with(
        submission,
        config,
        base_dir,
        &prompt_store,
        checkpoint_store.as_ref(),
        &mut stdout,
        &mut clipboard,
    )
}

/// Injectable variant of [`finalize_verdict`] for deterministic headless testing of prompt
/// storage, checkpoint auto-saving, and all output targets (`clipboard`, `stdout`, `file:<path>`,
/// `none`, and command hooks).
///
/// # Errors
/// Returns [`diffvet_core::Error`] if saving the prompt, saving the checkpoint, delivering to the
/// target, or running the configured command hook fails.
pub fn finalize_verdict_with<W: Write, C: ClipboardProvider>(
    submission: &VerdictSubmission,
    config: &Config,
    base_dir: &Path,
    prompt_store: &PromptStore,
    checkpoint_store: Option<&CheckpointStore>,
    stdout_writer: &mut W,
    clipboard: &mut C,
) -> diffvet_core::Result<VerdictDispatchResult> {
    let saved_prompt_path = prompt_store.save(&submission.compiled_prompt)?;

    let saved_checkpoint = if submission.verdict == GateVerdict::RequestChanges {
        match checkpoint_store {
            Some(store) => {
                let input = CheckpointInput::new(&submission.compiled_prompt.scope_label)
                    .with_findings(submission.kept_findings.clone())
                    .with_comments(submission.comments.clone());
                Some(store.save(&input)?)
            }
            None => None,
        }
    } else {
        None
    };

    let options = DeliveryOptions {
        base_dir: base_dir.to_path_buf(),
        run_hook: config.aidlc.command_hook.is_some(),
    };
    let delivery = deliver_prompt_with(
        &submission.compiled_prompt,
        &config.output.default_target,
        config.aidlc.command_hook.as_deref(),
        &options,
        stdout_writer,
        clipboard,
    )?;

    Ok(VerdictDispatchResult {
        delivery,
        saved_prompt_path,
        saved_checkpoint,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use diffvet_core::{
        ClipboardProvider, Config, DiffScopeSummary, GateVerdict, OutputTarget, PromptStore,
        ReviewComment,
    };

    use super::{GateVerdictState, SessionSummary, finalize_verdict_with};

    struct MemoryClipboard {
        copied: Option<String>,
    }

    impl ClipboardProvider for MemoryClipboard {
        fn copy(&mut self, text: &str) -> diffvet_core::Result<()> {
            self.copied = Some(text.to_owned());
            Ok(())
        }
    }

    #[test]
    fn verdict_state_defaults_and_compiles_both_prompts() {
        let summary = SessionSummary {
            files_reviewed: 3,
            total_files: 3,
            hunks_reviewed: 5,
            total_hunks: 5,
            elapsed: Duration::from_secs(102),
            mechanical_files_collapsed: 1,
            mechanical_hunks_collapsed: 1,
            smells_kept: 0,
            smells_dismissed: 1,
            total_smells: 1,
            comments_added: 1,
        };
        assert_eq!(
            summary.recap_line(),
            "3/3 files reviewed in 1m 42s · 1 mechanical collapsed · 0 smells kept · 1 note added"
        );

        let scope = DiffScopeSummary {
            files_changed: 3,
            lines_added: 10,
            lines_removed: 3,
        };
        let comments = vec![ReviewComment::line(
            "src/auth.rs",
            3,
            "Verify token signature",
        )];
        let mut state = GateVerdictState::new(
            "working tree",
            scope,
            summary,
            Vec::new(),
            comments,
            &Config::default(),
        );
        // Defaults to REQUEST_CHANGES because a comment is present.
        assert_eq!(state.selected, GateVerdict::RequestChanges);
        assert!(state.active_prompt().markdown.contains("src/auth.rs:L3-L3"));

        state.toggle();
        assert_eq!(state.selected, GateVerdict::Approve);
        assert!(
            state
                .active_prompt()
                .markdown
                .contains("Code review approved via diffvet")
        );
    }

    #[test]
    fn finalize_verdict_delivers_to_clipboard_and_stdout_and_persists_prompt() {
        let tmp = std::env::temp_dir().join(format!("diffvet-verdict-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let prompt_store = PromptStore::new(tmp.join("store"));
        let scope = DiffScopeSummary {
            files_changed: 1,
            lines_added: 2,
            lines_removed: 1,
        };
        let summary = SessionSummary {
            files_reviewed: 1,
            total_files: 1,
            hunks_reviewed: 1,
            total_hunks: 1,
            elapsed: Duration::from_secs(15),
            mechanical_files_collapsed: 0,
            mechanical_hunks_collapsed: 0,
            smells_kept: 0,
            smells_dismissed: 0,
            total_smells: 0,
            comments_added: 0,
        };
        let mut config = Config::default();
        config.output.default_target = OutputTarget::Clipboard;

        let verdict_state = GateVerdictState::new(
            "working tree",
            scope,
            summary,
            Vec::new(),
            Vec::new(),
            &config,
        );
        assert_eq!(verdict_state.selected, GateVerdict::Approve);
        let submission = verdict_state.into_submission();

        let mut stdout = Vec::new();
        let mut clipboard = MemoryClipboard { copied: None };
        let res = finalize_verdict_with(
            &submission,
            &config,
            &tmp,
            &prompt_store,
            None,
            &mut stdout,
            &mut clipboard,
        )
        .unwrap();

        assert!(res.saved_checkpoint.is_none());
        assert_eq!(
            clipboard.copied.as_deref(),
            Some(submission.compiled_prompt.markdown.as_str())
        );
        assert_eq!(stdout, b"");
        assert_eq!(prompt_store.load().unwrap(), submission.compiled_prompt);

        // Also verify file:<path> target.
        config.output.default_target = OutputTarget::File(PathBuf::from("out/gate.md"));
        let res_file = finalize_verdict_with(
            &submission,
            &config,
            &tmp,
            &prompt_store,
            None,
            &mut stdout,
            &mut clipboard,
        )
        .unwrap();
        let written = res_file.delivery.written_file.unwrap();
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            submission.compiled_prompt.markdown
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
