# Don't Work Alone

Focus sessions for meaningful work, as a CLI/TUI that lives in a tmux pane.
Spec: [`spec.medl`](spec.medl) · Implementation plan: [`plan.medl`](plan.medl) · Idle world: [`idle.medl`](idle.medl)

## Build

```sh
cargo install --path crates/dwa-cli --locked   # installs `dwa` into ~/.cargo/bin (on PATH); rerun to update
cargo test
```

Data is stored in a single SQLite file (`dwa where` prints its path), with the idle world and the ticket
board next to it. To keep it elsewhere, e.g. on a USB drive you carry between machines, set the folder
for this machine: `dwa config set data_dir /Volumes/DWA/dwa` (it goes in a small `dwa.conf` outside the
data). A folder you chose is never created, so with the drive unplugged `dwa` stops instead of starting
on an empty database. `DWA_DB` (a file) overrides both.

### Sync through git

Instead of carrying a drive, sync through a git repo you can already push to (a private one: your
reports and logs go there). dwa uses your own `git` and its credentials; it never asks for them.

```sh
dwa sync init git@github.com:you/dwa-data.git   # first machine: pushes its data
dwa sync init git@github.com:you/dwa-data.git   # next machine: brings the data in
dwa sync status                                 # who has dwa open, what's unsynced
```

After that it's automatic. Opening dwa brings in the latest data. Changes go out as you make them,
and quitting frees the machine. Use one machine at a time: if dwa is still open on another one
(a pane you forgot), dwa asks to take over, and the other machine stops with a notice as soon as it
notices (within 5 minutes, or when it wakes up). If both machines changed the data anyway (one was
offline), nothing is overwritten: dwa keeps both and asks you to pick with `dwa sync resolve --keep
local` or `--keep remote`. `dwa sync` syncs now, and `dwa sync off` stops syncing on this machine.

### Test mode

`dwa --test` (or `DWA_TEST=1`) works on separate data (`dwa-test.db`, `idle-test.db`) and makes every
phase 60x shorter: a minute becomes a second, so a 45-minute focus unit takes 45 seconds and `e` adds
5 seconds. The header shows a `TEST` badge. The ticket board stays the real one, so feedback filed
while testing isn't lost.

