//! External `$VISUAL` / `$EDITOR` handoff for composing longer review comments.
//!
//! Creates an owner-only temporary comment file pre-populated with the active comment draft and
//! `#`-commented file/line diff context, spawns the configured editor with inherited stdio,
//! strips `#` comment lines on read-back, and guarantees temp file cleanup via RAII.

use std::collections::hash_map::RandomState;
use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::hash::BuildHasher as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Maximum number of retries when generating a unique temporary comment file path.
const MAX_TEMP_ATTEMPTS: usize = 64;

/// Scissors delimiter separating editable review comment content from `#`-commented diff context.
///
/// Everything from this line downward is stripped on read-back, while user-authored lines above it
/// (including Markdown headings like `## Notes`, Rust `#[cfg(test)]` attributes, or C# `#pragma`)
/// are preserved verbatim.
pub const EDITOR_SCISSORS_LINE: &str = "# --- >8 --- diffvet context below (ignored) ---";

/// Context payload passed to an external `$VISUAL` / `$EDITOR` comment session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorHandoffRequest {
    /// Current multi-line draft text in the comment composer.
    pub current_body: String,
    /// Human-readable anchor coordinate label (e.g. `src/auth.rs:L12-L12`).
    pub anchor_label: String,
    /// Surrounding file/hunk diff lines rendered as `#`-prefixed comments inside the temp buffer.
    pub context_lines: Vec<String>,
}

/// Result of completing an external `$VISUAL` / `$EDITOR` comment editing session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorHandoffOutcome {
    /// Reviewer modified the comment body in the external editor.
    Updated(String),
    /// Comment body was unchanged after stripping `#` comment lines.
    Unchanged,
}

/// Parsed external editor command (`program` + optional flags such as `code --wait` or `nvim -u NONE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorCommand {
    /// Executable name or path.
    pub program: String,
    /// Leading command arguments passed before the temporary file path.
    pub args: Vec<String>,
}

/// Structured error returned when `$VISUAL` / `$EDITOR` handoff fails.
#[non_exhaustive]
#[derive(Debug)]
pub enum EditorHandoffError {
    /// Editor command string was empty or had malformed quoting.
    InvalidCommand(String),
    /// Creating, writing, or reading the temporary comment buffer failed.
    TempFile(io::Error),
    /// Spawning or waiting on the editor process failed.
    Launch {
        /// Editor executable name or path.
        program: String,
        /// Underlying OS spawn/wait error.
        source: io::Error,
    },
    /// External editor exited with a non-zero exit code (e.g., Vim `:cq` abort).
    NonZeroExit {
        /// Editor executable name or path.
        program: String,
        /// Process exit code, if terminated normally rather than by signal.
        status: Option<i32>,
    },
}

impl fmt::Display for EditorHandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCommand(msg) => write!(f, "invalid editor command: {msg}"),
            Self::TempFile(err) => write!(f, "temporary comment buffer error: {err}"),
            Self::Launch { program, source } => {
                write!(f, "failed to launch editor `{program}`: {source}")
            }
            Self::NonZeroExit { program, status } => match status {
                Some(code) => write!(f, "editor `{program}` exited with status {code}"),
                None => write!(f, "editor `{program}` terminated by signal"),
            },
        }
    }
}

impl std::error::Error for EditorHandoffError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TempFile(err) | Self::Launch { source: err, .. } => Some(err),
            Self::InvalidCommand(_) | Self::NonZeroExit { .. } => None,
        }
    }
}

/// Resolves the active external editor command from `$VISUAL`, falling back to `$EDITOR`, and
/// finally the platform default (`vi` on Unix, `notepad` on Windows).
///
/// # Errors
/// Returns [`EditorHandoffError::InvalidCommand`] if the configured command has invalid quoting.
pub fn resolve_editor_command() -> Result<EditorCommand, EditorHandoffError> {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    resolve_editor_command_from(visual.as_deref(), editor.as_deref())
}

