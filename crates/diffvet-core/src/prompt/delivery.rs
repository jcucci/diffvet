//! Delivery targets (`clipboard`, `stdout`, `file:<path>`, `none`) and optional
//! `[aidlc].command_hook` execution for compiled review gate prompts.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};

use crate::config::OutputTarget;
use crate::prompt::CompiledPrompt;
use crate::{Error, Result};

/// Abstraction for copying text to a clipboard backend (injectable for headless tests).
pub trait ClipboardProvider {
    /// Copies `text` to the clipboard.
    ///
    /// # Errors
    /// Returns [`Error::DeliveryFailed`] if no clipboard backend is available or copying fails.
    fn copy(&mut self, text: &str) -> Result<()>;
}

/// Platform-native clipboard backend using standard OS utilities (`pbcopy`, `wl-copy`/`xclip`/`xsel`,
/// or `clip`) with zero external dependencies.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClipboard;

impl ClipboardProvider for SystemClipboard {
    fn copy(&mut self, text: &str) -> Result<()> {
        let candidates = clipboard_candidates();
        let mut last_error: Option<String> = None;

        for (program, args) in candidates {
            match run_clipboard_command_with_stdin(program, args, text.as_bytes()) {
                Ok(status) if status.success() => return Ok(()),
                Ok(status) => {
                    let detail = format!(
                        "`{program}` exited with status {}",
                        status
                            .code()
                            .map_or_else(|| "signal".to_owned(), |c| c.to_string())
                    );
                    last_error = Some(detail);
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    last_error = Some(format!("failed to launch `{program}`: {err}"));
                }
            }
        }

        let tried: Vec<&str> = candidates.iter().map(|(prog, _)| *prog).collect();
        let message = match last_error {
            Some(detail) => format!(
                "{detail} (tried: {}; use `--output stdout` or `--output file:<path>` as an alternative)",
                tried.join(", ")
            ),
            None => format!(
                "no supported clipboard utility found on PATH (tried: {}); install one or use `--output stdout` / `--output file:<path>`",
                tried.join(", ")
            ),
        };

        Err(Error::DeliveryFailed {
            target: OutputTarget::Clipboard.to_string(),
            message,
        })
    }
}

/// Options controlling how [`deliver_prompt`] resolves file paths and runs command hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryOptions {
    /// Base directory used to resolve relative `file:<path>` destinations and hook working directory.
    pub base_dir: PathBuf,
    /// When `true`, executes the optional `[aidlc].command_hook` after primary target delivery.
    pub run_hook: bool,
}

impl DeliveryOptions {
    /// Creates default delivery options anchored to `base_dir` with `run_hook = true`.
    #[must_use]
    pub fn for_dir(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
            run_hook: true,
        }
    }
}

/// Summary describing how a compiled prompt was delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryReport {
    /// Primary delivery target executed.
    pub target: OutputTarget,
    /// Resolved path written when `target` was [`OutputTarget::File`].
    pub written_file: Option<PathBuf>,
    /// Whether the configured `[aidlc].command_hook` was executed.
    pub hook_executed: bool,
}

/// Delivers `prompt` to `target` using standard output and [`SystemClipboard`], then executes
/// `command_hook` if provided and enabled in `options`.
///
/// # Errors
/// Returns [`Error::DeliveryFailed`] if primary target delivery fails, or
/// [`Error::CommandHookFailed`] if the configured command hook fails to spawn or exits non-zero.
pub fn deliver_prompt(
    prompt: &CompiledPrompt,
    target: &OutputTarget,
    command_hook: Option<&[String]>,
    options: &DeliveryOptions,
) -> Result<DeliveryReport> {
    let mut stdout = io::stdout().lock();
    let mut clipboard = SystemClipboard;
    deliver_prompt_with(
        prompt,
        target,
        command_hook,
        options,
        &mut stdout,
        &mut clipboard,
    )
}

/// Delivers `prompt` to `target` using caller-supplied `stdout_writer` and `clipboard` backends,
/// then executes `command_hook` if provided and enabled in `options`.
///
/// # Errors
/// Returns [`Error::DeliveryFailed`] if primary target delivery fails, or
/// [`Error::CommandHookFailed`] if the configured command hook fails to spawn or exits non-zero.
pub fn deliver_prompt_with<W: Write, C: ClipboardProvider>(
    prompt: &CompiledPrompt,
    target: &OutputTarget,
    command_hook: Option<&[String]>,
    options: &DeliveryOptions,
    stdout_writer: &mut W,
    clipboard: &mut C,
) -> Result<DeliveryReport> {
    let written_file = match target {
        OutputTarget::Clipboard => {
            clipboard.copy(&prompt.markdown)?;
            None
        }
        OutputTarget::Stdout => {
            if let Err(err) = stdout_writer
                .write_all(prompt.markdown.as_bytes())
                .and_then(|()| stdout_writer.flush())
            {
                if err.kind() != io::ErrorKind::BrokenPipe {
                    return Err(Error::DeliveryFailed {
                        target: target.to_string(),
                        message: err.to_string(),
                    });
                }
            }
            None
        }
        OutputTarget::File(raw_path) => {
            let resolved = if raw_path.is_absolute() {
                raw_path.clone()
            } else {
                options.base_dir.join(raw_path)
            };
            if let Some(parent) = resolved.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|err| Error::DeliveryFailed {
                        target: target.to_string(),
                        message: format!(
                            "could not create parent directory `{}`: {err}",
                            parent.display()
                        ),
                    })?;
                }
            }
            fs::write(&resolved, prompt.markdown.as_bytes()).map_err(|err| {
                Error::DeliveryFailed {
                    target: target.to_string(),
                    message: format!("could not write `{}`: {err}", resolved.display()),
                }
            })?;
            Some(resolved)
        }
        OutputTarget::None => None,
    };

    let hook_executed = match (options.run_hook, command_hook) {
        (true, Some(hook)) => {
            run_command_hook(hook, prompt, &options.base_dir)?;
            true
        }
        _ => false,
    };

    Ok(DeliveryReport {
        target: target.clone(),
        written_file,
        hook_executed,
    })
}

