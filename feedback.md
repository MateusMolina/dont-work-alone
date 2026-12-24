# Redesign: starting, leaving, and the thin sidebar (from 2026-12-24)

Mock: `mock/mock.sh`, the real dwa with made-up data in `~/.cache/dwa-thin`, on a tmux server of its own.

## 1. Leaving dwa
- **Said:** "what are the ways the user can exit dwa? How is sync handled there? Is there cases we keep counting time when the user doesn't want it?"
- **Found:** there is no quitting: hiding goes on counting. Detaching or closing the terminal stopped the clock, but the sync stopped in the same moment, so that its last change went out was luck. When the tmux server ended (`exit` in the last shell, `kill-server`), tmux ended the counter too: the time stayed open and ran on, for up to 10 minutes after it was last seen (written every 5), and was not sent.
- **Found, counting that may be unwanted:** with a terminal still on tmux, any use of the machine counts, a film too (r-focus, r-away). It ends with the circle, whose break only a key in tmux ends: at most 45 minutes.
- **Prototype:** f2c0be8: the counter outlives tmux by about 3 s, stops the clock and sends what is left; the same on detaching. Checked by the agent with a local sync repository: both ends of time arrive there. Not yet judged by the user.
- **Rule proposed (r-leave):** The clock stops when no terminal shows tmux any more: detached, closed or ended. What is left to sync goes out then.
- **Settled:** not yet
- **Open:** whether unwanted time in other apps needs more than Space or detaching. While detached nothing syncs by itself: what agents do then goes out at the next attach. Not tried: offline at that moment, shutting the machine down, closing a real terminal window. Whether a real agent says that it closes when tmux is killed. No tests yet.

## 2. dwa starts with tmux
- **Said:** "Should dwa fire up when the user start tmux-- not only for starting an agent. We track windows as well."
- **Found:** tmux starts it only from its configuration. One line is enough: `run-shell -b 'dwa sidebar auto'`.
- **Prototype:** f2c0be8: that line in the configuration of the mock; `mock.sh new` opens a tmux without any agent. Checked by the agent.
- **Rule proposed (r-start, extended):** dwa starts with tmux, agent or not.
- **Replaces:** "dwa changes no file of tmux" (page, What you cannot see; README).
- **Settled:** not yet
- **Open:** `dwa setup` would write the line (asking, as for the rest), and `--remove` take it away. Not built. Which file, when there are two.

## 3. Thin, not hidden; `a`
- **Said:** "Hiding the side bar should just make it really thin (it is never really hidden and is still being able to be focused with Prefix a. Also why not use a as shortcut for hiding?"
- **Prototype:** f2c0be8: 3 columns: the minutes in the circle, the full circles, each window by number with the icon of its agent. `a` in the sidebar makes it thin or wide, so prefix a, a. `q` is gone. Checked by the agent; not yet judged by the user.
- **Chosen by the agent:** thin, `a` goes back to the pane; wide, it stays in the sidebar. `?` and `t` make it wide, as they need room. What a key says shows in the status line of tmux. A window under 100 columns, which had no sidebar, has the thin one. `dwa` alone does the same as `a`. The icons in the names of windows stay.
- **Rule proposed (r-hidden, replaced):** `a` in the sidebar makes it thin, and wide again. It is always there, and the clock goes on.
- **Settled:** not yet
- **Open:** thin is forgotten when tmux ends. In a window under 100 columns `a`, `?` and `t` cannot widen it. News of the sync show only when wide. No way left to take the sidebar out of a running tmux. No tests of the drawing; README not changed.
