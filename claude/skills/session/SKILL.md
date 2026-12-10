---
name: session
description: Drive the person's sessions in dwa, their shared record of time across all repositories - start a focus session with their own goal, move on to another focus session, delegate a background session (with a brief they accept), stop or start a focus unit, pause or resume a unit or a break, give a unit or a break more or less time, end a session with their result, cancel a session, add a result later, change, reopen or remove a past session, revert the latest action, go to a session's agent window, go quiet, put a project in a domain, set a domain's target or strategy, show the state, or list past sessions and time per project for a review. Use when the user says /dwa:session, "start a session", "I'm starting on X", "move on to Y", "delegate Z", "take a break", "pause", "resume", "stop the unit", "end the session", "cancel the session", "record the result", "undo that", "fix the goal of session N", "delete that session", when you finish the work of a background session that refers to you, "put this project in work", "set today's target", "how much time did I spend on X", or asks to review their sessions.
---

# /dwa:session: the person's sessions, through dwa

dwa records the person's time: each **session** has one **goal** (what they expect to have when it ends) and, once it ends, a **result** (what it produced or found, and how that differs from its goal). There is at most one active **focus session** (holding their attention in **focus units** with **breaks** between them) and any number of active **background sessions** (work carried on by an agent or set aside for later, each counting one **background unit** once its result is recorded). A focus unit is **due** after 45 minutes (`due-length`) and a break is **over** after 10 (`break-length`); `dwa extend` gives the one unit or break more or less time, and a unit ends only when someone ends it. A **pause** stops the clock of the running unit, or of the break, while something interrupts the person: its time counts neither as focus nor as rest, nothing is due or over while it lasts, and `dwa resume` goes on with the same unit or break at the length it had. A session is in the **domain** of its project (none until put in one); a domain counts `daily` against a target of focus units, or `free` with no target. Every repository, agent and pane shares the same state, driven by the same `dwa` commands (`dwa --help`).

This skill implements `spec/agent.medl` of dont-work-alone; each rule names its requirement.

```
/dwa:session                         show the state (dwa status --json)
/dwa:session start                   start a focus session in this folder (asks for the goal)
/dwa:session move                    end the active focus session and move on to the next one
/dwa:session delegate                start a background session (asks for the goal; drafts a brief)
/dwa:session stop | unit             end the running focus unit (a break) | start the next one
/dwa:session pause | resume          stop the clock of the running unit or the break | go on with it
/dwa:session extend <min>            the running unit, or the break, that many minutes more (fewer: negative)
/dwa:session end [id]                end session <id>, or the one meant (asks for the result)
/dwa:session cancel [id]             end session <id>, or the one meant, with no result (none is asked for)
/dwa:session result <text> [id]      record the result of session <id>, or of the one meant
/dwa:session edit <id> ...           change a session's goal, task, result, start or end; or reopen it
/dwa:session delete <id>             remove an ended session (revertible)
/dwa:session revert                  revert the latest end, stop, move, edit or delete, within 10 minutes
/dwa:session go [id]                 show the window of a session's agent (resuming it if closed)
/dwa:session quiet <min|off>         no bell or pop-up for a while
/dwa:session domain <d|none>         put this repository's project in a domain, or in none
/dwa:session target <d> <n> [today]  a domain's daily target, or today's only
/dwa:session strategy <d> daily|free how a domain counts its day
/dwa:session review [range]          the sessions, time and background units of a day or range, for a review
```

## Rules