/// Pure helper resolving an [`EditorCommand`] from explicit `VISUAL` / `EDITOR` environment values.
///
/// # Errors
/// Returns [`EditorHandoffError::InvalidCommand`] if the selected command string is malformed.
pub fn resolve_editor_command_from(
    visual: Option<&str>,
    editor: Option<&str>,
) -> Result<EditorCommand, EditorHandoffError> {
    let raw = visual
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| editor.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(default_editor_name());
    parse_editor_command(raw)
}

const fn default_editor_name() -> &'static str {
    #[cfg(unix)]
    {
        "vi"
    }
    #[cfg(not(unix))]
    {
        "notepad"
    }
}

/// Splits an editor command string (e.g. `code --wait`, `nvim -u NONE`, `"/path with spaces/ed" -f`)
/// into an executable program and argument list without invoking a shell.
///
/// Respects platform backslash semantics: on Unix unquoted `\` escapes the next character; on
/// Windows unquoted `\` is preserved literally as a path separator (e.g. `C:\Users\dev\nvim.exe`).
///
/// # Errors
/// Returns [`EditorHandoffError::InvalidCommand`] when `raw` is empty or contains an unclosed quote.
pub fn parse_editor_command(raw: &str) -> Result<EditorCommand, EditorHandoffError> {
    parse_editor_command_for_platform(raw, cfg!(unix))
}

