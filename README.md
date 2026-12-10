# Don't Work Alone

A shared record of your time: a **focus session** that holds your attention in focus units with
breaks between them, and **background sessions** carried on beside it by agents in multiplexer
windows or set aside for later. Every session has a **goal** (what you expect to have when it ends)
and, once it ends, a **result**. You drive it from a terminal pane, and the agents in your
repositories drive it with the same commands.

Specification: [`spec/`](spec), kept by the workflow in [`spec/process/workflow.medl`](spec/process/workflow.medl).

## Build

```sh
cargo install --path crates/dwa-cli --locked   # installs `dwa` into ~/.cargo/bin; rerun to update
cargo test --workspace                         # implementation tests
bb corpus                                      # the conformance corpus (test/corpus/), needs babashka
bb open                                        # requirements open: unstamped or escalated (needs ../medl)
```

## Use

```sh
dwa start --goal "Three assumptions Real & Crespo make about the network"
                       # records folder, git project and branch; prints `session N`
dwa stop               # end the focus unit: take a break
dwa unit               # start the next focus unit
dwa pause              # stop the clock of the running unit, or of the break (a call, a colleague)
dwa resume             # go on with it where it stood
dwa extend 10          # the running unit, or the break, 10 minutes more (-10: fewer)
dwa move --goal "Verify assumption 2 on a real trace" --result "Found all three"
                       # end active focus and start the next one, carrying unit/break over
dwa delegate --goal "Draft regression test for #14" --brief "Write a test covering ..."
                       # start a background session and open an agent window (or --no-agent; --model sonnet)
dwa go 2               # show session 2's window in tmux/psmux, resuming its agent if closed
dwa end --result "Confirmed on trace; filed follow-up"
dwa end --session 2 --result "Test passes"
dwa end --session 2 --cancel   # ended with no result, and none is asked for (also `--cancel` for `--result` on move, and on start --parent)
dwa result "..." --session 1
dwa revert             # undo the latest end, stop, move, edit or delete (this machine, 10 min, nothing changed since)
dwa edit 1 --goal "..." --end 10:20   # change a session afterwards: goal, task, result, start, end
dwa edit 1 --reopen    # take up a focus session ended too early (the time since is a break)
dwa delete 1           # remove an ended session and its units (dwa revert brings it back)
dwa status             # the state in one line; --json for scripts and agents
dwa                    # the terminal interface
```

- A focus unit runs until you end it. One shorter than 25 minutes (`dwa config set
  min-unit-length 20`) does not count as a unit, though its minutes are recorded; the setting
  applies to past units too. After 45 minutes (`dwa config set due-length 50`) a break
  is due: dwa says so, and alerts once (a bell, and an OS pop-up), but never ends it for you.
  After a 10-minute break (`dwa config set break-length 15`) dwa says that too, without an
  alert. `dwa extend <minutes>` gives the one unit or break more time, or less. Background work
  never alerts.
- `dwa pause` stops the clock of the running unit, or of the break, when something interrupts
  you; `dwa resume` goes on with it at the length it had. Paused time counts neither as focus nor
  as rest, nothing is due or over while paused, and `dwa stop`, `dwa unit` and `dwa end` end a
  pause with what they end.
- `dwa move` ends the active focus session and starts the next one, keeping the running unit or
  break going, paused or not (a unit long enough to count counts for whichever focus session it
  ran longest in, or the later on a tie). `--parent <id>` starts or moves on from a past session or an active background session
  (ending it and taking its folder, project and agent session by default).
- A background session counts one **background unit** on the day its result is recorded, beside
  your daily focus-unit target (never towards it).
- A session is in the domain of its project, and a project is in none until you put it in one:
  `dwa project --domain work` (in the repository; `dwa project <name> --domain work` from
  anywhere, `--domain ""` for none). `dwa projects` lists them.
- `dwa target work 4` sets how many focus units a day you mean to complete in a domain;
  `dwa target work 2 --today` changes only today's. `dwa strategy guitar free` drops the target
  for a domain where any time given is enough: dwa then shows what you did and how long ago.
- `--task dwa#12` names what the session works on; `--folder` and `--project` override the
  working directory and repository.
- `dwa config set agent <kind>`, `agent.<kind>.open`, and `agent.<kind>.resume` configure agent
  command templates (`{id}`, `{brief}`, `{model}`; `claude` is configured by default). `dwa delegate --model sonnet`
  fills `{model}` for one delegation; an argument containing `{model}` is left out when none is given.
- `dwa agent working|waiting|closed --agent-session <id>` reports an agent session's state and
  marks `TMUX_PANE` with `@dwa-agent-session`.
