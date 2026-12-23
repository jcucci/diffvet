# Charm VHS declarative demo script for `diffvet`
#
# Showcases:
#   1. `diffvet check --staged --fail-on warn` catching tampered tests & swallowed exceptions
#   2. `diffvet review --staged` Ratatui TUI: risk-ordered triage, inline comment,
#      bulk-approving & collapsing mechanical noise, and Gate Verdict preview
#   3. `diffvet prompt` printing the file:line-anchored AIDLC agent feedback prompt
#
# Regenerate deterministically from the repository root:
#   ./docs/demo/render.sh

Output docs/demo/diffvet-demo-raw.mp4

Set Shell "bash"
Set FontFamily "JetBrainsMono Nerd Font"
Set FontSize 17
Set LineHeight 1.18
Set Width 1520
Set Height 856
Set Padding 20
Set Framerate 30
Set TypingSpeed 36ms
Set CursorBlink false
Set Theme { "name": "ObsidianTerminal", "black": "#161c28", "red": "#f85149", "green": "#34d399", "yellow": "#f59e0b", "blue": "#58a6ff", "magenta": "#d2a8ff", "cyan": "#39c5cf", "white": "#e6edf3", "brightBlack": "#6e7681", "brightRed": "#ff7b72", "brightGreen": "#4adeaa", "brightYellow": "#fbbf24", "brightBlue": "#79c0ff", "brightMagenta": "#e2c5ff", "brightCyan": "#56d4dd", "brightWhite": "#f0f6fc", "background": "#0b0e14", "foreground": "#e6edf3", "selection": "#1f3a5f", "cursor": "#34d399" }

# Prepare a deterministic, isolated demo repository before recording starts.
Hide
Type "DEMO_ROOT=/tmp/diffvet-vhs-demo" Enter
Type "./docs/demo/setup-demo.sh $DEMO_ROOT" Enter
Type "cd $DEMO_ROOT/repo" Enter
Type "export XDG_CONFIG_HOME=$DEMO_ROOT/.xdg" Enter
Type "export GIT_CONFIG_GLOBAL=$DEMO_ROOT/.gitconfig" Enter
Type "export COLORTERM=truecolor TERM=xterm-256color" Enter
Type "export PS1='\[\e[38;2;52;211;153m\]\$\[\e[0m\] '" Enter
Type "clear" Enter
Sleep 350ms
Show

# --- Act 1: Deterministic headless smell check ---
Sleep 300ms
Type "diffvet check --staged --fail-on warn"
Sleep 200ms
Enter
Sleep 2800ms

# --- Act 2: Interactive Ratatui review TUI ---
Type "diffvet review --staged"
Sleep 200ms
Enter
Sleep 2000ms

# Flagged #1 (tests/auth_tests.rs): keep both tampered-test smells
Type "f"
Sleep 550ms
Type "jjjjjj"
Sleep 350ms
Type "f"
Sleep 700ms

# Jump to Flagged #2 (src/worker.ts: swallowed catch), keep smell & leave a note
Space
Sleep 1300ms
Type "f"
Sleep 550ms
Type "c"
Sleep 350ms
Type "Propagate payment failure to caller"
Sleep 400ms
Ctrl+S
Sleep 1100ms

# Jump to Core Logic (src/billing.rs) and approve the clean hunk
Space
Sleep 1100ms
Type "a"
Sleep 950ms

# Now on Mechanical lane (4 files): bulk-approve & collapse mechanical noise in one keystroke
Type "A"
Sleep 1400ms

# Open Gate Verdict modal (REQUEST_CHANGES + compiled Markdown prompt preview)
Type "v"
Sleep 2500ms
Enter
Sleep 450ms

# --- Act 3: Print compiled file:line-anchored AIDLC prompt ---
Type "clear"
Enter
Sleep 200ms
Type "diffvet prompt"
Sleep 200ms
Enter
Sleep 3400ms
