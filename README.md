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
bb open                                        # requirements open since the last unfold (needs ../medl)
```

## Use

```sh
dwa start --goal "Read Real & Crespo" --expect "Three assumptions they make about the network"
                       # in a git repository, the session records it as its project
dwa stop               # end the work unit: take a pause
dwa unit               # start the next one
dwa end --result "Two of three held; they assume no network at all"
dwa result "..."       # or add the result later
dwa status             # the state in one line; --json for scripts and agents
dwa                    # the terminal interface
```

- A work unit runs until you end it. After 45 minutes (`dwa config set due-length 50`) a pause
  is due: dwa says so, and alerts once (a bell, and an OS pop-up), but never ends it for you.
- `--domain music` puts a session in another domain (default `work`); `dwa target work 4` sets
  how many work units a day you mean to complete there.
- `--task dwa#12` names what the session works on; `--project` overrides the repository.
- `dwa quiet 90` keeps dwa from alerting for 90 minutes; `dwa quiet off` ends it.
- `dwa sessions --from 2026-12-01 --to 2026-12-07` lists the sessions with their expectations
  and results, for you or an agent to review; `dwa time --from ... --to ...` adds up the time
  per project and task. Both take `--json`.
- A day starts at 4:00 local time (`dwa config set day-start 5`).

## The terminal interface

`s` start · `x` stop the unit · `u` next unit · `e` end · `r` add a result · `z` quiet for an
hour · `q` quit. It reads the state every second, so it shows what other panes and agents did.

## Status lines

dwa ships none. `dwa status --json` gives everything one is built from: the active session (goal,
expectation, domain, project, task, units, and the running unit's minutes and whether a pause is
due), today's work units and targets per domain, the goal of a session still awaiting its result,
and the end of a quiet period. Its keys are fixed by `@status/status-json`.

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
  with your own goal, expectation and result, and reviews past sessions against their expectations;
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
claude/                the Claude Code plugin (the /dwa:ws skill, the session-start hook)
```
