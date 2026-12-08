# Don't Work Alone

A shared record of your time: work sessions of one or more work units, each with a goal, an
expectation and a result. You drive it from a terminal pane, and the agents in your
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
dwa start --goal "Read Real & Crespo" --expect "Three assumptions they make about the network"
                       # in a git repository, the session records it as its project
dwa stop               # end the work unit: take a pause
dwa unit               # start the next one
dwa extend 10          # the running unit, or the pause, 10 minutes more (-10: fewer)
dwa end --result "Two of three held; they assume no network at all"
dwa result "..."       # or add the result later
dwa status             # the state in one line; --json for scripts and agents
dwa                    # the terminal interface
```

- A work unit runs until you end it. After 45 minutes (`dwa config set due-length 50`) a pause
  is due: dwa says so, and alerts once (a bell, and an OS pop-up), but never ends it for you.
  After a 10-minute pause (`dwa config set pause-length 15`) dwa says that too, without an
  alert. `dwa extend <minutes>` gives the one unit or pause more time, or less.
- A session is in the domain of its project, and a project is in none until you put it in one:
  `dwa project --domain work` (in the repository; `dwa project <name> --domain work` from
  anywhere, `--domain ""` for none). `dwa projects` lists them. A session started without a
  repository or `--project` is in no domain.
- `dwa target work 4` sets how many work units a day you mean to complete in a domain;
  `dwa target work 2 --today` changes only today's. `dwa strategy guitar free` drops the target
  for a domain where any time given is enough: dwa then shows what you did and how long ago.
- `--task dwa#12` names what the session works on; `--project` overrides the repository.
- `dwa quiet 90` keeps dwa from alerting for 90 minutes; `dwa quiet off` ends it.
- `dwa sessions --from 2026-12-01 --to 2026-12-07` lists the sessions with their expectations
  and results, for you or an agent to review; `dwa time --from ... --to ...` adds up the time
  per project and task. Both take `--json`.
- A day starts at 4:00 local time (`dwa config set day-start 5`).

## The terminal interface

`s` start · `space` pause, or start the next unit · `e` end · `+` `-` the unit or the pause 5
minutes more or less · `r` add a result · `z` quiet for an hour · `d` today's domains · `q` quit.
It reads the state every second, so it shows what other panes and agents did.

When a unit is due, a splash fills the pane: `space` takes the pause, `+` gives 5 minutes
more. When the pause is over: `space` starts the next unit, `e` ends the session, `+` gives 5
minutes more. Any other key closes it until the unit's or the pause's time changes.

`d` opens the domains menu over the right of the pane; it is open while no session runs. In it,
`↑` `↓` pick a domain, `+` `-` change its target for today, and `Enter` puts the project in a
domain. Each domain has a line: a `●` per work unit done today, grouped by work session, `◐`
for the running one, `○` for each still to go to the target:

```
work   ●●● ● ◐ ○ 4/6
guitar 12 days ago
```

## Status lines

dwa ships none. `dwa status --json` gives everything one is built from: the active session (goal,
expectation, domain, project, task, units, the running unit's minutes, extension and whether it
is due, or the pause's minutes, extension and whether it is over), today per domain (strategy,
work units done, grouped by session, target, last day), the goal of a session still awaiting its
result, and the end of a quiet period. Its keys are fixed by `@status/status-json`,
`@status/status-active` and `@status/status-today`.

## Where the state lives

One SQLite file (`dwa where`). `dwa config set data_dir <folder>` moves it for this machine;
`DWA_HOME=<folder>` keeps everything in that folder and reads nothing else (the corpus uses it,
with `DWA_NOW=<RFC 3339 time>` as the present).

### Sync through git

```sh
dwa sync init git@github.com:you/dwa-data.git   # first machine pushes, the next ones bring it in
dwa sync status
```

Use one machine at a time: if dwa is open on another one, dwa asks to take over. Conflicting
changes are kept on both sides until `dwa sync resolve --keep local|remote`.

## tmux

```tmux
bind D split-window -h -l 38 dwa
set -g monitor-bell on
set -g bell-action other
```

## Claude Code

The repository is a plugin marketplace. Its plugin `dwa` (in [`claude/`](claude)) adds:

- the `/dwa:ws` skill: Claude starts, pauses and ends work sessions with the same commands, always
  with your own goal, expectation and result, offers to put a new project in a domain, and reviews
  past sessions against their expectations (`spec/agent.medl`);
- a session-start hook that tells every new Claude session, in any repository, what `dwa status --json` says.

```sh
claude plugin marketplace add MateusMolina/dont-work-alone   # or the path of a checkout
claude plugin install dwa@dont-work-alone
```

## Layout

```
spec/                  the specification, one document per component (dwa.medl lists them), and the workflow (process/)
test/corpus/           the conformance corpus: cases.edn per section, run by tools/corpus.clj
crates/dwa-core        work sessions, units, days, reports (no I/O)
crates/dwa-store       the SQLite store
crates/dwa-cli         the `dwa` command, the terminal interface, sync
claude/                the Claude Code plugin (the /dwa:ws skill, the session-start hook; spec/agent.medl)
```
