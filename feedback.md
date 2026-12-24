# Redesign: starting, leaving, and the thin sidebar (from 2026-12-24)

Mock: `mock/mock.sh`, the real dwa with made-up data in `~/.cache/dwa-thin`, on a tmux server of its own.

## 1. Leaving dwa
- **Said:** "what are the ways the user can exit dwa? How is sync handled there? Is there cases we keep counting time when the user doesn't want it?"
- **Found:** there is no quitting: hiding goes on counting. Detaching or closing the terminal stopped the clock, but the sync stopped in the same moment, so that its last change went out was luck. When the tmux server ended (`exit` in the last shell, `kill-server`), tmux ended the counter too: the time stayed open and ran on, for up to 10 minutes after it was last seen (written every 5), and was not sent.
- **Found, counting that may be unwanted:** with a terminal still on tmux, any use of the machine counts, a film too (r-focus, r-away). It ends with the circle, whose break only a key in tmux ends: at most 45 minutes.
- **Prototype:** f2c0be8: the counter outlives tmux by about 3 s, stops the clock and sends what is left; the same on detaching. Checked by the agent with a local sync repository: both ends of time arrive there. Not yet judged by the user.
- **Rule proposed (r-leave):** The clock stops when no terminal shows tmux any more: detached, closed or ended. What is left to sync goes out then.
- **Settled ("makes sense"):** the clock stops and the rest is sent on leaving. Counting up to the end of the circle while tmux stays open is fine.
- **Open:** whether unwanted time in other apps needs more than Space or detaching. While detached nothing syncs by itself: what agents do then goes out at the next attach. Not tried: offline at that moment, shutting the machine down, closing a real terminal window. Whether a real agent says that it closes when tmux is killed. No tests yet.

## 2. dwa starts with tmux
- **Said:** "Should dwa fire up when the user start tmux-- not only for starting an agent. We track windows as well."
- **Found:** tmux starts it only from its configuration. One line is enough: `run-shell -b 'dwa sidebar auto'`.
- **Prototype:** f2c0be8: that line in the configuration of the mock; `mock.sh new` opens a tmux without any agent. Checked by the agent.
- **Rule proposed (r-start, extended):** dwa starts with tmux, agent or not.
- **Replaces:** "dwa changes no file of tmux" (page, What you cannot see; README).
- **Settled ("yes"):** and the line goes into the dotfiles of the user too (chezmoi, `dot_config/tmux/tmux.conf`). `dwa setup` must leave a configuration alone that has the line already.
- **Open:** `dwa setup` would write the line (asking, as for the rest), and `--remove` take it away. Not built. Which file, when there are two.

## 3. Thin, not hidden; `a`
- **Said:** "Hiding the side bar should just make it really thin (it is never really hidden and is still being able to be focused with Prefix a. Also why not use a as shortcut for hiding?"
- **Prototype:** f2c0be8: 3 columns: the minutes in the circle, the full circles, each window by number with the icon of its agent. `a` in the sidebar makes it thin or wide, so prefix a, a. `q` is gone (until 4). Checked by the agent; not yet judged by the user.
- **Chosen by the agent:** thin, `a` goes back to the pane; wide, it stays in the sidebar. `?` and `t` make it wide, as they need room. What a key says shows in the status line of tmux. A window under 100 columns, which had no sidebar, has the thin one. `dwa` alone does the same as `a`. The icons in the names of windows stay.
- **Rule proposed (r-hidden, replaced):** `a` in the sidebar makes it thin, and wide again. It is always there, and the clock goes on.
- **Settled ("Lgtm!"):** as in the mock.
- **Open:** thin is forgotten when tmux ends. In a window under 100 columns `a`, `?` and `t` cannot widen it. News of the sync show only when wide. Taking it out of a running tmux: see 4. No tests of the drawing; README not changed.

## 4. `q` quits
- **Said:** "Also we can quit with q, isnt it?"
- **Prototype:** `q` in the sidebar takes dwa out of this tmux server: no pane, hook, key or icon, the clock stops, what is left is sent, the counter ends. `dwa` brings it back, and so does a new tmux. An agent that opens, or the configuration loaded again, does not. Checked by the agent; not yet judged by the user.
- **Rule proposed (r-quit):** `q` quits: nothing counts and nothing shows until `dwa`, or the next start of tmux.
- **Open:** agents still ask dwa for a route while it is off. No tests.

## 5. Other edge cases
- **Said:** "Any other edge cases we can consider."
- **Built in the mock, checked:** when tmux ends, the agents in its panes are recorded as closed. Offline when leaving: the change goes out at the next start.
- **Settled ("makes sense"), built in the mock and checked:** (a) a tmux reached over ssh shows and does not count, nor opens the screen of a break; so ssh from a device without dwa counts nothing. tmux tells it by `SSH_CONNECTION` of its session; checked with that variable set, not over a real ssh. It changes the case of r-one-clock on the page only for the machine reached. (b) sync goes on while tmux runs detached. (c) thin is remembered per machine, in a file beside the state.
- **Done:** the line is in the dotfiles, pushed, and applied on the Mac of the user.

