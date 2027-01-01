# Charm VHS declarative screenshot script for `diffvet` v1.1.0 marketing screens.
#
# Captures 3 lossless 1520x856 PNG screenshots into docs/demo/.screens/:
#   1. diffvet-v1-1-sidebar-tree.png     — 4 review groups, compact directory tree, A/M/D/R badges
#   2. diffvet-v1-1-scroll-progress.png  — border-embedded right-pane scrollbar + NN% badge + inline triage
#   3. diffvet-v1-1-split-view.png       — [SPLIT] mode with synchronized scrollbar, NN% badge, and [M] title tag

Set Shell "bash"
Set FontFamily "JetBrainsMono Nerd Font"
Set FontSize 17
Set LineHeight 1.18
Set Width 1520
Set Height 856
Set Padding 20
Set Framerate 30
Set TypingSpeed 20ms
Set CursorBlink false
Set Theme { "name": "RustDocsCoal", "black": "#1c1f22", "red": "#e8635b", "green": "#4dc482", "yellow": "#e5a446", "blue": "#6ea8e5", "magenta": "#c59ce6", "cyan": "#5cb8c4", "white": "#d9dde3", "brightBlack": "#6f7782", "brightRed": "#f2847d", "brightGreen": "#6ad49a", "brightYellow": "#f0bc6b", "brightBlue": "#91bef0", "brightMagenta": "#d8b9f2", "brightCyan": "#7dceca", "brightWhite": "#eef1f5", "background": "#151719", "foreground": "#d9dde3", "selection": "#233447", "cursor": "#e07b4f" }

Hide
Type "mkdir -p docs/demo/.screens" Enter
Type "DEMO_ROOT=/tmp/diffvet-vhs-screens-demo" Enter
Type "./docs/demo/setup-demo.sh $DEMO_ROOT" Enter
Type "cd $DEMO_ROOT/repo" Enter
Type "export XDG_CONFIG_HOME=$DEMO_ROOT/.xdg" Enter
Type "export GIT_CONFIG_GLOBAL=$DEMO_ROOT/.gitconfig" Enter
Type "export COLORTERM=truecolor TERM=xterm-256color" Enter
Type "diffvet review --staged" Enter
Sleep 1500ms

# Keep both smells on Flagged #1 (tests/auth_tests.rs) so Flagged badges look realistic
Type "f"
Sleep 250ms
Type "jjjjjj"
Sleep 250ms
Type "f"
Sleep 300ms

# Jump to Flagged #2 (src/payments/worker.ts), jump to hunk 2 (processPayment), keep smell & add note
Space
Sleep 400ms
Type "]h"
Sleep 350ms
Type "f"
Sleep 300ms
Type "c"
Sleep 250ms
Type "Propagate payment failure to caller"
Sleep 250ms
Ctrl+S
Sleep 450ms

# Screen 2: Scroll progress scrollbar + NN% badge + kept smell + inline note + occupied footer
Show
Sleep 250ms
Screenshot docs/demo/.screens/diffvet-v1-1-scroll-progress.png
Sleep 200ms

# Screen 3: Toggle [SPLIT] side-by-side mode on the same multi-hunk file
Hide
Type "S"
Sleep 450ms
Show
Sleep 250ms
Screenshot docs/demo/.screens/diffvet-v1-1-split-view.png
Sleep 200ms

# Return to unified mode and select Core Logic added file (crates/checkout/src/refunds.rs [A])
Hide
Type "S"
Sleep 300ms
# Move focus to sidebar and navigate to refunds.rs (Flagged #2 -> billing -> legacy_fee -> refunds)
Tab
Sleep 250ms
Type "jjj"
Sleep 300ms
Show
Sleep 250ms
Screenshot docs/demo/.screens/diffvet-v1-1-sidebar-tree.png
Sleep 200ms

Hide
Type "q"
Sleep 200ms
