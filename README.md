# Don't Work Alone

dwa shows a person who works with several agents at once where their attention goes, when to rest, and
which agent needs them. It lives in a sidebar in tmux; you do nothing for it but look.

The pages in [`spec/`](spec) are all of it: the words, the rules, each with a case that a test checks, and
what you cannot see. [`dwa.medl`](spec/dwa.medl) has the clock, the breaks and the sidebar,
[`route.medl`](spec/route.medl) how agents give work away, [`sync.medl`](spec/sync.medl) several machines, and
[`cli.medl`](spec/cli.medl) the program itself.

## Install

Take the program for your machine from the latest release: `dwa-macos-aarch64`, `dwa-macos-x86_64`, `dwa-linux-x86_64` or
`dwa-linux-aarch64`. Put it in a folder of your PATH that you can write to:

```sh
curl -fL -o ~/.local/bin/dwa https://github.com/MateusMolina/dont-work-alone/releases/latest/download/dwa-macos-aarch64
chmod +x ~/.local/bin/dwa
dwa setup              # connects Claude Code and agy to it, and starts it with tmux (below)
```

On Windows, use it in WSL: dwa does not run on Windows itself. It needs a tmux newer than 3.2.

From then on it updates itself (see Updates). A new version in `Cargo.toml` on `main` makes a release
([`release.yml`](.github/workflows/release.yml)).

## Build

```sh
cargo install --path crates/dwa-cli --locked   # installs `dwa` into ~/.cargo/bin; it does not update itself
cargo test --workspace
```

## The sidebar

Once `dwa setup` has run (below), dwa starts with tmux, with an agent or without: a pane of 30 columns
at the left of every window, and one of 3 in windows of less than 100 columns:

```
   23:00 / 45        ●●◐○○○○○    the clock, or the break; and the circles of the day, up to the target
   1h53 in 2 repositories
  ──────────────────────────
 dont-work-alone           ●○    a repository, and its circles today
 1▌Build the parser              window 1, the one chosen: its agent and what it is about
  ▌⌥ main                        its branch, grey: nothing to push or pull
▀▀▘48m today
 3 zsh                           a window without an agent
   ⌥ fix-parser ↑2               another branch, with 2 commits not pushed
   □ parser                      and the folder of its worktree
  ──────────────────────────
 notes                     ●○
▌2 Fix the links
▘  waiting for you · 6m
▘  other:0 Review the draft      an agent in another tmux session
 ? keys · C-b a comes here  ↕
```

The strip at the left says what an agent does: blue, with a light running down it, while it works, yellow when it
waits for you, green when it is done. That of the window chosen is wide, behind its number, and grey without an
agent. The names of the windows in tmux say the same with `⠹`, `?` and `✓`.

- The time goes to the repository of the pane you used last, whichever agent works meanwhile. A folder in
  no repository leaves it to the one used last in that window. The first thing you do in tmux on a day
  starts the clock.
- Clones and worktrees of a repository are one, by its remote `origin`. Without a remote it goes by its
  path. Of two with one name the owner is shown too, or the folder above.
- Agents in the background, in no window, are a number, `+3 in the background`; one that waits for you has
  a line.
- Subagents, which work for an agent and cannot ask you anything, have no line: the agent that gave them
  work shows how many run, `+3 subagents`, and is working until they end. An agent that another opened in a
  window for you has a line like any other.
- `x` wraps the window up: agents, editors, builds, all is asked to end, gets five seconds, and the window
  closes. If something would be lost, the first `x` says what. Unsaved text is only as safe as your editor
  keeps it (vim and nvim do in their swap file, unless you turned that off).
- 45 minutes fill a circle, and a break starts, over the whole terminal. After 10 minutes it is overdue
  (`+`), and anything you do in tmux ends it. A break you start with `Space`, or by being away, is overdue from
  its start. The clock goes on where it stood. If you are typing when its screen comes, that does not end
  it: keys count once you pause for a moment, or when you press the same one three times.
- After 5 minutes without input to the machine, in whatever app and during a video too, a break starts.
  A locked screen or sleep starts it at once. On Linux outside WSL only sleep is noticed, and in WSL too
  where PowerShell is missing or restricted: `dwa setup --check` says which.
- The git line is all grey on the main branch, in the main folder and even with the remote, and has violet
  symbols otherwise: `⌥` the branch, `↑` commits not pushed, `↓` commits of the remote that are not here, as of the last
  `git fetch` (dwa does not fetch), `□` the folder of a worktree, or of a repository open in several. Commits only: not changed files.