## 6. Finished sessions of Claude Code in the list
- **Said:** "claude seems to show some completed sessions (...) there is an additional claude item under mm-core and one in medl claude. Is this the correct behavior?"
- **Found:** background sessions, run by the service of Claude Code in no window of tmux. The one under mm-core was the conversation of window 1 itself, which had moved to the background, so it was listed twice.
- **Prototype:** an agent of this machine that is in no window is listed only while it works or waits. Tested.
- **Rule proposed (r-windows, extended):** An agent in no window is listed only while it works or waits for you.
- **Settled:** not yet
- **Follows:** a finished agent in a terminal outside tmux is not listed either.

## 7. A session of medl under mm-core
- **Said:** "a session from medl is being listed under mm-core"
- **Found:** in one window Claude Code can show another session, one that runs in the background. dwa went by the one that opened the window, for the list and for the time.
- **Prototype:** the window is that of the session it shows, with its repository, time, folder and git line. Tested with files made like those of Claude Code, not with a real one.
- **Rule proposed (r-focus, extended):** A window belongs to the agent it shows, also when that one runs in the background.
- **Settled:** not yet
- **Open:** Claude Code does not document this. dwa reads `~/.claude/sessions` (`parkedJobId`, `unwatched`, the name) and compares the name with the title of the pane; two background sessions of one name are told apart by nothing. These files are read about every second. `x` on such a session was not tried.

## 8. The page
- **Written:** model/model.medl on this branch, with the results the agent means, committed before the user was asked to predict them. r-hidden is replaced by r-thin, r-leave and r-quit; no new words.
- **Asked to predict:** the film with tmux open (r-leave), `q` (r-quit), ssh (r-one-clock), a background session in a window (r-focus), one that finishes (r-windows).
- **After the page:** a review of the page alone by an agent that did not write it, then the build, then a review of the code against the page.
- **Known:** the sync test two_machines_share_all_of_it failed once (cli.rs:588, `go` on an agent of another machine), then passed 23 times.

## 9. The predictions, against the results committed before (f2295dd)
- **Film (r-away, r-leave), differs. Said:** "Break at min 35 (or 30 + afk time configurable)." Meant by the agent: 45, a video counts. **Proposed:** a video is no exception; the clock stands still at 35, no circle more; the 5 minutes are a setting. **Open:** a real break at 35, or only standing still.
- **`q` (r-quit), differs. Said:** "I would say 0, 10 min are loogged to the proj in focus. The sidebar comes back when I run dwa." Meant: 10. The rest agrees. **Open:** whether quitting starts the circle anew, while detaching goes on (settled in 1).
- **ssh (r-one-clock), agrees on the time, goes further. Said:** "I would prefer dwa to run only to run on the outter-most session (closest to the user). Doesn't make sense to have dwa there too." **Proposed:** dwa does not start in a tmux reached over ssh. Replaces 5(a), "shows and does not count". **Open:** a tmux opened at the machine and then also reached over ssh keeps its sidebar; agents on the server are then not listed on the laptop.
- **A window that changes (r-focus), agrees. Said:** "shop-web I would say. The window changed to be shop-web. (...) If following the session is too flaky/fragile (...) we can think about an assumption (like a window never changes its repo) or a weaker one. How did workmux handled that?" **Found:** workmux (ed6f3ac, read, not run) ties an agent to its pane and takes the folder tmux gives for the pane. Other background sessions are ignored; only one that continues the pane's own conversation takes over, by a `continued-in` record in the transcript. The mock finds another session by comparing its name with the title of the pane: a guess, for Claude Code only. **Proposed:** as workmux does. **Settled:** not yet
- **In the background (r-windows), differs. Said:** "Useful for me would be to see how many background agents are working on a project at the moment. But not be able to switch to them. It can be the case that I spawn another orchestrator in the same proj (...) In this case it makes sense for me to switch to it too." Meant: listed without a number while it works. **Proposed:** never listed; the repository shows how many work in the background; only agents with a window are listed. Replaces 6. **Found:** dwa records start and end of agents of the Agent tool; for agy only the start, so its end needs something new.

