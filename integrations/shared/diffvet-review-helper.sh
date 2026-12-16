#!/usr/bin/env bash
set -euo pipefail

# Shared helper for the `/diffvet` agent skill across Antigravity (`agy`),
# Claude Code, and OpenAI Codex CLI.
#
# Supports:
#   1. Prompt fingerprinting (`snapshot` / `check-verdict`) so agents can tell
#      whether the human submitted a new gate verdict (`REQUEST_CHANGES` or
#      `APPROVE`) vs. quit `diffvet review` with `q` (stand down cleanly).
#   2. Opt-in synchronous TUI launching (`launch [diffvet-review-args...]`)
#      using an explicit `DIFFVET_REVIEW_LAUNCHER` override or an active
#      synchronous multiplexer overlay (`tmux` popup or `kitty` overlay),
#      falling back cleanly to `MANUAL_REQUIRED` (exit 3) when no synchronous
#      launcher is available.
#
# Subcommands:
#   snapshot                          Print current last-prompt fingerprint
#   check-verdict <before_snapshot>   Exit 0 (VERDICT_SUBMITTED) or 4 (NO_VERDICT)
#   launch [diffvet review args...]   Launch TUI synchronously, then check verdict
#
# Exit codes:
#   0  Success (`snapshot` printed, or `VERDICT_SUBMITTED` detected)
#   2  Usage, missing `diffvet`, or launcher execution error
#   3  `MANUAL_REQUIRED` (no synchronous launcher detected; run command manually)
#   4  `NO_VERDICT` (user quit without submitting a new gate verdict)
#
# Environment variables:
#   DIFFVET_REVIEW_LAUNCHER   Custom synchronous launcher command. Either:
#                             - Command prefix receiving `diffvet review ...`
#                               as trailing args (e.g. `ghostty -e`), OR
#                             - Command string containing `{cmd}` placeholder
#                               substituted with the shell-quoted review command.

resolve_prompt_dir() {
  local git_dir
  if git_dir="$(git rev-parse --git-dir 2>/dev/null)" && [[ -n "$git_dir" ]]; then
    if [[ "$git_dir" != /* ]]; then
      git_dir="${PWD}/${git_dir}"
    fi
    printf '%s/diffvet\n' "$git_dir"
  else
    printf '%s/.diffvet\n' "$PWD"
  fi
}

hash_file() {
  local path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path" | awk '{print $1}'
  elif command -v python3 >/dev/null 2>&1; then
    python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$path"
  else
    cksum "$path" | awk '{print $1 ":" $2}'
  fi
}

stat_stamp() {
  local path="$1"
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import os, sys; st = os.stat(sys.argv[1]); print(f"{st.st_mtime_ns}:{st.st_size}")' "$path"
  elif stat -c '%Y:%s' "$path" >/dev/null 2>&1; then
    stat -c '%Y:%s' "$path"
  else
    stat -f '%m:%z' "$path"
  fi
}

compute_snapshot() {
  local dir json_path md_path
  dir="$(resolve_prompt_dir)"
  json_path="${dir}/last-prompt.json"
  md_path="${dir}/last-prompt.md"

  if [[ -f "$json_path" ]]; then
    printf 'json:%s:%s\n' "$(stat_stamp "$json_path")" "$(hash_file "$json_path")"
  elif [[ -f "$md_path" ]]; then
    printf 'md:%s:%s\n' "$(stat_stamp "$md_path")" "$(hash_file "$md_path")"
  else
    printf 'NONE\n'
  fi
}

read_verdict_label() {
  local dir json_path
  dir="$(resolve_prompt_dir)"
  json_path="${dir}/last-prompt.json"
  if [[ ! -f "$json_path" ]]; then
    printf 'UNKNOWN\n'
    return 0
  fi

  if command -v python3 >/dev/null 2>&1; then
    python3 -c '
import json, sys
try:
    v = json.load(open(sys.argv[1])).get("verdict")
    print(v if isinstance(v, str) and v else "UNKNOWN")
except Exception:
    print("UNKNOWN")
' "$json_path"
  elif command -v jq >/dev/null 2>&1; then
    jq -r '.verdict // "UNKNOWN"' "$json_path" 2>/dev/null || printf 'UNKNOWN\n'
  else
    printf 'UNKNOWN\n'
  fi
}

shell_quote_args() {
  local out="" arg escaped
  for arg in "$@"; do
    escaped="'${arg//\'/\'\\\'\'}'"
    if [[ -z "$out" ]]; then
      out="$escaped"
    else
      out="${out} ${escaped}"
    fi
  done
  printf '%s' "$out"
}

check_verdict_since() {
  local before="$1"
  local after verdict
  after="$(compute_snapshot)"
  if [[ "$after" == "NONE" || "$after" == "$before" ]]; then
    printf 'NO_VERDICT\n'
    return 4
  fi
  verdict="$(read_verdict_label)"
  printf 'VERDICT_SUBMITTED %s\n' "$verdict"
  return 0
}

launch_review() {
  if ! command -v diffvet >/dev/null 2>&1; then
    printf 'diffvet-review-helper.sh: `diffvet` is not installed on PATH.\n' >&2
    return 2
  fi

  local before review_cmd_str
  before="$(compute_snapshot)"
  review_cmd_str="$(shell_quote_args diffvet review "$@")"

  if [[ -n "${DIFFVET_REVIEW_LAUNCHER:-}" ]]; then
    if [[ "$DIFFVET_REVIEW_LAUNCHER" == *"{cmd}"* ]]; then
      local expanded="${DIFFVET_REVIEW_LAUNCHER//\{cmd\}/$review_cmd_str}"
      sh -c "$expanded"
    else
      # Split custom launcher prefix into words, then pass diffvet review args safely.
      local -a launcher_argv=()
      read -r -a launcher_argv <<<"$DIFFVET_REVIEW_LAUNCHER"
      "${launcher_argv[@]}" diffvet review "$@"
    fi
  elif [[ -n "${TMUX:-}" ]] && command -v tmux >/dev/null 2>&1; then
    tmux display-popup -E -w 90% -h 90% -d "$PWD" "$review_cmd_str"
  elif [[ -n "${KITTY_WINDOW_ID:-}" ]] && command -v kitty >/dev/null 2>&1; then
    kitty @ launch --type=overlay --cwd="$PWD" --wait-for-child-to-exit diffvet review "$@"
  else
    printf 'MANUAL_REQUIRED\n'
    printf 'No synchronous terminal launcher detected. Run in your terminal:\n  %s\n' "$review_cmd_str" >&2
    printf 'Before-review snapshot: %s\n' "$before" >&2
    return 3
  fi

  check_verdict_since "$before"
}

usage() {
  cat >&2 <<'EOF'
Usage: diffvet-review-helper.sh <command> [args...]

Commands:
  snapshot                          Print current last-prompt fingerprint
  check-verdict <before_snapshot>   Check whether a new verdict was submitted
  launch [diffvet review args...]   Launch `diffvet review` synchronously if available
EOF
}

SUBCMD="${1:-}"
if [[ -z "$SUBCMD" ]]; then
  usage
  exit 2
fi
shift

case "$SUBCMD" in
  snapshot)
    compute_snapshot
    ;;
  check-verdict)
    if [[ $# -lt 1 ]]; then
      usage
      exit 2
    fi
    check_verdict_since "$1"
    ;;
  launch)
    launch_review "$@"
    ;;
  -h|--help)
    usage
    exit 0
    ;;
  *)
    printf 'diffvet-review-helper.sh: unknown command "%s"\n' "$SUBCMD" >&2
    usage
    exit 2
    ;;
esac