- With `f` it floats over the panes, which then have the whole window, and is as tall as what it shows. Move it
  and make it wider as any floating pane of tmux, with the mouse for example: it is there in all windows, and still
  after a restart. That is kept on each machine, from the nearest corner. It needs a tmux with floating panes, such as 3.8.
- Thin, it counts on. When no terminal shows tmux, detached, closed or ended, nothing counts.
- In a tmux reached over ssh it does not start: dwa runs on the machine you sit at.

The prefix key of tmux and `a` go to it from any pane, unless you use that key for something else,
and from there back. Choosing a window in any way of tmux goes to its panes too, also when it is the one you are in. There:

| Key | |
| --- | --- |
| `↑` `↓` `Enter` | choose a window, go to it |
| `x` | close that window: all that runs in it is asked to end; at the second `x` if something does |
| `Space` | take a break, or go on |
| `s` | the time by repository and the runs, by days, weeks and months |
| `g` | hide what git says of each window, or show it (`dwa config set show-git off`) |
| `t` | today's target |
| `Esc` | back to the pane you came from |
| `a` | make it thin, or wide again |
| `f` | make it float over the panes, or put it beside them again |
| `?` | the keys, and when it last synced, or why not |
| `q` | the day on one screen; `q` again quits |

`q` first shows the day, and which agents wait for you: `q` again quits and closes it, unless the last sync failed: then it says why, until a key. `+` brings that screen again in 5 minutes, `Esc` stays.
After `q` nothing of it is left on the tmux server, and nothing counts, until you run `dwa` or start tmux
anew. If you load your tmux configuration again, it may drop what the sidebar set; the line of `dwa setup`
in it sets it again.

```sh
dwa                    # in tmux: make the sidebar thin, or wide; bring it back after `q`; elsewhere the state, as `dwa status`
dwa sidebar session    # hide the sidebar in this tmux session, or show it again (`on` / `off` for scripts)
dwa target 6           # full circles a day should have (default 8); --today: today only
dwa config set circle-length 50    # minutes; break-length (10) and away-after (5) too, and day-start, an hour (4)
dwa status --json      # clock, break, day and agents, for status lines and scripts
```

## Giving work away

This part is off until you turn it on: `dwa setup` asks, and `dwa config set route on` or `off` changes it at any
time, for all machines that sync. While it is off no subagent is refused, and the sidebar still counts them.

With it on, an agent that gives a task to another asks dwa who does it:

```sh
dwa route settled --kind fix       # who does it, on which model, how to start it, what to tell it
dwa run k3f9x2ab brief.md          # starts it, waits, and gives back its answer
dwa tell k3f9x2ab "check foo.rs"   # sends it a message while it works, without stopping it
dwa route warm --kind fix --run k3f9x2ab   # the subagent that knows the material goes on
dwa outcome k3f9x2ab ok            # what came of it: ok, fixed or redone
dwa runs                           # per kind of task and tier: runs, agents, tokens, outcomes; --json
```

- The answer gives the tier (`judgment` opus, `settled` sonnet, `mechanical` haiku), which moves with
  what came of earlier runs of the same kind: up after two redone of the last five, down after ten ok in a row.
  `dwa route` alone lists the answers.
- Within a tier, the pool with the most left is used, that of Claude when it is close. dwa asks
  Claude Code and agy what is left, without running a model; a pool whose program does not say counts as half full.
- `models.toml`, beside `dwa.conf`, says which models make a tier. dwa writes it once; it is yours.
  `dwa route` says when agy offers other models than it names.
- `dwa run` is the same for Claude Code and agy: a subagent without a terminal, whose time and tokens dwa
  records. What it was not allowed to do is said with its answer. A route holds for every subagent of the same
  task, a swarm too, for 15 minutes after the latest start.
- A run can be stopped and go on with a correction: end its `dwa run`, write what to do differently in a
  file, and `dwa route warm --kind <kind> --run <id>` has the same conversation read it. So does a run that
  was killed or failed. The tokens of a stopped run on claude are read from its transcript, without the
  request that was cut off; those of a `dwa run` that was itself killed stay unknown.
- A subagent started in any other way, with the tool of Claude Code or agy or as `claude -p` or `agy -p`, is refused,
  and the agent is told what to run. If it says why no route fits (`no route: <why>` in the description of the
  tool, or `dwa run claude:<model> brief.md --no-route "<why>"`), its program asks you, each time. This stops
  habit and mistakes, not an agent that means to get around it.
