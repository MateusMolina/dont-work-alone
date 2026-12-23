# Don't Work Alone

A shared record of your time. A **session** starts by itself when you open an agent such as Claude
Code; one session at a time has your **focus**, measured in focus units with breaks between them, and
the others go on in the background. Every session may have a **goal** (what you expect to have when it
ends) and, once it ends, a **result**. You work where you always do; dwa records it, and your agents
are told only when they have something to do.

Specification: [`spec/`](spec), kept by the workflow in [`spec/process/workflow.medl`](spec/process/workflow.medl).

## Install

With the program [`gh`](https://cli.github.com), logged in (`gh auth login`), take the program for your
machine from the latest release: `dwa-macos-aarch64`, `dwa-macos-x86_64`, `dwa-linux-x86_64`,
`dwa-linux-aarch64` or `dwa-windows-x86_64.exe`. Put it in a folder of your PATH that you can write to:

```sh
gh release download --repo MateusMolina/dont-work-alone --pattern dwa-macos-aarch64 --output ~/.local/bin/dwa
chmod +x ~/.local/bin/dwa
dwa setup              # connects Claude Code and agy to it (below)
```

On Windows, in PowerShell:

```powershell
gh release download --repo MateusMolina/dont-work-alone --pattern dwa-windows-x86_64.exe --output "$HOME\bin\dwa.exe"
dwa setup
```

From then on it updates itself (see Updates). A new version in `Cargo.toml` on `main` makes a release
([`release.yml`](.github/workflows/release.yml)).

## Build

```sh
cargo install --path crates/dwa-cli --locked   # installs `dwa` into ~/.cargo/bin; it does not update itself
cargo test --workspace                         # implementation tests
bb corpus                                      # the conformance corpus (test/corpus/), needs babashka
bb open                                        # requirements open: unstamped or escalated (needs ../medl)
```

## Use

Once `dwa setup` has connected your agents (below), most of this happens without a command: opening `claude` starts a
session, your first prompt gives it the focus and starts a focus unit, Claude asks for your goal once,
and says when the day is done. In tmux, the sidebar comes along and shows the rest.

```sh
dwa                    # in tmux: hide the sidebar, or show it; elsewhere the state, as `dwa status`
dwa status             # the state in one line; --json for scripts and agents
dwa goal "Three assumptions Real & Crespo make about the network"
                       # the goal of this agent's session, or of the one that has the focus
dwa focus 2            # give session 2 the focus; the running unit or break goes along
dwa stop               # end the focus unit: take a break
dwa unit               # start the next focus unit
dwa pause              # stop the clock of the running unit, or of the break (a call, a colleague)
dwa resume             # go on with it where it stood
dwa extend 10          # the running unit, or the break, 10 minutes more (-10: fewer)
dwa start --goal "..." # a session without an agent, with the focus; prints `session N`
dwa go 2               # show session 2's window in tmux/psmux, resuming its agent if closed
dwa end --result "Confirmed on trace; filed follow-up"
dwa end --session 2 --cancel   # ended with no result, and none is asked for
dwa result "..." --session 1
dwa target 6           # focus units you mean to complete a day (default 8); --today: today only
dwa revert             # undo the latest end, stop, edit, delete or change of a goal (this machine, 10 min)
dwa edit 1 --goal "..." --end 10:20   # change a session afterwards: goal, task, result, start, end
dwa edit 1 --reopen    # make a session ended too early active again (`dwa focus 1` gives it the focus)
dwa delete 1           # remove an ended session and its units (dwa revert brings it back)
```

- A focus unit runs until you end it. One shorter than 25 minutes (`dwa config set
  min-unit-length 20`) does not count as a unit, though its minutes are recorded; the setting
  applies to past units too. After 45 minutes (`dwa config set due-length 50`) a break is due, and
  after 10 minutes (`dwa config set break-length 15`) the break is over: your next prompt then starts
  the next unit. dwa never ends a unit for you while the day lasts.
- There is one timer: a unit or a break goes along when the focus moves, and a break outlasts the
  session it began in. A unit counts for the session it ran longest in, or the later on a tie.
- Once the day's target is reached, the focus is taken away and you are told that the day is done;
  `dwa focus <id>` goes on. A day starts at 4:00 local time (`dwa config set day-start 5`), which also
  takes the focus from a session left open and ends its unit when it was due, or at your last prompt.
- `dwa pause` stops the clock when something interrupts you. Paused time counts neither as focus nor
  as rest, and nothing is due or over while paused.
- A session that ends with a result and has no focus unit of its own counts one **background unit** on
  the day its result is recorded, beside your target (never towards it).
- A session is in the domain of its project, and a project is in none until you put it in one:
  `dwa project --domain work` (in the repository; `dwa project <name> --domain work` from
  anywhere, `--domain ""` for none). `dwa projects` lists them. `dwa strategy guitar free` keeps a
  domain's units out of the target.
- `dwa config set agent.<kind>.resume <template>` sets how `dwa go` resumes an agent of that kind
  (`{id}`; by default `claude --resume {id}` and `agy --conversation {id}`). `dwa agent working|waiting|done|closed
  --agent-session <id> [--open]` is what the hooks of another agent run to report to dwa.
- `dwa quiet 90` keeps dwa from alerting for 90 minutes; `dwa quiet off` ends it.
- `dwa sessions --from 2026-12-01 --to 2026-12-07` lists sessions with their goals, results,
  folders and branches; `dwa time --from ... --to ...` sums focus minutes and background
  units per project and task. Both take `--json`.

## The sidebar

The first agent you open in tmux brings a 30-column pane to the left of every window at least 100
columns wide (`spec/sidebar.medl`):

```
   18:20 / 45                    the focus unit, or the break, and the time it is meant to last
   ●●●◐○○○○  3/8                 the day: units that count, the running one, those to the target
  ──────────────────────────
▌⠹ dont-work-alone        2m     the session that has the focus
▌  all three tasks done.
  ──────────────────────────
 ? mm-core                6m     the others, hidden during a break
   Fix the parser
   waiting for you
 ? keys · C-b a comes here
```

`⠹` is an agent at work, `?` one that waits for you, `✓` done, `○` closed, `·` no agent; the names of
windows show the same. When a focus unit is due, you get one alert.

The prefix key of tmux and `a` go to it from any pane, unless you use that key for something else, and
`Esc` goes back. Once there:

| Key | |
| --- | --- |
| `j` `k` `↓` `↑` | select a session |
| `Enter` | go to it |
| `f` | give it the focus |
| `g` `x` | its goal; end it, with a result or none |
| `u` | end the focus unit, or start the next |
| `Space` | pause, resume |
| `+` `-` | 5 minutes more, or less |
| `t` | today's target |
| `U` | revert |
| `Esc` | back to the pane you came from |
| `?` `q` | the keys; hide the sidebar |

Hidden (`q`, or `dwa`), it leaves nothing on the tmux server and stays hidden until you run `dwa` or
restart tmux. No file of yours is changed. If you load your tmux configuration again, it may drop what
the sidebar set; the next agent you open sets it again.

## Giving work away

An agent that gives a task to another asks dwa who does it (`spec/route.medl`):

```sh
dwa route settled --kind fix       # who does it, on which model, how to start it, what to tell it
dwa route warm --kind fix --run k3f9x2ab   # an agent that knows the material goes on
dwa outcome k3f9x2ab ok            # what came of it: ok, fixed or redone
dwa runs                           # per kind of task and tier: runs, agents, tokens, outcomes; --json
dwa models                         # what agy offers that the models file does not name, and the reverse
dwa runs import ~/.claude/delegate/ledger.jsonl   # the ledger of the delegate skill, once
```

- The answer gives the tier (`judgment` opus, `settled` sonnet, `mechanical` haiku), which moves with
  what came of earlier runs of the same kind: up after two redone of the last five, down after ten ok.
  `dwa route` alone lists the answers.
- Within a tier, the pool with the most left is used, the Agent tool when it is close. What is left of
  the Claude plan is read from what your status line saves (`dwa config set claude-status <file>`,
  default `~/.claude/statusline-last.json`), and of the others from `agy usage`.
- `models.toml`, beside `dwa.conf`, says which models make a tier. dwa writes it once; it is yours.
- In Claude Code, an agent started without a route is refused, and told what to run. A route holds for
  every agent of the same task, a swarm too, for 15 minutes after the latest start. Model, tokens and
  time are recorded when an agent stops; for `agy`, the tokens given with `dwa outcome --tokens`.

## Status lines

dwa ships none. `dwa status --json` gives everything one is built from: `focus`, `background`, `day`
(`target`, `count`, `done`), `domains`, `awaiting_result` (ended sessions with a goal that still wait
for a result, as `{id, goal}`; a cancelled one does not), and `quiet_until`. Its keys are fixed by
`spec/status.medl`.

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
the repo's changes, then sends its own in the background; what the hooks record goes out with the
next sync. While you look at the tmux the sidebar is in, it syncs every minute and soon after a
change. Changes made on two machines are merged field by field:
both are kept, and when the same value changed on both, the machine syncing keeps its own (the
other is in the repo's history). Nothing waits on dwa being closed, or reachable, elsewhere.
`dwa config set machine <name>` names this machine (default: its host name).

## Claude Code and agy

```sh
dwa setup            # says what it will write, and asks; --yes does not ask
dwa setup --check    # whether the hooks are there, and as this dwa writes them
dwa setup --remove   # takes them away; what dwa recorded stays
```

This makes the agents of this machine run `dwa hook <event>` (`spec/setup.medl`): for Claude Code with a
plugin in `~/.claude/skills/dwa` (the hooks are those in [`claude/`](claude)), for agy with an entry in
`~/.gemini/config/hooks.json`. Nothing else of theirs is changed. If you installed the plugin from the
marketplace before, `dwa setup` gives the command that removes it.

The hooks report what the agent does and tell it something only when it has something to do
(`spec/agent.medl`); in Claude Code they also refuse agents started without a route. They fail in
silence, and ignore agents that a program runs, such as `claude -p` and `agy -p`. agy says neither that it
waits for a permission nor that it ends: its session never shows `?`, and is closed within seconds of its
end while the sidebar is shown, otherwise with your next command.

## Updates

A dwa taken from a release replaces itself by the latest one: it looks once a day, and at once when
your sync repository holds the state of a newer dwa. The new one writes your agents' hooks again and
takes over the sidebar, which says so.

```sh
dwa update                         # now; needs the program `gh`, logged in
dwa config set auto-update off     # on this machine, only when you run `dwa update`
```

When a new dwa changes the format of the state, a copy of the state as it was stays beside it
(`dwa.db.format-<n>-<time>`). A dwa built from source never updates by itself, and does not send your
sync repository a newer format than it holds, which your other machines could not read yet:
`dwa sync --new-format` does.

## Layout

```
spec/                  the specification, one document per component (dwa.medl lists them), and the workflow (process/)
test/corpus/           the conformance corpus: cases.edn per section, run by tools/corpus.clj
test/state/            requirement stamps (medl workflow)
test/inspections.medl  manual inspections for requirements no conformance case can drive
crates/dwa-core        sessions, units, agents, days, reports, routing (no I/O)
crates/dwa-store       the SQLite store
crates/dwa-cli         the `dwa` command, the hooks, the sidebar, the models file, multiplexer integration, sync
claude/                the hooks of the Claude Code plugin that `dwa setup` writes (spec/agent.medl, spec/setup.medl)
```

Parts of the sidebar come from [workmux](https://github.com/raine/workmux) (MIT, see
[`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES)).
