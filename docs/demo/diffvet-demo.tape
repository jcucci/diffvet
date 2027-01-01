# Charm VHS declarative demo script for `diffvet` v1.1.0
#
# Showcases:
#   1. `diffvet check --staged --fail-on warn` showing all 4 review groups
#      (Flagged, Core Logic, Tests, Mechanical) and 3 concrete agent smells
#   2. `diffvet review --staged` Ratatui TUI:
#      - Compact directory-tree sidebar per review group + color-coded A/M/D/R badges
#      - Flagged triage + right-pane border-embedded scrollbar & Top/NN%/Bot badge
#      - Core Logic & dedicated Tests review group auto-advance
#      - One-keystroke bulk-approving & collapsing Mechanical noise + Gate Verdict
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
Set Theme { "name": "RustDocsCoal", "black": "#1c1f22", "red": "#e8635b", "green": "#4dc482", "yellow": "#e5a446", "blue": "#6ea8e5", "magenta": "#c59ce6", "cyan": "#5cb8c4", "white": "#d9dde3", "brightBlack": "#6f7782", "brightRed": "#f2847d", "brightGreen": "#6ad49a", "brightYellow": "#f0bc6b", "brightBlue": "#91bef0", "brightMagenta": "#d8b9f2", "brightCyan": "#7dceca", "brightWhite": "#eef1f5", "background": "#151719", "foreground": "#d9dde3", "selection": "#233447", "cursor": "#e07b4f" }

# Prepare a deterministic, isolated demo repository before recording starts.
Hide
Type "DEMO_ROOT=/tmp/diffvet-vhs-demo" Enter
Type "./docs/demo/setup-demo.sh $DEMO_ROOT" Enter
Type "cd $DEMO_ROOT/repo" Enter
Type "export XDG_CONFIG_HOME=$DEMO_ROOT/.xdg" Enter
Type "export GIT_CONFIG_GLOBAL=$DEMO_ROOT/.gitconfig" Enter
Type "export COLORTERM=truecolor TERM=xterm-256color" Enter
Type "export PS1='\[\e[38;2;224;123;79m\]\$\[\e[0m\] '" Enter
Type "clear" Enter
Sleep 350ms
Show

# --- Act 1: Deterministic headless smell check (4 review groups) ---
Sleep 300ms
Type "diffvet check --staged --fail-on warn"
Sleep 200ms
Enter
Sleep 2600ms

# --- Act 2: Interactive Ratatui review TUI ---
Type "diffvet review --staged"
Sleep 200ms
Enter
Sleep 2000ms

# Flagged #1 (tests/auth_tests.rs): keep both tampered-test smells
Type "f"
Sleep 450ms
Type "jjjjjj"
Sleep 300ms
Type "f"
Sleep 650ms

# Jump to Flagged #2 (src/payments/worker.ts): Hunk 1 shows scrollbar & Top badge;
# approve Hunk 1 to advance to Hunk 2 (processPayment) with scrollbar sliding to NN%
Space
Sleep 950ms
Type "a"
Sleep 850ms

# Flagged #2 Hunk 2: keep swallowed-catch smell & leave a hunk-anchored note
Type "f"
Sleep 500ms
Type "c"
Sleep 300ms
Type "Propagate payment failure to caller"
Sleep 350ms
Ctrl+S
Sleep 1400ms

# Advance through Core Logic (billing.rs [M] -> legacy_fee.rs [D] -> refunds.rs [A] -> tax/rates.rs [R])
Space
Sleep 750ms
Type "a"
Sleep 550ms
Type "a"
Sleep 650ms
Type "a"
Sleep 600ms
Type "a"
Sleep 750ms

# Dedicated Tests review group (billing_tests.rs [A] -> refund_tests.rs [M])
Type "a"
Sleep 600ms
Type "a"
Sleep 750ms

# Now on Mechanical lane (3 files): bulk-approve & collapse mechanical noise in one keystroke
Type "A"
Sleep 1200ms

# Open Gate Verdict modal (REQUEST_CHANGES + compiled Markdown prompt preview)
Type "v"
Sleep 2400ms
Enter
Sleep 450ms

# --- Act 3: Print compiled file:line-anchored AIDLC prompt ---
Type "clear"
Enter
Sleep 200ms
Type "diffvet prompt"
Sleep 200ms
Enter
Sleep 3000ms
