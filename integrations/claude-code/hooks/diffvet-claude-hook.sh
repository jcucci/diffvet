#!/usr/bin/env bash
set -euo pipefail

# Claude Code lifecycle hook for `diffvet` shift-left quality gating.
#
# Modes:
#   --mode pre-commit  (PreToolUse matcher: "Bash")
#                      Intercepts `git commit` invocations and runs
#                      `diffvet check --staged --format markdown --fail-on error`.
#                      Exits 2 with findings on stderr to block the commit and
#                      let Claude fix the smells first.
#
#   --mode stop        (Stop hook)
#                      Runs `diffvet check --format markdown --fail-on error`
#                      before Claude finishes a turn with uncommitted edits.
#                      Honors `stop_hook_active == true` to prevent infinite
#                      loops. Exits 2 with findings on stderr so Claude fixes
#                      them before handing off to the human reviewer.
#
# Environment overrides:
#   DIFFVET_FAIL_ON=error|warn|info   Severity threshold (default: error)
#   DIFFVET_SKIP=1                    Temporarily bypass this hook

if [[ "${DIFFVET_SKIP:-0}" == "1" ]]; then
  exit 0
fi

if ! command -v diffvet >/dev/null 2>&1; then
  exit 0
fi

MODE="pre-commit"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode)
      if [[ $# -lt 2 || -z "${2:-}" ]]; then
        printf 'diffvet-claude-hook.sh: --mode requires a value (pre-commit or stop)\n' >&2
        exit 0
      fi
      MODE="$2"
      shift 2
      ;;
    *)
      shift
      ;;
  esac
done

FAIL_ON="${DIFFVET_FAIL_ON:-error}"
PAYLOAD="$(cat)"

extract_field() {
  local field="$1"
  if command -v python3 >/dev/null 2>&1; then
    printf '%s' "$PAYLOAD" | python3 -c '
import json, sys
key = sys.argv[1]
try:
    data = json.load(sys.stdin)
except Exception:
    sys.exit(0)
cur = data
for part in key.split("."):
    if isinstance(cur, dict):
        cur = cur.get(part)
    else:
        cur = None
        break
if isinstance(cur, bool):
    print("true" if cur else "false")
elif cur is not None:
    print(str(cur))
' "$field"
  elif command -v jq >/dev/null 2>&1; then
    printf '%s' "$PAYLOAD" | jq -r --arg path "$field" '
      getpath($path | split(".")) |
      if . == null then ""
      elif type == "boolean" then (if . then "true" else "false" end)
      else tostring end
    ' 2>/dev/null || true
  fi
}

WORK_DIR="$(extract_field "cwd")"
if [[ -z "$WORK_DIR" || ! -d "$WORK_DIR" ]]; then
  WORK_DIR="${CLAUDE_PROJECT_DIR:-$PWD}"
fi

case "$MODE" in
  pre-commit)
    CMD="$(extract_field "tool_input.command")"
    if [[ -z "$CMD" ]]; then
      exit 0
    fi

    # Inspect the shell command to see whether it actually runs `git commit`
    # (ignoring quoted strings and `--dry-run`/`--help`), extract any `-C <dir>`
    # target, and decide whether to check `--staged` or the full working tree
    # (for `git commit -a`, `git commit <paths>`, or chained `git add && git commit`).
    COMMIT_INSPECT=""
    if command -v python3 >/dev/null 2>&1; then
      COMMIT_INSPECT="$(
        python3 - "$CMD" <<'PY'
import shlex, sys

cmd = sys.argv[1]
try:
    lex = shlex.shlex(cmd, posix=True, punctuation_chars=";&|")
    lex.whitespace_split = True
    tokens = list(lex)
except ValueError:
    print("FALLBACK")
    sys.exit(0)

# Split into command segments separated by shell control operators.
segments = []
current = []
for tok in tokens:
    if tok in (";", "&&", "||", "|", "&"):
        if current:
            segments.append(current)
            current = []
    else:
        current.append(tok)
if current:
    segments.append(current)

def strip_env_prefix(seg):
    idx = 0
    while idx < len(seg):
        tok = seg[idx]
        if tok == "env":
            idx += 1
            continue
        if "=" in tok and not tok.startswith("-") and tok.split("=", 1)[0].isidentifier():
            idx += 1
            continue
        break
    return seg[idx:]

