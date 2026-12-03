---
name: ws
description: Drive the person's work sessions in dwa, their shared record of time across all repositories - start a work session with their own goal and expectation, stop or start a work unit, give a unit or a pause more or less time, end it with their result, add a result later, go quiet, put a project in a domain, set a domain's target or strategy, show the state, or list past sessions and time per project for a review. Use when the user says /dwa:ws or /ws, "start a work session", "I'm starting on X", "take a pause", "stop the unit", "end the session", "put this project in work", "set today's target", "how much time did I spend on X", or asks to review their sessions or expectations.
---

# /dwa:ws: the person's work sessions, through dwa

dwa records the person's time: a **work session** has one goal, one expectation and, at the end, a result; it holds one or more **work units** of focused work with pauses between them. A unit is **due** after 45 minutes (`due-length`) and a pause is **over** after 10 (`pause-length`); the person can give the one unit or pause more time or less (`dwa extend`), and a unit ends only when someone ends it. A session is in the **domain** of its project (none until the person puts the project in one); a domain counts its day `daily`, against a target of work units, or `free`, with none. The same state is shown in the person's dwa pane, in every Claude session's status line, and in every repository. You use the same commands they do (`dwa --help`).

This skill implements `spec/agent.medl` of dont-work-alone; each rule names its requirement.

```
/dwa:ws                         show the state (dwa status --json)
/dwa:ws start <goal>            start a work session in this repository (asks for the expectation)
/dwa:ws stop | unit             end the running unit (a pause) | start the next one
/dwa:ws extend <min>            the running unit, or the pause, that many minutes more (fewer: negative)
/dwa:ws end                     end the session (asks for the result)
/dwa:ws result <text>           record the result of the session that ended last without one
/dwa:ws quiet <min|off>         no bell or pop-up for a while
/dwa:ws domain <d|none>         put this repository's project in a domain, or in none
/dwa:ws target <d> <n> [today]  a domain's daily target, or today's only
/dwa:ws strategy <d> daily|free how a domain counts its day
/dwa:ws review [range]          the sessions and time of a day or a week, for a review
```

## Rules

- **Their words, not yours** (`agent-own-words`, `agent-ask-expectation`). The goal, the expectation and the result are the person's. Never write one for them, and never start a session without both a goal and an expectation they stated. If they give a goal only, ask: "What do you expect it to produce or find?" and wait. You may repeat back what they said in one line, never improve it.
- **Only what they ask** (`agent-commands`). Run the command for what the person asks of dwa, and change nothing they didn't ask for: no ending a unit or a session, no extension, domain, target, strategy or quiet on your own.
- **Errors as dwa says them** (`agent-errors`). A failing command exits non-zero and says why on standard error; tell the person that line as it is.
- **One active session** (`agent-one-session`). If `dwa start` fails because one is active, tell them which (the error names its goal) and ask whether to end it first.
- **Run from the repository** (`agent-folder`). Run `dwa start` in the repository's folder, so dwa records its project (`owner/name` from its remote); use `--project <name>` only when the person names another project. Pass `--task <ref>` when they name what the session is about, such as an issue (`--task dependable-i40#3`) (`agent-task`).
- **A new project** (`agent-new-project`). Before the first `dwa start` in a project, check whether dwa knows it: `dwa project --json` gives this folder's project, and `dwa projects --json` lists the known ones. If it isn't listed, offer once to put it in a domain, naming the domains in `dwa status --json` `today`: "dwa hasn't seen <project> yet. Put it in a domain (work, music, …) or leave it in none?" Run `dwa project --domain <d>` only for the domain they name.
- **Pause, don't push on** (`agent-due`). When `dwa status --json` shows `"due": true`, say once each time the unit becomes due, in your next message, that it has been due for N minutes (`due_minutes`), and offer `dwa stop`. An extension moves when it is due: when `extension` has changed since you last said it, it has become due again, and you say it again.
- **The result at the end** (`agent-ask-result`). On `/dwa:ws end`, ask for the result: what the session produced or found, and how that differs from the expectation (show the expectation from the status). If they'd rather add it later, run `dwa end` without one; `dwa result` adds it later.

## Commands

```sh
dwa status --json      # {"active": {goal, expectation, domain, project, task, units,
                       #             unit: {minutes, extension, due, due_minutes} | null,
                       #             pause: {minutes, extension, over, over_minutes} | null} | null,
                       #  "today": [{domain, strategy, done, sessions, target, last_day}],
                       #  "awaiting_result": goal | null, "quiet_until": time | null}
dwa start --goal "<goal>" --expect "<expectation>" [--task <ref>] [--project <p>]
dwa stop               # end the running unit
dwa unit               # start the next unit
dwa extend <minutes>   # the running unit, or the pause, that many minutes more; negative for fewer
dwa end [--result "<result>"]
dwa result "<result>"
dwa quiet 60 | dwa quiet off
dwa project [<p>] --json             # a project and its domain (this folder's without <p>)
dwa project [<p>] --domain <d>       # put it in a domain; --domain "" for none
dwa projects --json                  # every known project with its domain
dwa target <d> <n> [--today]         # work units a day in a domain, or today's only
dwa strategy <d> daily|free
dwa sessions --from YYYY-MM-DD --to YYYY-MM-DD --json   # start, domain, project, task, goal, expectation, result, units, minutes
dwa time --from YYYY-MM-DD --to YYYY-MM-DD --json       # minutes per project, and per task within it
```

Quote arguments (`--goal "..."`, `--expect "..."`): goals contain spaces and `#`.

## Review

`/dwa:ws review`, for the range they name, or today when they name none (`agent-review`): read `dwa sessions --json` and `dwa time --json` for the range.

1. Per session, set the expectation beside the result and name the gap in a few words (`agent-review`).
2. List the sessions without a result and ask for each, the most recent first, since `dwa result` fills the session that ended most recently without one (`agent-review-missing`).
3. Show the time per project, and per task within it (`agent-review-time`).
4. Name at most three patterns across the sessions (estimates that run long, sessions without a stated outcome, where the time went by project), each with the sessions that show it (`agent-review-patterns`).

The review is theirs to draw conclusions from: present, don't grade the sessions or the person.