fn parse_editor_command_for_platform(
    raw: &str,
    unix_escapes: bool,
) -> Result<EditorCommand, EditorHandoffError> {
    let mut tokenizer = CommandTokenizer::new(unix_escapes);
    tokenizer.tokenize(raw)?;
    tokenizer.into_command()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuoteState {
    None,
    Single,
    Double,
}

struct CommandTokenizer {
    unix_escapes: bool,
    tokens: Vec<String>,
    current: String,
    quote: QuoteState,
    has_token: bool,
}

impl CommandTokenizer {
    const fn new(unix_escapes: bool) -> Self {
        Self {
            unix_escapes,
            tokens: Vec::new(),
            current: String::new(),
            quote: QuoteState::None,
            has_token: false,
        }
    }

    fn tokenize(&mut self, raw: &str) -> Result<(), EditorHandoffError> {
        let mut chars = raw.chars().peekable();
        while let Some(ch) = chars.next() {
            match self.quote {
                QuoteState::Single => self.step_single_quoted(ch),
                QuoteState::Double => self.step_double_quoted(ch, &mut chars),
                QuoteState::None => self.step_unquoted(ch, &mut chars)?,
            }
        }
        if self.quote != QuoteState::None {
            return Err(EditorHandoffError::InvalidCommand(
                "unclosed quote in editor command".to_owned(),
            ));
        }
        if self.has_token {
            self.tokens.push(std::mem::take(&mut self.current));
        }
        Ok(())
    }

    fn step_single_quoted(&mut self, ch: char) {
        if ch == '\'' {
            self.quote = QuoteState::None;
        } else {
            self.current.push(ch);
        }
    }

    fn step_double_quoted(
        &mut self,
        ch: char,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    ) {
        if ch == '"' {
            self.quote = QuoteState::None;
            return;
        }
        let is_escaped = ch == '\\'
            && if self.unix_escapes {
                matches!(chars.peek(), Some('"' | '\\' | '$' | '`'))
            } else {
                matches!(chars.peek(), Some('"'))
            };
        if is_escaped {
            if let Some(escaped) = chars.next() {
                self.current.push(escaped);
            }
        } else {
            self.current.push(ch);
        }
    }

    fn step_unquoted(
        &mut self,
        ch: char,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    ) -> Result<(), EditorHandoffError> {
        match ch {
            '\'' => {
                self.quote = QuoteState::Single;
                self.has_token = true;
            }
            '"' => {
                self.quote = QuoteState::Double;
                self.has_token = true;
            }
            '\\' if self.unix_escapes => {
                let Some(escaped) = chars.next() else {
                    return Err(EditorHandoffError::InvalidCommand(
                        "trailing backslash escape".to_owned(),
                    ));
                };
                self.current.push(escaped);
                self.has_token = true;
            }
            ws if ws.is_whitespace() => {
                if self.has_token {
                    self.tokens.push(std::mem::take(&mut self.current));
                    self.has_token = false;
                }
            }
            other => {
                self.current.push(other);
                self.has_token = true;
            }
        }
        Ok(())
    }

    fn into_command(self) -> Result<EditorCommand, EditorHandoffError> {
        let mut iter = self.tokens.into_iter();
        let Some(program) = iter.next().filter(|p| !p.is_empty()) else {
            return Err(EditorHandoffError::InvalidCommand(
                "editor command is empty".to_owned(),
            ));
        };
        Ok(EditorCommand {
            program,
            args: iter.collect(),
        })
    }
}

/// Formats the initial contents of the temporary comment file with `#`-prefixed context lines
/// separated by [`EDITOR_SCISSORS_LINE`].
#[must_use]
pub fn format_editor_buffer(request: &EditorHandoffRequest) -> String {
    let mut out = String::new();
    let trimmed_body = request.current_body.trim_end_matches(['\r', '\n']);
    if !trimmed_body.is_empty() {
        out.push_str(trimmed_body);
        out.push('\n');
    }
    out.push('\n');
    let _ = writeln!(out, "{EDITOR_SCISSORS_LINE}");
    out.push_str("# diffvet review comment\n");
    let _ = writeln!(
        out,
        "# Anchor: {}",
        sanitize_comment_line(&request.anchor_label)
    );
    out.push_str("# Everything below the scissors line above is ignored and stripped on save.\n");
    out.push_str("# Quit with non-zero exit (e.g. :cq in Vim) to discard external edits.\n");

    if !request.context_lines.is_empty() {
        out.push_str("#\n# Context:\n");
        for line in &request.context_lines {
            let _ = writeln!(out, "#   {}", sanitize_comment_line(line));
        }
    }

    out
}

/// Strips the `#`-commented context section from text read back after `$EDITOR` exits,
/// normalizing line endings and trimming leading/trailing blank padding while preserving
/// user-authored `#` lines (Markdown headings, Rust `#[...]` attributes, C# `#pragma`) above
/// [`EDITOR_SCISSORS_LINE`].
///
/// If the reviewer removed [`EDITOR_SCISSORS_LINE`], falls back to stripping only the contiguous
/// trailing `#`-prefixed comment footer at the end of the file.
#[must_use]
pub fn strip_editor_comments(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut kept: Vec<&str> = if let Some(scissors_idx) = lines
        .iter()
        .position(|line| line.trim_end() == EDITOR_SCISSORS_LINE)
    {
        lines[..scissors_idx].to_vec()
    } else {
        // Fallback when user removed the scissors line: strip only a trailing `#` comment block
        // at EOF so `#`-prefixed code/Markdown lines inside the comment body are still preserved.
        let mut end = lines.len();
        while end > 0 && (lines[end - 1].trim().is_empty() || lines[end - 1].starts_with('#')) {
            end -= 1;
        }
        lines[..end].to_vec()
    };

    while kept.last().is_some_and(|line| line.trim().is_empty()) {
        kept.pop();
    }
    while kept.first().is_some_and(|line| line.trim().is_empty()) {
        kept.remove(0);
    }

    kept.join("\n")
}

/// Runs a full `$VISUAL` / `$EDITOR` handoff for `request`, reading back the edited comment with
/// `#` context lines stripped.
///
/// The caller must suspend TUI raw mode and leave the alternate screen before calling this
/// function, and resume them afterward.
///
/// # Errors
/// Returns [`EditorHandoffError`] if editor resolution, temp file I/O, process launch, or exit
/// status fails.
pub fn run_editor_handoff(
    request: &EditorHandoffRequest,
) -> Result<EditorHandoffOutcome, EditorHandoffError> {
    let command = resolve_editor_command()?;
    run_editor_handoff_with_command(request, &command)
}

/// Runs an external editor handoff using an explicit [`EditorCommand`] (deterministic for tests).
///
/// # Errors
/// Returns [`EditorHandoffError`] on temp file I/O, spawn failure, or non-zero exit status.
pub fn run_editor_handoff_with_command(
    request: &EditorHandoffRequest,
    command: &EditorCommand,
) -> Result<EditorHandoffOutcome, EditorHandoffError> {
    let initial = format_editor_buffer(request);
    let temp = TempCommentFile::create(&initial).map_err(EditorHandoffError::TempFile)?;

    let status = Command::new(&command.program)
        .args(&command.args)
        .arg(temp.path())
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|source| EditorHandoffError::Launch {
            program: command.program.clone(),
            source,
        })?;

    if !status.success() {
        return Err(EditorHandoffError::NonZeroExit {
            program: command.program.clone(),
            status: status.code(),
        });
    }

    let raw_after = fs::read_to_string(temp.path()).map_err(EditorHandoffError::TempFile)?;
    let parsed = strip_editor_comments(&raw_after);
    let baseline = strip_editor_comments(&initial);

    if parsed == baseline {
        Ok(EditorHandoffOutcome::Unchanged)
    } else {
        Ok(EditorHandoffOutcome::Updated(parsed))
    }
}

