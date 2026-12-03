---
name: ws
description: Drive the person's work sessions in dwa, their shared record of time across all repositories - start a work session with their own goal and expectation, stop or start a work unit, end it with their result, add a result later, go quiet, show the state, or list past sessions and time per project for a review. Use when the user says /dwa:ws or /ws, "start a work session", "I'm starting on X", "take a pause", "stop the unit", "end the session", "how much time did I spend on X", or asks to review their sessions or expectations.
---

# /dwa:ws: the person's work sessions, through dwa

dwa records the person's time: a **work session** has one goal, one expectation and, at the end, a result; it holds one or more **work units** of focused work with pauses between them. A pause is due after 45 minutes, but a unit ends only when someone ends it. The same state is shown in the person's dwa pane, in every Claude session's status line, and in every repository. You use the same commands they do (`dwa --help`).

```
/dwa:ws                   show the state (dwa status --json)
/dwa:ws start <goal>      start a work session in this repository (asks for the expectation)
/dwa:ws stop | unit       end the running unit (a pause) | start the next one
/dwa:ws end               end the session (asks for the result)
/dwa:ws result <text>     record the result of the session that ended last without one
/dwa:ws quiet <min|off>   no bell or pop-up for a while
/dwa:ws review [range]    the sessions and time of a day or a week, for a review
```

## Rules

- **Their words, not yours.** The goal, the expectation and the result are the person's. Never write one for them, and never start a session without both a goal and an expectation they stated. If they give a goal only, ask: "What do you expect it to produce or find?" and wait. You may repeat back what they said in one line, never improve it.
- **One active session.** If `dwa start` fails because one is active, tell them which (the error names its goal) and ask whether to end it first; don't end it on your own.
- **Run from the repository.** Run `dwa start` in the repository's folder so dwa records it as the project (`owner/name` from its remote). Pass `--task <ref>` when the session is about an issue (`--task dependable-i40#3`), and `--domain <name>` only when they say so (default `work`).
- **Quote arguments** (`--goal "..."`, `--expect "..."`): goals contain spaces and `#`.
- **Pause, don't push on.** When `dwa status --json` shows `"due": true`, say so once in your next message ("a pause has been due for N minutes"), and offer `dwa stop`. Don't repeat it every message, and never stop the unit without being asked.
- **The result at the end.** On `/dwa:ws end`, ask for the result: what the session produced or found, and how that differs from the expectation (show the expectation from the status). If they'd rather add it later, run `dwa end` without one; `dwa result` adds it later.

## Commands

```sh
dwa status --json      # {"active": {goal, expectation, domain, project, task, units, unit: {minutes, due, due_minutes}} | null,
                       #  "today": [{domain, done, target}], "awaiting_result": goal | null, "quiet_until": time | null}
dwa start --goal "<goal>" --expect "<expectation>" [--task <ref>] [--domain <d>] [--project <p>]
dwa stop               # end the running unit
dwa unit               # start the next unit
dwa end [--result "<result>"]
dwa result "<result>"
dwa quiet 60 | dwa quiet off
dwa target work 4      # work units a day in a domain
dwa sessions --from YYYY-MM-DD --to YYYY-MM-DD --json   # start, domain, project, task, goal, expectation, result, units, minutes
dwa time --from YYYY-MM-DD --to YYYY-MM-DD --json       # minutes per project, and per task within it
```

A failing command exits non-zero and says why on standard error; report that line as it is.

## Review

`/dwa:ws review` (today unless they name a range): read `dwa sessions --json` and `dwa time --json` for the range. Then, per session, set the expectation beside the result and name the gap in a few words. Sessions without a result: list them and ask for each. Finally, at most three patterns you see across the sessions (estimates that run long, sessions without a stated outcome, where the time went by project), each with the sessions that show it. The review is theirs to draw conclusions from: present, don't grade.