fn run_command_hook(hook: &[String], prompt: &CompiledPrompt, base_dir: &Path) -> Result<()> {
    let Some((program, args)) = hook.split_first() else {
        return Err(Error::CommandHookFailed {
            command: String::new(),
            exit_code: None,
            stderr: "command_hook is empty".to_owned(),
        });
    };

    let display_cmd = hook.join(" ");
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let envs = [
        ("DIFFVET_VERDICT", prompt.verdict.as_str()),
        ("DIFFVET_SCOPE", prompt.scope_label.as_str()),
    ];

    let output = run_command_with_stdin(
        program,
        &arg_refs,
        prompt.markdown.as_bytes(),
        Some(base_dir),
        &envs,
    )
    .map_err(|err| Error::CommandHookFailed {
        command: display_cmd.clone(),
        exit_code: None,
        stderr: err.to_string(),
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if stderr.is_empty() {
            format!(
                "exited with status {}",
                output
                    .status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| code.to_string())
            )
        } else {
            stderr
        };
        return Err(Error::CommandHookFailed {
            command: display_cmd,
            exit_code: output.status.code(),
            stderr: message,
        });
    }

    Ok(())
}

/// Runs a clipboard utility with `stdout` and `stderr` redirected to `/dev/null` and waits only
/// for the parent process to exit.
///
/// Linux clipboard tools such as `xclip` and `wl-copy` fork a background daemon to serve
/// selection requests; piping their stdout/stderr and calling `wait_with_output()` would block
/// indefinitely until another application overwrites the clipboard.
fn run_clipboard_command_with_stdin(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
) -> io::Result<ExitStatus> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let maybe_stdin = child.stdin.take();

    std::thread::scope(|scope| {
        let writer = maybe_stdin.map(|mut stdin| {
            scope.spawn(move || -> io::Result<()> {
                stdin.write_all(stdin_bytes)?;
                stdin.flush()
            })
        });

        let status = child.wait()?;
        if let Some(handle) = writer {
            if let Ok(Err(err)) = handle.join() {
                if err.kind() != io::ErrorKind::BrokenPipe {
                    return Err(err);
                }
            }
        }
        Ok(status)
    })
}

fn run_command_with_stdin(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
) -> io::Result<Output> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for &(key, value) in envs {
        cmd.env(key, value);
    }

    let mut child = cmd.spawn()?;
    let maybe_stdin = child.stdin.take();

    std::thread::scope(|scope| {
        let writer = maybe_stdin.map(|mut stdin| {
            scope.spawn(move || -> io::Result<()> {
                stdin.write_all(stdin_bytes)?;
                stdin.flush()
            })
        });

        let output = child.wait_with_output()?;
        if let Some(handle) = writer {
            if let Ok(Err(err)) = handle.join() {
                if err.kind() != io::ErrorKind::BrokenPipe {
                    return Err(err);
                }
            }
        }
        Ok(output)
    })
}

#[cfg(target_os = "macos")]
fn clipboard_candidates() -> &'static [(&'static str, &'static [&'static str])] {
    &[("pbcopy", &[])]
}

#[cfg(target_os = "windows")]
fn clipboard_candidates() -> &'static [(&'static str, &'static [&'static str])] {
    &[("clip", &[])]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn clipboard_candidates() -> &'static [(&'static str, &'static [&'static str])] {
    const WAYLAND_FIRST: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    const X11_FIRST: &[(&str, &[&str])] = &[
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("wl-copy", &[]),
    ];

    let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|val| !val.is_empty());
    if is_wayland { WAYLAND_FIRST } else { X11_FIRST }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::{Duration, Instant};

    use super::run_clipboard_command_with_stdin;

    #[test]
    fn clipboard_command_does_not_block_when_child_forks_daemon() {
        let start = Instant::now();
        let status = run_clipboard_command_with_stdin(
            "/bin/sh",
            &["-c", "cat >/dev/null; sleep 2 &"],
            b"compiled prompt payload\n",
        )
        .unwrap();
        assert!(status.success());
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "clipboard command hung waiting on backgrounded child: {:?}",
            start.elapsed()
        );
    }
}
