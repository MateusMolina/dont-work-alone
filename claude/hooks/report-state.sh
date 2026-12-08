#!/usr/bin/env bash
# Stop / PermissionRequest / SessionEnd: reports this agent session's state to dwa
# (@agent/agent-report-state). Never shows an error or fails (@agent/agent-report-quiet).

state="${1:-}"
[ -n "$state" ] || exit 0
input=$(cat 2>/dev/null) || exit 0
sid=$(printf '%s' "$input" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
[ -n "$sid" ] || exit 0
dwa agent "$state" --agent-session "$sid" >/dev/null 2>&1 || true
exit 0