```sh
dwa --test                     # the TUI on test data
dwa --test domain add work --strategy daily --target 2
```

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
dwa done                               # end the phase now; a focus unit ended early still counts
dwa goal work 2                        # meetings today: lower today's target only
dwa quiet 90m                          # no bells or popups for a while
dwa report "too big, got lost"         # then talk it through with the coach
dwa                                    # the TUI
```

## The TUI

Two menus:

- **The main menu**, at the bottom: modes and fixed actions, picked with **letters**. The current
  mode is highlighted.
- **The floating menu**, at the top right (over the idle world): the current mode's variable
  options, picked with **numbers**, or `↑↓` and `Enter`.

| mode | floating menu | main menu (besides `s` `g` `p` `t` `z` `?`) |
|---|---|---|
| `s` start (where the app opens) | domains to start in, today's progress under each | `r` report, `+` `-` target, `D` delete domain, `q` quit |
| `s` session (while one runs) | none; paused: resume, end it now (keeps the time spent), end the session | `space` pause, `n` next, `x x` stop, `e` +5 min, `l` log, `r` report (once due) |
| `g` world | the world's controls, then "suggest something…" (no world: the seeds) | `Esc` back |
| `p` projects | projects | `n` new (`Tab` picks the domain), `d` delete, `r` rename, `t` tasks |
| tasks (`t` or a number in projects) | the project's tasks; picking one starts a session on it | `n` new, `d` delete, `r` rename, `c` done/undone, `Esc` back |

`t` files a ticket about the app (in projects, `t` opens the tasks), `z` toggles quiet mode for an
hour, `?` shows help.

Today's progress is drawn as circles grouped by focus session: `●● ●○ ○○` is 1.5 of 3 sessions done,
and past the target `+N` appears. The selected domain's nudge shows at the bottom of the menu when
there is room. During a session, the same circles appear under the goal.

`r` reports on the last session: how it went, in a sentence or two, after which the coach talks it
through with you. The report comes before the long break, which is the reward: `n` at the end of
the last focus unit opens the report, and the long break starts (it waits, paused) once you're done
with it; Enter on an empty report starts it right away. It also opens by itself when a session
ends without one while you watch; `r` (shown with the session's domain and time, e.g.
`r report work · today 14:32`) is for later.

`n` skips what is left of a phase, and a focus unit skipped early doesn't count. To end a focus
unit early and keep the time spent, pause (`space`) and pick "end it now".

Deleting a project
removes it from the lists only: its sessions, reports and tasks stay in your history, and adding a
project with the same name brings it back. Deleting a task drops it.

When a phase ends, the pane turns into a full-screen card: what just ended (focus unit, short
break, long break or the whole focus session), how long ago in big digits, and what comes next.
`n` starts the next phase right away; any other key just goes back. It never covers an editor you are typing in: it
waits until you close it.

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

In the TUI, `t` files one yourself: a title (`Tab` cycles feature/bug/friction), then optional
details. A title that matches an open ticket counts as a vote for it.

The idle world's keeper files tickets too, when it wants something the world format can't express
(sound, mouse clicks, a new kind of motion…). It sees the open tickets, so it votes instead of
duplicating them; its tickets show `keeper` as their source.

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
animations, paths, rules and controls, all as data. The world grows from your focus through its
goals; the keeper tends it in the background now and then, when there's a reason (suggestions you
left, a goal reached, the goal ladder running low, a day's focus), at most every 6 hours unless you
left a suggestion. It sends small changes, never a rewrite, and can't change the goal you're working
toward or what your controls cost. During a focus unit it moves at 1 frame per second; it never punishes absence.
The keeper designs one scene; the app stretches it to the full pane width (the background tiles,
positions scale), so a wide pane is roomier without asking the keeper for more detail.

```sh
dwa idle seeds                  # aquarium, garden, night-sky, ant-farm, space-station
dwa idle new garden             # genesis (a minute or two); or: dwa idle new a tiny volcano island
dwa idle new --offline          # the built-in aquarium, no agent needed
dwa idle watch                  # animate in the terminal; control keys act
dwa idle press w                # use a control
dwa idle suggest "a snail on the fence"   # or a `~ ...` line in any report
dwa idle tend                   # evolve now (or "tend now" in the TUI's world menu)
dwa idle history | undo         # versions
dwa idle spec > world.json      # edit by hand, then: dwa idle spec --file world.json
dwa idle keeper off             # only tend on demand
```

The world's indicators, e.g. `[wood 3] [gold 2]`, are split over two lines: resources (what the
controls spend) above the scene, stats (levels, victories, counts) under it. Each box has the color
of the thing it is about (the fish count is as yellow as the fish), and its background blinks when
the value changes; new and changed things in the scene blink the same way, so you see what a
control did. When a line is too narrow, the least important entries give way (`[+N]` counts them);
in world mode a line wraps once first. The floating menu starts under the resources line when it
fits there.

Worlds have a progression: a ladder of goals reached in order (the next one and its progress are on
the world's title line), controls that unlock with them, and costs that grow with each use. A
simulated heavy week must not finish the ladder. The background can be several tiles joined by edge
rules (grass, shore, sand…), some of which only appear once a goal is reached.
In the TUI, `g` lists the world's controls in the floating menu (numbered; the last item writes a
suggestion for the keeper). Without a world it lists the seeds: `1`-`5` asks the keeper for one,
`0` installs the offline aquarium.
Every world the keeper writes is checked (ASCII only, references, budgets) and survives a simulated
week before it is accepted; the world lives in its own `idle.db`. Background tiles are scenery
(sky, grass: they repeat to fill any width) or landmarks (a station, a planet: once, with scenery
around them), so a wide pane never shows the same station five times.

The keeper can take several minutes (a genesis up to ten). While it works, the status bar above the
main menu shows what it is doing, e.g.
`⠹ keeper · building a space station · 04:10 · writing the world · 8.1k chars`; if it fails or dies,
the bar says so. What its last run printed is in `keeper.log` next to the idle world (`dwa where`).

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