- **Their words, not yours** (`agent-own-words`, `agent-ask-goal`). The goal and the result are the person's own text: never write one for them, and pass on what they stated as they stated it. Asked to start a session, move on, or delegate, do not run the command until they have stated its goal; ask: *"What do you expect to have when this session ends?"* and wait.
- **Cancel, not end** (`end-cancel`, `agent-ask-result`). Asked to cancel a session, run `dwa end --cancel`, or when moving on or taking up another one, `--cancel` in place of `--result` on `dwa move` / `dwa start --parent` (with `--session <id>` when it is not the active focus session) and ask for no result: a cancelled session has none, takes none later, and is not asked for in reviews. Only the person cancels: offer it when they say a session is dropped or was started by mistake, never on your own. Its focus units stay recorded and counted.
- **Ask for the result** (`agent-ask-result`). Asked to end a session without cancelling it, move on from it, or take up a background session (`start --parent` / `move --parent`), show the goal of the session that `--result` belongs to and ask for its result. If they would rather add it later, run the command without `--result`; `dwa result <text> --session <id>` adds it later.
- **Which session they mean** (`agent-own-session`). Asked to end or cancel a session or record a result without being told which, take it to be the one that refers to your agent session and can take it: an active one to end or cancel, one awaiting a result to record one. Ask which when several can. Ended sessions are not in `dwa status --json`; find yours in `dwa sessions --json` by `agent_session`; one awaits a result when it has ended, `result` is `null` and `cancelled` is `false`. When none of yours can, say so; with no background session of yours, you may then offer the active focus session (to end) or the most recently ended one awaiting a result.
- **Change, reopen, remove, revert** (`edit-session`, `reopen`, `delete`, `revert`, `agent-commands`, `agent-own-words`). Only when the person asks. A goal or result you pass to `dwa edit` is their words, as for start and end. Times are `HH:MM` (on the day of the time they change) or a timestamp. `dwa delete` takes only an ended session; an active one is ended or cancelled. `dwa revert` undoes only the latest end, stop, move, `start --parent`, edit or delete made on this machine, within 10 minutes and while nothing else changed; when it fails, say why as dwa printed it and offer `dwa edit` instead. Which session they mean follows **Which session they mean** below (an ended one to reopen or remove, any one to change).
- **Name it** (`agent-name-session`). If a background session, active or ended, refers to your agent session, never run `dwa end` or `dwa result` without `--session <id>`: the default is another session, such as their focus session.
- **A result ends a background session** (`agent-result-active`). Asked to record the result of an active background session, run `dwa end --session <id> --result "<their words>"`.
- **When delegated work is done** (`agent-done`). The first time you finish the work toward the goal of an active background session that refers to you, show that goal, ask the person for the result and offer to end the session.
- **Only what they ask** (`agent-commands`). Do with dwa's commands what the person asks of dwa, and never change the state unasked: no starting, moving, delegating, stopping, pausing, resuming, extending, ending, or changing domains, targets, strategies or quiet on your own.
- **Errors as dwa says them** (`agent-errors`). When a dwa command fails, tell the person why, as dwa printed it.
- **Run in your folder and attach your agent session** (`agent-folder`, `agent-attach`, `agent-task`). Run `dwa start` and `dwa move` in the folder you work in (so dwa records its folder, project and branch), using `--project` only when the person names another project. Pass your own agent session id (told to you at session start) with `--agent-session <id> --agent claude`, unless taking up a session with `--parent <id>` that already refers to an agent session. Pass `--task <ref>` when they name what the session works on.
- **One active focus session** (`agent-one-session`). If `dwa start` fails because a focus session is active, name that focus session's goal and ask whether to move on from it (`dwa move`) or end it (`dwa end`).
- **Off-goal work** (`agent-off-goal`). If no active background session refers to your agent session and the person asks for work that leaves the goal of the active focus session (check `dwa status --json`), say so once and offer to move on (`dwa move`) or delegate the work (`dwa delegate`).
- **A break when due** (`agent-due`, `agent-due-told`). When a prompt hook tells you that the running focus unit is due, say so in your next message — once each time the focus unit becomes due — with how many minutes it has been due, and offer to end the focus unit (`dwa stop`).
- **A new project** (`agent-new-project`). Before starting a session in a project that `dwa projects --json` does not list (`dwa project --json` names this folder's project), offer to put it in a domain, naming the known domains from `dwa status --json` `today`, and run `dwa project --domain <d>` only for the domain they name (or leave it in none).
- **Delegating: brief and worktree** (`agent-brief`, `agent-worktree`). When asked to delegate:
  1. Ask for the person's goal in their own words (`agent-ask-goal`).
  2. If the folder is already recorded by an active session (check `dwa status --json`), offer to create a git worktree for the delegated work and delegate there (`--folder <path>`) (`agent-worktree`).
  3. You may draft the `--brief` for the new agent from their goal and what you know of the project, but show the brief to the person first and run `dwa delegate` only once they accept it, changed as they ask (`agent-brief`).
  4. To run the delegated agent on a given model, such as Sonnet, pass `--model <m>` (`--model sonnet`); without it the agent kind's own default runs.

## Commands

```sh
dwa status --json      # {focus: {id, parent, goal, domain, project, task, folder, branch,
                       #          agent: {kind, session, state, minutes} | null, units,
                       #          unit: {minutes, extension, due, due_minutes, paused, paused_minutes} | null,
                       #          break: {minutes, extension, over, over_minutes, paused, paused_minutes} | null} | null,
                       #  background: [{id, parent, goal, domain, project, task, folder, branch, agent}],
                       #  today: [{domain, strategy, done, sessions, background, target, last_day}],
                       #  awaiting_result: [{id, goal}], quiet_until: time | null}
dwa start --goal "<goal>" [--parent <id>] [--result "<r>"] [--folder <dir>] [--project <p>] [--task <ref>] [--agent-session <id> --agent claude]
dwa move --goal "<goal>" [--parent <id>] [--result "<r>"] [--folder <dir>] [--project <p>] [--task <ref>] [--agent-session <id> --agent claude]
dwa delegate --goal "<goal>" [--brief "<brief>"] [--folder <dir>] [--project <p>] [--task <ref>] [--no-agent | --agent-session <id>] [--agent <kind>] [--model <m>]
dwa stop                                 # end the running focus unit, paused or not (a break starts)
dwa unit                                 # start the next focus unit (ends the break)
dwa pause                                # stop the clock of the running unit, or of the break
dwa resume                               # go on with the paused unit or break
dwa extend <minutes>                     # the running unit or break, more (or negative: fewer) minutes
dwa end [--session <id>] [--result "<result>" | --cancel]
                                         # --cancel also on start/move: it cancels the session --result would be for
dwa result "<result>" [--session <id>]
dwa edit <id> [--goal ..] [--task ..] [--result ..] [--start HH:MM] [--end HH:MM] | dwa edit <id> --reopen
dwa delete <id>                          # an ended session; its units go with it
dwa revert                               # the latest end/stop/move/edit/delete of this machine, within 10 min
dwa go [<id>]                            # show the window of a session's agent (default: active focus)
dwa quiet <minutes> | dwa quiet off
dwa project [<p>] --json                 # a project and its domain (this folder's without <p>)
dwa project [<p>] --domain <d>           # put it in a domain; --domain "" for none
dwa projects --json                      # every known project with its domain
dwa target <d> <n> [--today]             # focus units a day in a domain, or today's only
dwa strategy <d> daily|free
dwa sessions --from YYYY-MM-DD --to YYYY-MM-DD --json
dwa time --from YYYY-MM-DD --to YYYY-MM-DD --json
```

Quote arguments (`--goal "..."`, `--result "..."`, `--brief "..."`): goals and briefs contain spaces and `#`.

## Review

`/dwa:session review`, for the range of days they name, or today when they name none (`agent-review`): read `dwa sessions --json` and `dwa time --json` for the range.

1. Per session, set its goal beside its result and name the gap between them in a few words, except a cancelled one (`agent-review`).
2. List the sessions in the range awaiting a result (ended, `result` `null`, `cancelled` `false`) and ask the person for each, most recent first, recording each with `dwa result "<text>" --session <id>` (`agent-review-missing`).
3. Show the time spent and the background units per project, and per task within it (`agent-review-time`).
4. Name at most three patterns across the sessions, each with the sessions that show it; never grade the sessions or the person (`agent-review-patterns`).