## 10. What the predictions changed (replaces 5a, 6, 7 and the open questions of 9)
- **`q`. Said:** "If I q at min 10, open dwa in another machine, what would I then see? I feel this should be consistent." **Settled by that:** 10 everywhere, as the clock is the time of the day in circles, and that is synced; 0 would be one machine's alone. The rule stays as it was.
- **Being away. Said:** "it starts a break. It should use the AFK detection mechanism that can vary with the OS. If none available or it is not robust, then there is no autobreak. Closing the lid should also trigger AFK." **Settled, built:** after 5 minutes (`away-after`) a break starts, also during a video; lock and sleep at once; where the system does not tell, only sleep. Tried in the mock with 1 minute and a made-up idle time, not with a real lid.
- **Windows. Said:** "yes" to the way of workmux. **Settled, built:** a pane keeps the repository of its own agent; Claude Code's record of which background session goes on with it is matched by its id, no longer by name.
- **Panes. Said:** "In a window set to nodes, i have 2 panes, one in shop-web and the other in etc folder. Does it make sense we are tracking nodes? Is it our assumption that the user never diverts to another project in a given window?" **Found:** two shells were counted by the pane in use, but an agent in the window took the time of the shells beside it. **Built:** the pane used last decides, always. Not yet judged by the user.
- **Background and ssh:** built as proposed in 9 (`+3 in the background`; no dwa in a tmux over ssh, and `dwa` there says why). Not yet judged by the user.
- **Chosen by the agent:** who goes on at another synced machine gets no break from the one they left. No notice when a break starts because one is away. An agent given work that says nothing for 3 hours counts as ended. A window is listed under its agent, even while the time goes to a shell beside it.
- **Open:** agy's end is unknown, so its runs are not in the number. A background agent of a repository without a window is not shown. The runs are all read each second. A session attached both here and over ssh looks like whichever attached last.

## 11. A folder never takes the time from a repository (changes "Panes" of 10)
- **Said:** "this sounds fragile", then of the two ways offered: "B is a better approach."
- **Settled, built:** the pane used last decides, but in no repository the time stays with the repository used last in that window.
- **Chosen by the agent:** only while a pane of the window is still in it: after `cd /etc` in the only pane, the folder `etc` counts. Which was used last is forgotten when dwa restarts; the first pane in a repository then has it.
- **`q`, 10 everywhere:** "okay, we can try this."

## 12. Clones, and repositories of one name
- **Said:** "What happens if we have shop-web cloned and being worked in two folders: shop and web. What happens if we have an additional repo called shop-web (but with no relationship with the shop-web repo)?" Then "fine with me. any better symbol for the worktree/folder?"
- **Found:** clones are one by their remote, but looked alike; two of one name had the same heading; two of one name without a remote were mixed.
- **Settled, built:** the owner (or the folder above) in the heading where two would look the same; without a remote a repository is its path; the folder is shown too when a repository is open in several.
- **Chosen by the agent, not yet judged:** `shop/` in place of `□ shop`. The page's Word @repository has the rule on names.
- **Known:** the host of a remote is ignored (left so). A repository that gets a remote is a new one, and those without a remote had only the folder's name before: their time so far stays under that.

## 13. The folder on a line of its own (replaces `shop/` in 12)
- **Said:** "I think the folder/worktree can be in a different line with a symbol on the left, as the branch"
- **Found:** SF Mono, the font of Terminal, has of the likely symbols only `□` and `▸`; not `⌂`, `▤`, `◫`.
- **Built:** `/ shop` below the branch, always. The symbol was chosen by the agent, not yet judged.
- **Then said:** "or bring back the square, I think it was better." **Settled, built:** `□ shop`, on its own line.

## 14. The review of the page (an agent that read only the page, 12 findings)
- **Contradictions, fixed in the wording:** Space is that of the sidebar; the case of r-start needs input while reading; a folder outside a repository; a break does not outlast its day.
- **Not said, now said as the mock has it:** what a break looks like, one clock for several tmux servers, a break holds on all machines, `q` is for one tmux, the signs of the states, windows with several agents, grey and magenta, what a sync conflict ends in.
- **Asked the user:** agents that wait in the background; whether a circle filled by a sync starts a break (it does in the mock).
- **Left as settled:** back within the 10 minutes, Space ends the break; work only in another app after a break does not count; a repository that gets a remote is a new one.

## 15. The two questions of 14
- **Background. Said:** "if inputs are awaited from me, then yes it should be shown; otherwise, if the agent that delegated is the complete responsible for its lifecycle, then no." **Settled, built:** one that waits for the person has a line with `?` and no number; the others stay the number.
- **Sync. Said:** "Isn't a circle just another way to say the time? I don't understand the issue." **Settled:** no rule of its own: the time of the day reached a full circle, so a break starts, wherever it was counted. As in the mock.
- **Open:** Enter on such a line only says how to reach it (`claude agents`).

## 16. The build
- `dwa setup` writes the line for tmux and `--remove` takes it out; one of the person's own stays. README. A test for each case, those of tmux in a real one (`tests/tmux.rs`).
- **Review of the code, 12 findings, all fixed:** a break of a machine just left no longer stops the other one; agents are closed only when the process of the tmux server is gone; a tmux started again at once; nothing waits for the network; a second tmux server attached again; agents' ends are always sent, after `q` too; `t` in a narrow window; thin after `q`; the state `hidden` of before; two tests that looked at the machine they ran on, one of them perhaps the cause of the test that failed once.
- **On a copy of the real data:** the same day as the dwa before.
- **Known:** when tmux does not answer for 10 s, the panes of the sidebar stop reading it until they start anew (so before this too); the clock goes on. Not tried: a real lid, a real ssh, two real machines, Claude Code's own background sessions.