saw_git_add = False
for raw_seg in segments:
    seg = strip_env_prefix(raw_seg)
    if not seg or seg[0] != "git":
        continue
    i = 1
    repo_dir = ""
    while i < len(seg):
        tok = seg[i]
        if tok == "-C" and i + 1 < len(seg):
            repo_dir = seg[i + 1]
            i += 2
            continue
        if tok.startswith("-C") and len(tok) > 2:
            repo_dir = tok[2:]
            i += 1
            continue
        if tok in ("-c", "--git-dir", "--work-tree") and i + 1 < len(seg):
            i += 2
            continue
        if tok.startswith("-"):
            i += 1
            continue
        break
    if i >= len(seg):
        continue
    subcmd = seg[i]
    rest = seg[i + 1:]
    if subcmd == "add":
        saw_git_add = True
        continue
    if subcmd != "commit":
        continue
    if any(arg in ("--dry-run", "--help", "-h") for arg in rest):
        continue

    check_working_tree = saw_git_add
    j = 0
    opts_taking_value = {
        "-m", "--message", "-F", "--file", "-C", "--reuse-message",
        "-c", "--reedit-message", "--fixup", "--squash", "--author",
        "--date", "-t", "--template", "-u", "--untracked-files",
        "--cleanup", "-S", "--gpg-sign", "--trailer", "--pathspec-from-file",
    }
    while j < len(rest):
        arg = rest[j]
        if arg == "--":
            if j + 1 < len(rest):
                check_working_tree = True
            break
        if arg in ("-a", "--all", "--include", "-i", "--only", "-o"):
            check_working_tree = True
            j += 1
            continue
        if arg in opts_taking_value:
            j += 2
            continue
        if arg.startswith("-") and not arg.startswith("--"):
            # Combined short flags such as `-am`, `-avm`, or `-sm`
            if "a" in arg[1:]:
                check_working_tree = True
            if arg[-1] in ("m", "F", "C", "c", "t", "u", "S"):
                j += 2
            else:
                j += 1
            continue
        if not arg.startswith("-"):
            # Positional pathspec passed directly to `git commit <files>`
            check_working_tree = True
        j += 1

    scope = "working-tree" if check_working_tree else "staged"
    print(f"MATCH\t{scope}\t{repo_dir}")
    sys.exit(0)

print("SKIP")
PY
      )"
    else
      COMMIT_INSPECT="FALLBACK"
    fi

    SCOPE="staged"
    TARGET_DIR="$WORK_DIR"
    if [[ "$COMMIT_INSPECT" == "SKIP" ]]; then
      exit 0
    elif [[ "$COMMIT_INSPECT" == "FALLBACK" ]]; then
      if ! printf '%s' "$CMD" | grep -Eq '(^|[;&|[:space:]])git([[:space:]]+-[Cc][[:space:]]+[^[:space:]]+)*[[:space:]]+commit([[:space:]]|$)'; then
        exit 0
      fi
      if printf '%s' "$CMD" | grep -Eq 'git[[:space:]].*commit[[:space:]].*(--dry-run|--help|[[:space:]]-h([[:space:]]|$))'; then
        exit 0
      fi
      if printf '%s' "$CMD" | grep -Eq '(^|[;&|[:space:]])git[[:space:]]+add([[:space:]]|$)|commit[[:space:]].*([[:space:]]--all([[:space:]]|$)|[[:space:]]-[[:alnum:]]*a[[:alnum:]]*([[:space:]]|$))'; then
        SCOPE="working-tree"
      fi
    else
      IFS=$'\t' read -r _tag SCOPE REPO_OVERRIDE <<<"$COMMIT_INSPECT"
      if [[ -n "${REPO_OVERRIDE:-}" ]]; then
        if [[ "$REPO_OVERRIDE" == /* ]]; then
          TARGET_DIR="$REPO_OVERRIDE"
        else
          TARGET_DIR="${WORK_DIR}/${REPO_OVERRIDE}"
        fi
      fi
    fi

    if [[ ! -d "$TARGET_DIR" ]] || ! git -C "$TARGET_DIR" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
      exit 0
    fi

    if [[ "$SCOPE" == "staged" ]]; then
      if git -C "$TARGET_DIR" diff --cached --quiet -- 2>/dev/null; then
        exit 0
      fi
      CHECK_ARGS=(check --staged --format markdown --fail-on "$FAIL_ON")
      RETRY_HINT="Fix each finding below, re-stage your changes, and re-run \`diffvet check --staged --fail-on ${FAIL_ON}\`."
    else
      if [[ -z "$(git -C "$TARGET_DIR" status --porcelain 2>/dev/null || true)" ]]; then
        exit 0
      fi
      CHECK_ARGS=(check --format markdown --fail-on "$FAIL_ON")
      RETRY_HINT="Fix each finding below and re-run \`diffvet check --format markdown --fail-on ${FAIL_ON}\` before committing."
    fi

    set +e
    REPORT="$(cd "$TARGET_DIR" && diffvet "${CHECK_ARGS[@]}" 2>&1)"
    STATUS=$?
    set -e

    if [[ "$STATUS" -eq 1 ]]; then
      {
        printf 'diffvet blocked `git commit`: findings met or exceeded `--fail-on %s`.\n' "$FAIL_ON"
        printf '%s\n\n' "$RETRY_HINT"
        printf '%s\n' "$REPORT"
      } >&2
      exit 2
    fi
    ;;

  stop)
    if ! git -C "$WORK_DIR" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
      exit 0
    fi

    STOP_ACTIVE="$(extract_field "stop_hook_active")"
    if [[ "$STOP_ACTIVE" == "true" ]]; then
      exit 0
    fi

    if [[ -z "$(git -C "$WORK_DIR" status --porcelain 2>/dev/null || true)" ]]; then
      exit 0
    fi

    set +e
    REPORT="$(cd "$WORK_DIR" && diffvet check --format markdown --fail-on "$FAIL_ON" 2>&1)"
    STATUS=$?
    set -e

    if [[ "$STATUS" -eq 1 ]]; then
      {
        printf 'diffvet shift-left check found findings at or above `--fail-on %s`.\n' "$FAIL_ON"
        printf 'Resolve these findings before handing off to human review:\n\n'
        printf '%s\n' "$REPORT"
      } >&2
      exit 2
    fi
    ;;

  *)
    printf 'diffvet-claude-hook.sh: unknown --mode "%s" (expected pre-commit or stop)\n' "$MODE" >&2
    exit 0
    ;;
esac

exit 0
