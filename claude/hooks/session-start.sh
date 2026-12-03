#!/usr/bin/env bash
# SessionStart: tells every new Claude session, in any repository, which dwa work session runs
# (@agent/agent-told). Prints nothing when dwa is not installed or fails, so a session never
# starts with an error (@agent/agent-told-quiet).
state=$(dwa status --json 2>/dev/null) || exit 0
cat <<MSG
dwa (the person's shared record of work sessions, across all repositories and machines; the /ws skill drives it) reports: $state
Never start a work session without the person's own goal and expectation, in their words.
MSG
