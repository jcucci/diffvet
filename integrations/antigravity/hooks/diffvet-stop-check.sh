#!/usr/bin/env bash
set -euo pipefail

# Antigravity (`agy`) Stop lifecycle hook for shift-left `diffvet check`.
#
# Reads the camelCase hook payload JSON from stdin, checks the agent's working
# directory (`cwd`) with `diffvet check --format markdown --fail-on error`, and
# emits strict protojson on stdout:
#   - `{"decision": "continue", "reason": "..."}` when error-level smells exist
#   - `{}` otherwise (allow normal stop)
#
# Safeguards:
#   - Respects `continuationActive == true` so the hook never loops endlessly.
#   - Only runs on normal turn completion (`terminationReason == "NO_TOOL_CALL"`).
#   - Fails open (`{}`) if `diffvet` is not installed, `cwd` is not a git repo,
#     or the working tree has no changes.

FAIL_ON="${DIFFVET_FAIL_ON:-error}"

if [[ "${DIFFVET_SKIP:-0}" == "1" ]]; then
  printf '{}\n'
  exit 0
fi

if ! command -v diffvet >/dev/null 2>&1; then
  printf '{}\n'
  exit 0
fi

PAYLOAD="$(cat)"

if command -v python3 >/dev/null 2>&1; then
  PARSED="$(
    printf '%s' "$PAYLOAD" | python3 -c '
import json, sys
try:
    data = json.load(sys.stdin)
except Exception:
    print("SKIP")
    sys.exit(0)
if not isinstance(data, dict):
    print("SKIP")
    sys.exit(0)
if data.get("continuationActive") is True:
    print("SKIP")
    sys.exit(0)
reason = data.get("terminationReason")
if isinstance(reason, str) and reason and reason != "NO_TOOL_CALL":
    print("SKIP")
    sys.exit(0)
cwd = data.get("cwd")
if not isinstance(cwd, str) or not cwd:
    print("SKIP")
    sys.exit(0)
print("RUN\t" + cwd)
'
  )"
elif command -v jq >/dev/null 2>&1; then
  if ! printf '%s' "$PAYLOAD" | jq -e 'type == "object"' >/dev/null 2>&1; then
    PARSED="SKIP"
  elif printf '%s' "$PAYLOAD" | jq -e '(.continuationActive == true) or ((.terminationReason // "") != "" and .terminationReason != "NO_TOOL_CALL")' >/dev/null 2>&1; then
    PARSED="SKIP"
  else
    CWD_VAL="$(printf '%s' "$PAYLOAD" | jq -r 'if (.cwd | type) == "string" then .cwd else "" end' 2>/dev/null || true)"
    if [[ -n "$CWD_VAL" ]]; then
      PARSED="RUN	${CWD_VAL}"
    else
      PARSED="SKIP"
    fi
  fi
else
  # Neither python3 nor jq available to parse JSON safely; fail open.
  printf '{}\n'
  exit 0
fi

if [[ "$PARSED" == "SKIP" ]]; then
  printf '{}\n'
  exit 0
fi

WORK_DIR="${PARSED#RUN	}"
if [[ -z "$WORK_DIR" || ! -d "$WORK_DIR" ]]; then
  printf '{}\n'
  exit 0
fi

if ! git -C "$WORK_DIR" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  printf '{}\n'
  exit 0
fi

# Skip quickly if there are no working-tree or untracked changes.
if [[ -z "$(git -C "$WORK_DIR" status --porcelain 2>/dev/null || true)" ]]; then
  printf '{}\n'
  exit 0
fi

set +e
REPORT="$(cd "$WORK_DIR" && diffvet check --format markdown --fail-on "$FAIL_ON" 2>&1)"
STATUS=$?
set -e

if [[ "$STATUS" -ne 1 ]]; then
  # Exit 0 (clean) or exit 2 (runtime/config error): fail open on Stop.
  printf '{}\n'
  exit 0
fi

REASON="diffvet check found findings at or above '${FAIL_ON}'. Fix them before handing off to human review, then re-run \`diffvet check --format markdown --fail-on ${FAIL_ON}\`:"$'\n\n'"${REPORT}"

if command -v python3 >/dev/null 2>&1; then
  python3 -c 'import json, sys; print(json.dumps({"decision": "continue", "reason": sys.argv[1]}))' "$REASON"
elif command -v jq >/dev/null 2>&1; then
  jq -nc --arg reason "$REASON" '{"decision": "continue", "reason": $reason}'
else
  printf '{}\n'
fi
