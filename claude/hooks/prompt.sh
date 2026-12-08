#!/usr/bin/env bash
# UserPromptSubmit:
# 1. Reports this agent session as working (@agent/agent-report-state, @agent/agent-report-quiet).
# 2. If no active background session refers to this agent session and the running focus unit is
#    due, tells the agent that it is due and for how many minutes (@agent/agent-due-told,
#    @agent/agent-told-only, @agent/agent-told-quiet).

input=$(cat 2>/dev/null) || exit 0
sid=$(printf '%s' "$input" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
if [ -n "$sid" ]; then
  dwa agent working --agent-session "$sid" >/dev/null 2>&1 || true
fi

state=$(dwa status --json 2>/dev/null) || exit 0
[ -n "$state" ] || exit 0

if command -v node >/dev/null 2>&1; then
  DWA_SID="$sid" DWA_STATE="$state" node -e '
    try {
      const sid = (process.env.DWA_SID || "").trim();
      const st = JSON.parse(process.env.DWA_STATE || "{}");
      const bg = Array.isArray(st.background) ? st.background : [];
      if (sid && bg.some(b => b && b.agent && b.agent.session === sid)) process.exit(0);
      const u = st.focus && st.focus.unit;
      if (u && u.due) {
        process.stdout.write(`dwa: the running focus unit is due (due for ${u.due_minutes} minutes).\n`);
      }
    } catch (_) {}
  ' 2>/dev/null || exit 0
elif command -v python3 >/dev/null 2>&1; then
  DWA_SID="$sid" DWA_STATE="$state" python3 -c '
import json, os, sys
try:
    sid = (os.environ.get("DWA_SID") or "").strip()
    st = json.loads(os.environ.get("DWA_STATE", "{}"))
    bg = st.get("background") or []
    if sid and any(b and (b.get("agent") or {}).get("session") == sid for b in bg):
        sys.exit(0)
    u = (st.get("focus") or {}).get("unit")
    if u and u.get("due"):
        sys.stdout.write("dwa: the running focus unit is due (due for {due_minutes} minutes).\n".format(**u))
except Exception:
    pass
' 2>/dev/null || exit 0
elif command -v jq >/dev/null 2>&1; then
  printf '%s' "$state" | jq -r --arg sid "$sid" '
    if ($sid != "" and any(.background[]?; .agent.session == $sid)) then empty
    elif (.focus.unit.due == true) then "dwa: the running focus unit is due (due for \(.focus.unit.due_minutes) minutes)."
    else empty end
  ' 2>/dev/null || exit 0
fi
exit 0
