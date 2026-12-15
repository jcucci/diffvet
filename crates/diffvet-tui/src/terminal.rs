//! Terminal lifecycle management, panic-safe restoration, and main Crossterm event loop.
//!
//! Guarantees raw mode, alternate screen, and cursor visibility are restored cleanly on:
//! - normal exit (`q` / `Ctrl+C`),
//! - early error returns, and
//! - unexpected panics (via an idempotent panic hook guarded by an atomic flag).

use std::io::{self, IsTerminal, Stdout, Write};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::state::{AppState, ReviewOutcome, ReviewSessionInput};
use crate::ui;

/// Event poll interval so the header elapsed timer ticks smoothly while idle.
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Shorter poll interval while a multi-key chord or count prefix is pending so timeout clears crisply.
const PENDING_POLL_INTERVAL: Duration = Duration::from_millis(100);

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: Once = Once::new();

/// RAII guard owning raw mode, alternate screen, and Ratatui terminal state.
///
/// Automatically restores the terminal on normal exit, error unwind, or panic.
#[derive(Debug)]
pub struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    /// Verifies an interactive TTY is attached, installs the idempotent panic-restoration hook,
    /// enters raw mode + alternate screen, and initializes a Ratatui [`Terminal`].
    ///
    /// # Errors
    /// Returns [`io::Error`] with [`io::ErrorKind::Unsupported`] when stdin or stdout is not a
    /// TTY, or any underlying terminal initialization I/O error (restoring terminal state on
    /// partial failure).
    pub fn enter() -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "interactive review requires a TTY terminal",
            ));
        }

        install_panic_hook_once();

        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, Hide) {
            restore_terminal_if_active();
            return Err(err);
        }

        let backend = CrosstermBackend::new(stdout);
        let mut terminal = match Terminal::new(backend) {
            Ok(term) => term,
            Err(err) => {
                restore_terminal_if_active();
                return Err(err);
            }
        };

        if let Err(err) = terminal.clear() {
            restore_terminal_if_active();
            return Err(err);
        }

        Ok(Self { terminal })
    }

    /// Returns mutable access to the underlying Ratatui [`Terminal`].
    pub fn terminal_mut(&mut self) -> &mut Terminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal_if_active();
    }
}

/// Installs a one-time panic hook that restores terminal state whenever a TUI session is active.
fn install_panic_hook_once() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            restore_terminal_if_active();
            previous(panic_info);
        }));
    });
}

/// Idempotently restores raw mode, leaves the alternate screen, and reveals the terminal cursor
/// if a TUI session is currently active.
pub(crate) fn restore_terminal_if_active() {
    if TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen, Show);
        let _ = stdout.flush();
    }
}

/// Launches the interactive Ratatui review TUI and runs until the user exits.
///
/// Guarantees terminal state restoration on normal exit, I/O error, and panic.
///
/// # Errors
/// Returns [`diffvet_core::Error::Io`] if stdin/stdout is not a TTY or if terminal drawing/event
/// polling encounters an I/O failure.
pub fn run_review(input: ReviewSessionInput) -> diffvet_core::Result<ReviewOutcome> {
    let mut guard = TerminalGuard::enter()?;
    let mut state = AppState::new(input);
    run_event_loop(guard.terminal_mut(), &mut state)?;
    // Explicitly restore the terminal before returning so downstream stdout/clipboard/hook
    // dispatch never writes into the alternate screen.
    drop(guard);
    Ok(state.into_outcome())
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    state: &mut AppState,
) -> io::Result<()> {
    let mut needs_redraw = true;
    let mut last_rendered_sec = state.elapsed().as_secs();

    loop {
        if state.should_quit() {
            break;
        }

        if needs_redraw {
            terminal.draw(|frame| ui::render(frame, state))?;
            last_rendered_sec = state.elapsed().as_secs();
            needs_redraw = false;
        }

        let poll_interval = if state.dispatcher().has_pending() {
            PENDING_POLL_INTERVAL
        } else {
            EVENT_POLL_INTERVAL
        };

        if event::poll(poll_interval)? {
            match event::read()? {
                Event::Key(key_event) => {
                    state.handle_key_event(key_event);
                    if state.should_quit() {
                        break;
                    }
                    needs_redraw = true;
                }
                Event::Resize(_, _) => {
                    needs_redraw = true;
                }
                Event::Mouse(_) | Event::FocusGained | Event::FocusLost | Event::Paste(_) => {}
            }
        }

        if state.tick_pending_timeout() || state.elapsed().as_secs() != last_rendered_sec {
            needs_redraw = true;
        }
    }

    Ok(())
}

/// Scoped RAII helper used to guarantee restoration logic runs on normal drop, error, and panic.
#[cfg(test)]
struct ScopedRestore<F: FnMut()> {
    on_drop: F,
}

#[cfg(test)]
impl<F: FnMut()> Drop for ScopedRestore<F> {
    fn drop(&mut self) {
        (self.on_drop)();
    }
}

#[cfg(test)]
mod tests {
    use std::panic;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{ScopedRestore, TERMINAL_ACTIVE, restore_terminal_if_active};

    #[test]
    fn restore_terminal_is_idempotent_when_inactive() {
        assert!(!TERMINAL_ACTIVE.load(Ordering::SeqCst));
        restore_terminal_if_active();
        assert!(!TERMINAL_ACTIVE.load(Ordering::SeqCst));
    }

    #[test]
    fn scoped_restore_runs_on_normal_exit_error_and_panic() {
        // Normal exit
        let restored = Arc::new(AtomicBool::new(false));
        {
            let flag = Arc::clone(&restored);
            let _guard = ScopedRestore {
                on_drop: move || flag.store(true, Ordering::SeqCst),
            };
        }
        assert!(restored.load(Ordering::SeqCst));

        // Early error return
        let restored_err = Arc::new(AtomicBool::new(false));
        let result: Result<(), &'static str> = {
            let flag = Arc::clone(&restored_err);
            let _guard = ScopedRestore {
                on_drop: move || flag.store(true, Ordering::SeqCst),
            };
            Err("simulated draw failure")
        };
        assert!(result.is_err());
        assert!(restored_err.load(Ordering::SeqCst));

        // Panic unwind
        let restored_panic = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&restored_panic);
        let caught = panic::catch_unwind(move || {
            let _guard = ScopedRestore {
                on_drop: move || flag.store(true, Ordering::SeqCst),
            };
            panic!("simulated TUI panic");
        });
        assert!(caught.is_err());
        assert!(restored_panic.load(Ordering::SeqCst));
    }
}
