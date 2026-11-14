# Don't Work Alone

Focus sessions for meaningful work, as a CLI/TUI that lives in a tmux pane.
Spec: [`spec.medl`](spec.medl) · Implementation plan: [`plan.medl`](plan.medl) · Idle world: [`idle.medl`](idle.medl)

## Build

```sh
cargo install --path crates/dwa-cli --locked   # installs `dwa` into ~/.cargo/bin (on PATH); rerun to update
cargo test
```

Data is stored in a single SQLite file (`dwa where` prints its path; `DWA_DB` overrides it).

## Quick start

The first time you run `dwa`, a short setup creates your first domain(s) and offers an idle world.
Or set things up from the shell:

```sh
dwa domain add work --strategy daily --target 4     # 4 focus sessions a day
dwa domain add guitar                               # comeback strategy: no quota, gentle ramp
dwa project add dwa --domain work --end 2026-12-31
dwa domain delete guitar                       # deletes it and everything in it (asks first)

dwa start "fix @dwa/timer-bug #rust"   # domain inferred from the project; the task is created
dwa log "found the race #insight"
dwa next                               # acknowledge the end of a phase (phases never auto-advance)
dwa goal work 2                        # meetings today: lower today's target only
dwa quiet 90m                          # no bells or popups for a while
dwa report "too big, got lost"         # then talk it through with the coach
dwa                                    # the TUI
```

## The TUI

| key | | key | |
|---|---|---|---|
| `s` | start | `l` | log entry |
| `space` | pause / resume | `r` | report |
| `n` | next phase | `+` `-` | today's target ±1 FU |
| `x x` | stop | `z` | quiet mode 1h |
| `e` | +5 minutes | `?` | help |
| `g` | focus the idle world | `D` | delete the selected domain (asks) |

In the goal, log and report editors, `@` and `#` autocomplete projects, tasks and tags
(`Tab` accepts). The most recently focused items come first.

## The coach (agent)

After a session, the report goes to an agent (the `claude` CLI by default). It answers with a
short message and up to 4 numbered decisions. Decisions it can perform itself (split, rename or
create a task, set a status, add a tag) are shown in **magenta**.

- `12`, `1-3`, `1,3`, `all` or `*` accepts decisions;
- any other text keeps the conversation going;
- `Enter` on an empty line finishes.

The coach also sees the last reports of the same domain (`agent.history`, default 8), tag counts
and earlier trend notes, so it can point at recurring patterns. When it spots a new one, it logs a
*trend note*, which every later conversation receives.

```sh
dwa config get                                 # every setting, its value and its default
dwa config set agent.command /path/to/claude   # default: claude
dwa config set agent.model sonnet              # default: the agent command's own
dwa config set agent.history 12                # past reports the coach sees (0-50)
dwa config set agent.enabled false             # turn the coach off
dwa tags                                       # tag counts from you and the coach
dwa trends                                     # trend notes
dwa trends --json                              # ...for other agents and tools
dwa trends add "Mornings go better" --domain work   # log one yourself
```

### Tickets about the app

While you test the app, the coach also listens for feedback about the app itself. When something
comes up (a missing feature, a bug, friction), it checks the open tickets and offers a decision:
vote for the matching ticket, or raise a new one. Nothing happens unless you select it.

Tickets are app-development business, so they live on a separate *ticket board*, not in your data:
a `tickets.db` next to it by default (`dwa where` shows both). They carry no references to your
reports, tasks or projects. Point the board elsewhere, e.g. a shared folder, with
`dwa config set tickets.path <file>` or `DWA_TICKETS`. A central board would be another
`TicketBoard` implementation (`crates/dwa-tickets`); `dwa ticket schema` prints the wire format.

```sh
dwa ticket list                 # open tickets, most voted first
dwa ticket show 3               # body, votes with reasons, the report that raised it
dwa ticket list --json          # everything, to hand to a coding agent
dwa ticket add "Dark theme" --kind feature --body "..."
dwa ticket vote 3 "hit it again"
dwa ticket close 3
```

## The idle world

An ASCII world sits under the timer and grows from your focus ([`idle.medl`](idle.medl)).
You don't design it: pick a seed theme and the *keeper* (an agent) builds it, with sprites,
animations, paths, rules and controls, all as data. After each report the keeper evolves it in the
background. During a focus unit it moves at 1 frame per second; it never punishes absence.
The keeper designs one scene; the app stretches it to the full pane width (the background tiles,
positions scale), so a wide pane is roomier without asking the keeper for more detail.

```sh
dwa idle seeds                  # aquarium, garden, night-sky, ant-farm, space-station
dwa idle new garden             # genesis (a minute or two); or: dwa idle new a tiny volcano island
dwa idle new --offline          # the built-in aquarium, no agent needed
dwa idle watch                  # animate in the terminal; control keys act
dwa idle press w                # use a control
dwa idle suggest "a snail on the fence"   # or a `~ ...` line in any report
dwa idle tend                   # evolve now (normally automatic after reports)
dwa idle history | undo         # versions
dwa idle spec > world.json      # edit by hand, then: dwa idle spec --file world.json
dwa idle keeper off             # only tend on demand
```

In the TUI: `g` focuses the world (its control keys act, `~` writes a suggestion, `Esc` leaves).
Without a world, `g` then `1`-`5` grows one, `0` installs the offline aquarium.
Every world the keeper writes is checked (ASCII only, references, budgets) and survives a simulated
week before it is accepted; the world lives in its own `idle.db`.

## tmux

```tmux
# a narrow pane on the right
bind D split-window -h -l 38 dwa
# status bar
set -g status-interval 5
set -g status-right '#(dwa status -f tmux) '
# with `dwa domain set work --notify bell`, a phase end flags the window quietly
set -g monitor-bell on
set -g bell-action other
```

## Layout

```
crates/dwa-idle          ASCII idle world: spec, simulation, renderer, keeper protocol, idle.db
crates/dwa-tickets       ticket schema + TicketBoard port + local SQLite board (app feedback, not user data)
crates/dwa-core          domain model, event timer, strategies, focus markdown, agent protocol, Service (no I/O)
crates/dwa-store         SQLite Store (user data)
crates/dwa-agent-claude  AgentBackend via `claude -p`
crates/dwa-cli           `dwa` binary: clap subcommands + ratatui TUI
```