- `dwa quiet 90` keeps dwa from alerting for 90 minutes; `dwa quiet off` ends it.
- `dwa sessions --from 2026-12-01 --to 2026-12-07` lists sessions with their goals, results,
  folders, branches and parents; `dwa time --from ... --to ...` sums focus minutes and background
  units per project and task. Both take `--json`.
- A day starts at 4:00 local time (`dwa config set day-start 5`).

## The terminal interface

`s` start · `b` delegate · `m` move on / take up selected · `x` end selected background session · `c` cancel selected session ·
`Enter` go to selected session's window · `↑` `↓` select session · `u` take a break or start next
unit · `space` pause or resume · `e` end focus · `+` `-` extend unit or break by 5 minutes ·
`r` add a result · `z` quiet for an hour · `d` today's domains · `U` revert what the pane just did ·
`h` past sessions of the week (`g` goal · `r` result · `t` times · `o` reopen · `Delete` remove) · `q` quit.
After an action that can be reverted, the pane says `U reverts` for a few seconds; it never asks.
It reads the state every second, so it shows what other panes and agents did.

When a focus unit is due, a splash fills the pane: `space` takes the break, `+` gives 5 minutes
more. When the break is over: `space` starts the next unit, `e` ends the session, `+` gives 5
minutes more. Any other key closes it until the unit's or the break's time changes. During a break
or a splash, background sessions are hidden. A paused unit or break shows `⏸`, and no splash.

`d` opens the domains menu over the right of the pane; it is open while no focus session runs. In
it, `↑` `↓` pick a domain, `+` `-` change its target for today, and `Enter` puts the project in a
domain. Each domain shows a `●` per focus unit done today grouped by focus session, `◐` for the
running one, `◆` for each background unit, and `○` for each focus unit still to go to the target:

```
work   ●●● ● ◐ ◆◆ ○ 4/6
guitar 12 days ago
```

## Status lines

dwa ships none. `dwa status --json` gives everything one is built from: `focus`, `background`,
`today` (including `background` units), `awaiting_result` (ended sessions that still wait for a result, as `{id, goal}`; a cancelled one does not), and
`quiet_until`. Its keys are fixed by `@status/status-json`, `@status/status-session`,
`@status/status-focus` and `@status/status-today`.

## Where the state lives

One SQLite file (`dwa where`). `dwa config set data_dir <folder>` moves it for this machine;
`DWA_HOME=<folder>` keeps everything in that folder, sync's mirror and the machine name
included, and reads nothing else but its sync repo (the corpus uses it, with
`DWA_NOW=<RFC 3339 time>` as the present).

### Sync through git

```sh
dwa sync init git@github.com:you/dwa-data.git   # first machine pushes, the next ones bring it in
dwa sync status
```

Each machine works on its own copy (`spec/sync.medl`). A command that writes first brings in
the repo's changes, then sends its own in the background; the pane syncs when it opens, after a
change, once a minute and on wake-up. Changes made on two machines are merged field by field:
both are kept, and when the same value changed on both, the machine syncing keeps its own (the
other is in the repo's history). Nothing waits on dwa being closed, or reachable, elsewhere.
`dwa config set machine <name>` names this machine (default: its host name).

## tmux / psmux

```tmux
bind D split-window -h -l 38 dwa
set -g monitor-bell on
set -g bell-action other
```

## Claude Code

The repository is a plugin marketplace. Its plugin `dwa` (in [`claude/`](claude)) adds:

- the `/dwa:session` skill: Claude starts, moves on, delegates (with a brief you accept), stops a unit, pauses, ends
  and reviews sessions with the same commands, always using your own goal and result
  (`spec/agent.medl`);
- hooks for `SessionStart` (minimal session context and agent session id), `UserPromptSubmit`
  (reports `working` and warns when a focus unit is due), `Stop` / `PermissionRequest` (`waiting`),
  and `SessionEnd` (`closed`), all quiet on failure.

```sh
claude plugin marketplace add MateusMolina/dont-work-alone   # or the path of a checkout
claude plugin install dwa@dont-work-alone
```

## Layout

```
spec/                  the specification, one document per component (dwa.medl lists them), and the workflow (process/)
test/corpus/           the conformance corpus: cases.edn per section, run by tools/corpus.clj
test/state/            requirement stamps (medl workflow)
test/inspections.medl  manual inspections for requirements no conformance case can drive
crates/dwa-core        sessions, units, agents, days, reports (no I/O)
crates/dwa-store       the SQLite store
crates/dwa-cli         the `dwa` command, multiplexer integration, the terminal interface, sync
claude/                the Claude Code plugin (the /dwa:session skill and hooks; spec/agent.medl)
```