- An agent for you to talk to (`claude`, `agy -i`) needs no route. `dwa route person` tells an agent how to open
  one in a window, for work that needs what you think as it goes.

## Claude Code and agy

```sh
dwa setup            # says what it will write, and asks; --yes does not ask
dwa setup --check    # whether the hooks are there, and as this dwa writes them
dwa setup --remove   # takes them away; what dwa recorded stays
```

This makes the agents of this machine run `dwa hook <event>`: for Claude Code with a
plugin in `~/.claude/skills/dwa` (the hooks are those in [`claude/`](claude)), for agy with an entry in
`~/.gemini/config/hooks.json`. Nothing else of theirs is changed. A line in your tmux configuration, the first
there is of `~/.tmux.conf` and `~/.config/tmux/tmux.conf`, starts dwa with tmux; one of your own that runs
`dwa sidebar auto` is left alone. If you installed the plugin from the
marketplace before, `dwa setup` gives the command that removes it.

The hooks report what the agent does, and refuse subagents started without a route.
They fail in silence, and ignore agents that a program runs, such as `claude -p` and `agy -p`. agy does
not say that it ends: it leaves the sidebar within seconds, or without one with your next command.

`dwa agent working|waiting|done|closed --id <id> [--open]` is what the hooks of another agent would run,
and `dwa config set agent.<kind>.resume <template>` says how `dwa go <id>` resumes one (`{id}`; by default
`claude --resume {id}` and `agy --conversation {id}`).

## Where the state lives

One SQLite file (`dwa where`). `dwa config set data_dir <folder>` moves it for this machine;
`DWA_HOME=<folder>` keeps everything in that folder, sync's mirror and the machine name included, and
reads nothing else but its sync repo (the tests use it, with `DWA_NOW=<RFC 3339 time>` as the present).

### Sync through git

```sh
dwa sync init git@github.com:you/dwa-data.git   # first machine pushes, the next ones bring it in
dwa sync status
```

Each machine works on its own copy. While a tmux with dwa in it runs, it syncs every minute and
soon after a change, and a last time when you detach, quit or end tmux; a command that changes something first brings in the repo's changes, then sends its
own in the background. It carries your time, the breaks,
the runs and the settings; the agents stay on their machine, and no other lists them. `↕` at the foot of the sidebar is grey when the
last sync went well, white while one goes on and yellow when it failed: `?` says why. Floating, it shows only when one failed. What either machine added is kept. When the same value changed on both, the
machine that syncs last keeps its own, and the other is in the repo's history. Of two machines, the one you
used last has the clock, so no minute counts twice. `dwa config set machine <name>` names this machine
(default: its host name).

## Updates

A dwa taken from a release replaces itself by the latest one: it looks once a day, and at once when
your sync repository holds the state of a newer dwa. The new one writes your agents' hooks again and
takes over the sidebar, which says so.

```sh
dwa update                         # now; needs the program `curl`
dwa config set auto-update off     # on this machine, only when you run `dwa update`
```

When a new dwa changes the format of the state, a copy of the state as it was stays beside it
(`dwa.db.format-<n>-<time>`). A dwa built from source never updates by itself, and does not send your
sync repository a newer format than it holds, which your other machines could not read yet:
`dwa sync --new-format` does.

## Layout

```
spec/dwa.medl          the words and rules of the clock, the breaks and the sidebar
spec/route.medl        those of how agents give work away
spec/sync.medl         those of several machines
spec/cli.medl          those of the program itself: setup, updates, where the state is
crates/dwa-provider    the programs agents run in, Claude Code and agy: all that differs between them
crates/dwa-core        the clock, breaks, agents, stats (no I/O)
crates/dwa-route       routing, runs, the models file, what is left of each quota
crates/dwa-sync        syncing a SQLite state through git
crates/dwa-store       the SQLite store
crates/dwa-cli         the `dwa` command, the hooks, the sidebar, tmux, updates
claude/                the hooks of the Claude Code plugin that `dwa setup` writes
```

## Credits

[workmux](https://github.com/raine/workmux) by [raine](https://github.com/raine) inspired dwa, and is the
source of many of its design decisions. Parts of the code of the sidebar are adapted from it too.

## Licence

MIT, see [`LICENSE`](LICENSE). The parts from workmux are also MIT, see
[`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES).
