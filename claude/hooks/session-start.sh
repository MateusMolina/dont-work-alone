#!/usr/bin/env bash
# SessionStart: tells every new Claude session only what spec/agent.medl requires:
# - dwa records the person's sessions and a session starts only with a goal they stated (@agent/agent-told)
# - its own agent session id (@agent/agent-told-id)
# - the id, kind and goal of each active session that refers to it (@agent/agent-told-sessions),
#   and, for a background one, what to do about it (@agent/agent-done, @agent/agent-name-session)
# - otherwise, the goal of the active focus session, if any (@agent/agent-told-focus)
# - nothing else of the state (@agent/agent-told-only), and silent on any failure (@agent/agent-told-quiet).

input=$(cat 2>/dev/null) || exit 0
state=$(dwa status --json 2>/dev/null) || exit 0
[ -n "$state" ] || exit 0

if command -v node >/dev/null 2>&1; then
  DWA_INPUT="$input" DWA_STATE="$state" node -e '
    try {
      const inp = JSON.parse(process.env.DWA_INPUT || "{}");
      const st = JSON.parse(process.env.DWA_STATE || "{}");
      const sid = typeof inp.session_id === "string" ? inp.session_id.trim() : "";
      if (!sid) process.exit(0);
      const lines = [
        "dwa records the person\x27s sessions (the /dwa:session skill drives it). Start a session only with a goal the person stated.",
        `Your agent session id: ${sid}.`
      ];
      const all = [];
      if (st.focus) all.push({ ...st.focus, kind: "focus" });
      if (Array.isArray(st.background)) all.push(...st.background.map(s => ({ ...s, kind: "background" })));
      const mine = all.filter(s => s && s.agent && s.agent.session === sid);
      if (mine.length > 0) {
        for (const s of mine) lines.push(`Your active ${s.kind} session #${s.id}: ${s.goal}`);
        if (mine.some(s => s.kind === "background")) lines.push(
          "When you first finish the work toward a background session\x27s goal, show the goal, ask the person for the result and offer to end it (dwa end --session <id> --result \"<their words>\").",
          "Never run dwa end or dwa result without --session."
        );
      } else if (st.focus && st.focus.goal) {
        lines.push(`Active focus session: ${st.focus.goal}`);
      }
      process.stdout.write(lines.join("\n") + "\n");
    } catch (_) {}
  ' 2>/dev/null || exit 0
elif command -v python3 >/dev/null 2>&1; then
  DWA_INPUT="$input" DWA_STATE="$state" python3 -c '
import json, os, sys
try:
    inp = json.loads(os.environ.get("DWA_INPUT", "{}"))
    st = json.loads(os.environ.get("DWA_STATE", "{}"))
    sid = (inp.get("session_id") or "").strip()
    if not sid:
        sys.exit(0)
    lines = [
        "dwa records the person\x27s sessions (the /dwa:session skill drives it). Start a session only with a goal the person stated.",
        f"Your agent session id: {sid}.",
    ]
    all_s = [dict(st["focus"], kind="focus")] if st.get("focus") else []
    all_s += [dict(s, kind="background") for s in st.get("background") or []]
    mine = [s for s in all_s if s and (s.get("agent") or {}).get("session") == sid]
    if mine:
        for s in mine:
            lines.append("Your active {kind} session #{id}: {goal}".format(**s))
        if any(s["kind"] == "background" for s in mine):
            lines.append("When you first finish the work toward a background session\x27s goal, show the goal, ask the person for the result and offer to end it (dwa end --session <id> --result \"<their words>\").")
            lines.append("Never run dwa end or dwa result without --session.")
    elif st.get("focus") and st["focus"].get("goal"):
        lines.append("Active focus session: {goal}".format(**st["focus"]))
    sys.stdout.write("\n".join(lines) + "\n")
except Exception:
    pass
' 2>/dev/null || exit 0
elif command -v jq >/dev/null 2>&1; then
  sid=$(printf '%s' "$input" | jq -r '.session_id // empty' 2>/dev/null) || exit 0
  [ -n "$sid" ] || exit 0
  printf '%s' "$state" | jq -r --arg sid "$sid" '
    "dwa records the person\u0027s sessions (the /dwa:session skill drives it). Start a session only with a goal the person stated.",
    "Your agent session id: \($sid).",
    (
      (([.focus | select(. != null) | . + {kind: "focus"}] + ((.background // []) | map(. + {kind: "background"}))) | map(select(.agent.session == $sid))) as $mine
      | if ($mine | length) > 0 then
          ($mine[] | "Your active \(.kind) session #\(.id): \(.goal)"),
          (if any($mine[]; .kind == "background") then
             "When you first finish the work toward a background session\u0027s goal, show the goal, ask the person for the result and offer to end it (dwa end --session <id> --result \"<their words>\").",
             "Never run dwa end or dwa result without --session."
           else empty end)
        elif .focus != null then
          "Active focus session: \(.focus.goal)"
        else empty end
    )
  ' 2>/dev/null || exit 0
fi
exit 0