fn sanitize_comment_line(line: &str) -> String {
    line.chars()
        .filter(|&ch| ch != '\r' && ch != '\n')
        .collect()
}

/// RAII temporary comment file created exclusively (`create_new`, `0600` on Unix) and deleted on drop.
struct TempCommentFile {
    path: PathBuf,
}

impl TempCommentFile {
    fn create(contents: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir();
        let pid = std::process::id();

        let mut attempts = 0usize;
        while attempts < MAX_TEMP_ATTEMPTS {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let now_nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let token = RandomState::new().hash_one((pid, seq, now_nanos, Instant::now()));
            let candidate = dir.join(format!("diffvet-comment-{pid}-{token:016x}.md"));
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }

            match options.open(&candidate) {
                Ok(mut file) => {
                    let guard = Self { path: candidate };
                    file.write_all(contents.as_bytes())?;
                    file.flush()?;
                    return Ok(guard);
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    attempts += 1;
                }
                Err(err) => return Err(err),
            }
        }

        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique temporary comment file",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCommentFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EDITOR_SCISSORS_LINE, EditorCommand, EditorHandoffError, EditorHandoffOutcome,
        EditorHandoffRequest, TempCommentFile, format_editor_buffer, parse_editor_command,
        parse_editor_command_for_platform, resolve_editor_command_from,
        run_editor_handoff_with_command, strip_editor_comments,
    };

    #[test]
    fn resolves_visual_over_editor_and_handles_quoted_arguments() {
        let cmd = resolve_editor_command_from(Some("nvim -u NONE"), Some("vim")).unwrap();
        assert_eq!(cmd.program, "nvim");
        assert_eq!(cmd.args, vec!["-u", "NONE"]);

        let fallback = resolve_editor_command_from(Some("   "), Some("code --wait")).unwrap();
        assert_eq!(fallback.program, "code");
        assert_eq!(fallback.args, vec!["--wait"]);

        let quoted =
            parse_editor_command("\"/path with spaces/my editor\" --flag 'two words'").unwrap();
        assert_eq!(quoted.program, "/path with spaces/my editor");
        assert_eq!(quoted.args, vec!["--flag", "two words"]);

        assert!(parse_editor_command("   ").is_err());
        assert!(parse_editor_command("vim \"unclosed").is_err());

        // Windows backslash paths stay intact when Unix backslash escaping is disabled.
        let win_unquoted =
            parse_editor_command_for_platform(r"C:\Users\dev\nvim.exe --wait", false).unwrap();
        assert_eq!(win_unquoted.program, r"C:\Users\dev\nvim.exe");
        assert_eq!(win_unquoted.args, vec!["--wait"]);

        let win_quoted =
            parse_editor_command_for_platform(r#""C:\Program Files\Vim\vim.exe" -u NONE"#, false)
                .unwrap();
        assert_eq!(win_quoted.program, r"C:\Program Files\Vim\vim.exe");
        assert_eq!(win_quoted.args, vec!["-u", "NONE"]);
    }

    #[test]
    fn formats_context_comments_and_strips_commented_lines_on_readback() {
        let req = EditorHandoffRequest {
            current_body: "## Fix\n#[cfg(test)]\nInitial draft".to_owned(),
            anchor_label: "src/auth.rs:L2-L2".to_owned(),
            context_lines: vec![
                "1 |  fn verify(token: &str) -> bool {".to_owned(),
                "2 | +    verify_signature(token);".to_owned(),
            ],
        };

        let buf = format_editor_buffer(&req);
        assert!(buf.contains(EDITOR_SCISSORS_LINE));
        assert!(buf.contains("# Anchor: src/auth.rs:L2-L2"));
        assert!(buf.contains("#   2 | +    verify_signature(token);"));

        // Unedited round-trip preserves `#`-prefixed review lines above the scissors line.
        assert_eq!(
            strip_editor_comments(&buf),
            "## Fix\n#[cfg(test)]\nInitial draft"
        );

        // Multi-paragraph edited body preserves internal blank lines & `#` lines above scissors.
        let edited = format!(
            "## Summary\r\n\r\n#[derive(Debug)] should be kept.\r\n#pragma warning restore\r\n\r\n{EDITOR_SCISSORS_LINE}\r\n# Anchor: src/auth.rs:L2-L2\r\n"
        );
        assert_eq!(
            strip_editor_comments(&edited),
            "## Summary\n\n#[derive(Debug)] should be kept.\n#pragma warning restore"
        );

        // Fallback when user deletes the scissors line strips only trailing `#` footer lines.
        let without_scissors =
            "## Heading\nKeep this body\n\n# diffvet review comment\n# trailing\n";
        assert_eq!(
            strip_editor_comments(without_scissors),
            "## Heading\nKeep this body"
        );
    }

    #[test]
    fn temp_comment_file_uses_randomized_name_and_cleans_up_automatically_on_drop() {
        let path = {
            let tmp = TempCommentFile::create("hello").unwrap();
            let p = tmp.path().to_path_buf();
            assert!(p.exists());
            let name = p.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with("diffvet-comment-"));
            assert!(
                p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            );
            // Token segment after `diffvet-comment-{pid}-` must be 16 hex chars.
            let token = name
                .trim_end_matches(".md")
                .rsplit('-')
                .next()
                .expect("token suffix");
            assert_eq!(token.len(), 16, "unexpected temp filename: {name}");
            assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
            p
        };
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn handoff_executes_external_editor_updates_body_and_handles_abort_or_unchanged() {
        let req = EditorHandoffRequest {
            current_body: "Old body".to_owned(),
            anchor_label: "src/lib.rs:L10-L12".to_owned(),
            context_lines: vec!["10 | +let x = 1;".to_owned()],
        };

        // 1. Editor rewrites file with new feedback while keeping the scissors footer.
        let write_cmd = EditorCommand {
            program: "/bin/sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                format!(
                    "printf 'Edited from external editor\\n\\nWith details.\\n\\n{EDITOR_SCISSORS_LINE}\\n# ignored\\n' > \"$1\""
                ),
                "sh".to_owned(),
            ],
        };
        let outcome = run_editor_handoff_with_command(&req, &write_cmd).unwrap();
        assert_eq!(
            outcome,
            EditorHandoffOutcome::Updated(
                "Edited from external editor\n\nWith details.".to_owned()
            )
        );

        // 2. Editor exits 0 without touching the file -> Unchanged.
        let noop_cmd = EditorCommand {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "exit 0".to_owned(), "sh".to_owned()],
        };
        assert_eq!(
            run_editor_handoff_with_command(&req, &noop_cmd).unwrap(),
            EditorHandoffOutcome::Unchanged
        );

        // 3. Editor exits non-zero (e.g. `:cq`) -> NonZeroExit error, does not silently overwrite.
        let abort_cmd = EditorCommand {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "exit 1".to_owned(), "sh".to_owned()],
        };
        let err = run_editor_handoff_with_command(&req, &abort_cmd).unwrap_err();
        assert!(matches!(
            err,
            EditorHandoffError::NonZeroExit {
                status: Some(1),
                ..
            }
        ));

        // 4. Missing binary returns Launch error cleanly.
        let missing_cmd = EditorCommand {
            program: "/nonexistent/diffvet-editor-binary".to_owned(),
            args: Vec::new(),
        };
        assert!(matches!(
            run_editor_handoff_with_command(&req, &missing_cmd).unwrap_err(),
            EditorHandoffError::Launch { .. }
        ));
    }
}
