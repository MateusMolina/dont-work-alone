# Feedback on dwa's sidebar and commands (Mateus, from 2026-12-23)

For each point: what Mateus said, what we settled on, whether it was tried in the mock (commit on `ui/feedback`), what is open.

Known before, not collected here: the selection bar only while the sidebar is active; agy shown as waiting for a permission.

## 1. Enter on handbook goes to shop-web
- **Said:** "why hitting enter in handbook goes to shop-web?"
- **Found:** Not reproduced as such: in a copy of the mock, Enter always went to the tile really selected. But after switching windows a key counted at once and was drawn only about 1 s later, so the bar showed another tile than the one Enter would take. Likely the cause, not confirmed. Each window also keeps a selection of its own, so the bar jumps when changing windows (the rule in @sidebar-selected covers this).
- **Prototype:** e109231: a key is drawn at once (about 0.05 s, measured in the copy). Not yet tried by Mateus.
- **Open:** whether it still happens to Mateus with the prototype.

## 2. The cyan bar says nothing
- **Said:** "I don't know what the cyan bar mean."
- **Found:** it marks the session that has the focus.
- **Prototype:** d93fcc9: no bar; that tile says "in focus · 56m today" instead. In the open mock since the reload.
- **Open:** whether the words are clear.

## 3. No background concept; time in focus per session, units counted globally
- **Said:** "I would like to simplify the FU and FS and BU. So Background is not a concept anymore, i think. We can just track the time a given session is focused. And track FUs+FS globally. Isn't it simpler?"
- **Read as:** FU = focus unit, BU = background unit, FS = focus session (the term of the earlier specification); to be confirmed. A session is just a session; it has a time in focus. Focus units belong to the day, not to a session. For the day: the units, and how many sessions had the focus.
- **Already so:** one timer that goes on when the focus moves, and each moment of a unit recorded with the session in focus; no new data is needed.
- **Would go:** background unit and background session as terms, and `background` in `dwa status`, `dwa time` and the domains.
- **Prototype:** d93fcc9, sidebar only: each tile shows its time in focus today, the head the total and the number of sessions. The commands still count background units.
- **Settled:** "yes makes more sense": this model, and work that never had the focus is not counted.
- **Open:** how a unit counts for a `free` domain; gone if domains go (5).

## 4. The minutes at the right of a tile
- **Said:** "what does 14m dmean there? and how is different to 56m in focus?"
- **Found:** it was how long the agent had been done or waiting; nothing said so.
- **Prototype:** ce48a67: gone from the right; only a waiting agent shows it, in words: "waiting for you · 19m". A done one shows no time.
- **Open:** whether Mateus misses the time for a done agent.

## 5. No goals, perhaps no domains; what else can go
- **Said:** "I think we should even stop tracking goals or even domains. This can simplify it even further. What else can go too?"
- **Prototype:** ce48a67, sidebar only: no goal and no key `g`; a tile shows the title the agent gives its pane. The agents' question for a goal and the commands are unchanged.
- **Settled ("fine with me"):** goals, results, domains and tasks go. With them: results (`goal`, `result`, awaiting a result, `end --cancel`, the question to the person); tasks; with domains `strategy`, `project`, `projects`; `edit` reduced to the times.
- **Settled:** `route` stays: "route is core of this tool" (I had proposed moving it out). `outcome` stays, for agents only, out of the main help: route learns from it. `models` goes as a command: `route` says when the models file is out of date.
- **Prototype:** bd6aa2f: `x` ends the session at once, `U` brings it back. Not yet tried by Mateus.
- **Lost by it:** comparing what was expected with what came (@uc-expect); time per task (@uc-time); a hobby that does not count towards the target (@uc-hobby, @uc-domain).
- **Open:** the use cases that lose their requirements (above) need rewording.

## 6. The data of the runs stays
- **Said:** "i just want to make sure the data stays, since it will be useful for stats and to retune the routing model"
- **Settled:** every run stays recorded, with its kind, route answer, tier, model, pool, agents, tokens, times and outcome. That is from now on: what is recorded already may go (7).
- **Follows from it (proposed by the agent, told to Mateus):** `runs` with `--json` stays as the way to read them, out of the main help like `outcome`; `runs import` goes.
- **Checked:** no statement in crates/dwa-store deletes a run, that of `dwa delete` on a session included.
- **Open:** not recorded today, and perhaps useful to retune: how much the task had to read (`--reading`) and what was left of each pool when it was routed.

## 7. No legacy
- **Said:** "you can wipe the db from my side. No legacy changes required. dont-work-alone is in brainstorming process tbh."
- **Settled:** the new format starts with an empty database: no migration, no old commands or keys kept for compatibility. Fields and tables of what goes are removed, not left unused.
- **Not done here:** ~/dwa-data was not touched; the wipe comes with the build of the new format. The sync repository and other machines hold the old state too, so they need the same, or a sync could bring it back.

## 8. The grey bar reads as "the session I am in"
- **Said:** "in the mock, i have shop-web active, but notes is active i presume, since its session is grayed"
- **Found:** the bar left behind, known already. But Mateus reads it as where he is, so the rule written (@sidebar-selected: shown only while the sidebar is active) should change.
- **Prototype:** 5a8e615: the bar is always at the session of the window; in the sidebar it starts there and the keys move it; leaving puts it back. A window without a session has none. Needs the tmux hook `window-pane-changed`. Checked in a copy of the mock, not yet judged by Mateus.
- **Open:** Mateus's judgement of the bar.

## 9. The focus is the window
- **Said:** "no. keep it simple. focus is whichever screen is active, no more f or separate tracking focus" (I had proposed that a prompt moves the focus.)
- **Settled:** the session of the window looked at has the focus; no key `f`, no `dwa focus`.
- **Prototype:** 1c0b313: so in the sidebar, "in focus" is no longer written (the bar says it), a tile shows "1h10 today". Checked in a copy of the mock; not yet judged by Mateus.
- **Chosen by the agent, to be confirmed:** a window without a session leaves the time with the session before; tiles stay in the order they started instead of the focused one first; ending a session no longer ends the focus unit; the first prompt of the day still starts the clock, looking does not; a session with less than a minute is not counted in the head.
- **Not solved in the prototype:** the pane of the sidebar does the tracking, so nothing moves while it is hidden or the window is under 100 columns; outside tmux there is no window to go by; with two clients the window changed last wins; time away from the terminal goes on counting; `dwa focus` still exists.
- **Break:** only the session of the current window shows; hiding the others is not yet judged by Mateus.

## 10. One break, circles, no focus unit
- **Said:** "also no j,k,f,x,u,+,-. I will explain. Also break and pause should be unified. I will call it just break for now on. Space manually starts break. After 45min (settable) or more of continuous focus, a break starts. Shows as a splash screen. +,- adds/reduces mins to the break. Every 45min of continuous focus anywhere shows as a circle. (in the sessions too). Also focus unit concept should change as well. It is just a configurable amount of time, which can be used to easily set the target."
- **Settled:** keys j k f x u go, + and - are only on the break's screen; pause and break are one; Space starts a break; one starts by itself after the focus length, on a screen of its own; a circle is one focus length without a break; the focus length is a setting, and the target is a number of them.
- **Prototype:** aed3e80: all of it, in the sidebar; the commands are unchanged (`dwa pause`, `stop`, `unit`, `extend`). Checked in a copy of the mock; not yet judged by Mateus.
- **Chosen by the agent, to be confirmed:** the break starts right at the focus length; it does not end by itself: at its end the screen says so and waits for Space, so time away is never counted; Esc hides the screen and the break goes on; keys on the screen count only after 1.5 s without typing; a circle shows at the session that had most of that stretch; stretches cut short earn no circle but their time counts; Enter (back since, 12) and U went with the keys that gave them a purpose; Space needs the sidebar active (prefix a, then Space); all sessions stay in the sidebar during a break.
- **Settled:** a session leaves the sidebar when its agent closes ("yes"). Prototype: 515a056.
- **Open:** what is typed at the moment a break starts is lost; "or more" in "45min or more": may one go on past it?.

## 11. An interruption should not cost the circle
- **Said:** "Oh, we need to brainstorm a way to make this more flexible." (of a call at minute 40 that costs the circle)
- **Settled ("yes"):** a circle is 45 min of focus however it is split, each session by its own time; the clock to the next break starts again only after a full break; a break skipped comes back after 10 min.
- **Said then:** "So maybe a Focus unit has a meaning a bit more complex than just "45min". This is not bad, it brings a bit of the previous model. What simple rules would you propose to fit that?"
- **Proposed by the agent, not yet answered or built:** (1) a focus unit is 45 min of focus, however split; it fills while a session's window is looked at and no break lasts; full, it is a circle; (2) a break stops the unit and never empties it; (3) a break is due after 45 min of focus since the last full one; (4) only a full break (10 min) is rest: after a shorter one the clock goes on where it stood, and when a break was due it comes back after 10 min of focus; (5) a new day starts with an empty unit. A session has time and circles of its own time, no units; a unit has no start, end, owner or command.

- **Said then:** "ok let us call this model A. Give me a Model B with simple rules where focus unit means not exactly 45min but can vary."
- **Model B, proposed by the agent, not yet answered or built:** (1) a focus unit is all focus between two full breaks, however long; (2) only a full break (10 min) ends it, after a shorter one it goes on; (3) at 45 min a break starts by itself, and cut short it comes back after 10 more min of focus; (4) a unit that ends with at least the minimum length is a circle, a shorter one leaves only its time. One clock instead of two. A session shows its time, and the circle of a unit it had most of. The agent recommends B.

- **Model B rejected:** "Model B introduces strange concepts like "long circle". Model A keeps it simple: circle = focus unit. Any other model you can suggest?"
- **Model C, agreed to be tried ("yes"); prototype 19d380d, checked in a copy of the mock, not yet judged by Mateus:** (1) a circle is a focus unit, 45 min of focus; (2) a break, of any length, stops it, and it goes on where it stood; (3) a full one starts a break. No full or short break, one clock. A break cut short comes back with the next circle, not after 10 min. Cost: after lunch at minute 40 a break comes 5 min later. It replaces what was settled above on a full break and the 10 min.
- **Follows in the prototype:** the top line is how full the circle is; the circles of the day come from its whole time, those of a session from its own, so those of the sessions may add up to fewer; a day starts with an empty circle.

## 12. The arrows and Enter are back
- **Said:** "bring back up,down and enter"
- **Settled:** ↑ and ↓ move the bar, Enter goes to that session, which so has the focus. j, k and the other keys stay out.
- **Prototype:** 51c4bcf: the bar starts at the session of the window, and is back there when the person leaves the sidebar; in a window without a session the first ↓ brings it in at the top. Checked in a copy of the mock; not yet judged by Mateus.

## 13. x closes a session
- **Said:** "x to close a session is also good actually."
- **Settled:** x is back, on the session with the bar.
- **Prototype:** 206fd94: it ends the agent's program (SIGTERM) and with it the session, asking for no result; the shell it was started from stays. The clock goes on while another session is left. Checked in a copy of the mock; not yet judged by Mateus.
- **Settled ("yes. it makes sense"):** when the agent works or waits, x says so and only a second x closes it. An agent on another machine, or in no pane here, is not closed: x says why.
- **Open:** tried only with the mock agents, not with a real Claude Code or agy; no Windows; no undo (the conversation can be resumed with the agent's own command).

## 14. Circles where the time was
- **Said:** "Also the circles should show where the hours are. time like 1h48 today should show when it is focused. a empty circle, semiopen (if more than half) should also show for incomple FU in it"
- **Settled:** the circles of a session stand below its title instead of beside its name; its time shows only while it has the focus, after them; the unit that is not full shows too: `○` before its half, `◐` from it.
- **Prototype:** 33c788c: the same for the day, where a unit before its half so looks like one still missing to the target. A session with less than a minute shows none, but for the one in focus. Not yet judged by Mateus.

## 15. The half circle is out of line
- **Said:** "why is the semicircle always out of aligment?"
- **Found:** Mateus's Terminal.app uses SF Mono, which has `●` and `○` but no half circle; `◐` comes from Menlo and stands about a tenth of the font size lower (measured). No half circle would be in line there.
- **Prototype:** a9cb3fe: a half unit is a grey `●`, on the day line, the tiles and the break screen. It replaces the `◐` of point 14. Not yet judged by Mateus.
- **Open:** a grey `●` alone is told from a full one by its colour only. The alternative is `◐` with a font that has all three, such as Menlo.

## 16. Sessions grouped by repository
- **Said:** "sessions should group by repository, since repo is still being tracked i believed."
- **Found:** it is: each session records the repository, by its remote `origin`, so git worktrees of one count as the same.
- **Prototype:** a9cb3fe: the name of the repository once, its sessions below it, a line only between repositories. A session goes by the title of its pane, without one by its branch. Repositories, and the sessions in each, in the order they started; outside a repository the folder groups. Checked in a copy of the mock with a worktree; not yet judged by Mateus.
- **For the specification:** the repository (project) of a session stays, though domains and the project commands go (5).

## 17. The circles belong to the repository
- **Said:** "how does grouping track time?", and "yes" to the proposal below.
- **Found:** it did not: time is recorded per session, so two sessions of 30 min showed two half circles, and the time of a closed session was in no group.
- **Settled:** the circles stand beside the name of the repository, for all its focus today, closed sessions included; a session has none of its own, only its time while it has the focus. It replaces the circles per session (10, 14). Time is still recorded per session.
- **Prototype:** 16e608a; checked in a copy of the mock. Not yet judged by Mateus.
- **Follows:** a repository whose sessions are all closed does not show, though its time is in the day's total. A session open but never looked at for a minute adds nothing visible.

## 18. The order and the numbers of the windows
- **Said:** "I think the order should kinda of follow the order of the windows-- also with the respective window number to be able to switch to it, or what is your opinion?"
- **Opinion given:** yes to both.
- **Prototype:** b7b8fef: each session has the number of its tmux window in front; the sessions of a repository by that number, and a repository stands where its first window is, so the numbers may jump between groups (0, 3, then 1). Without a window here (another machine, another tmux session): no number, last. It replaces the order by start (9, 16). Checked in a copy of the mock; not yet judged by Mateus.
- **Known:** after a window is moved or swapped, the sidebar follows within about 4 s, not at once.

## 19. Every window shows and counts
- **Said:** "what is your opinion on showing and tracking every window?", and "fine with me" to the proposal below.
- **Found:** a window without an agent left its time with the session before, so with another repository (9).
- **Settled:** time goes to the repository of the window that is looked at, agent or not. Every window of the tmux session shows; one without an agent as a grey line without an icon, with its time only while it is looked at. Outside a repository its folder groups it. The folder is the current one of its pane, so `cd` moves it. `x` closes only agents. The first prompt of the day still starts the clock.
- **Prototype:** e72570e; the head counts repositories, no longer sessions. Checked in a copy of the mock: `cd` to another repository and outside any, arrows, Enter and `x` on such a window, and the clock going on when the last agent closes. Not yet judged by Mateus.
- **Only in the prototype:** the time without an agent is kept in a hidden session per repository, so all its plain windows share one time, and `dwa status` lists these sessions. The real build would record time by repository, with the session if there is one.
- **Chosen by the agent, to be confirmed:** a plain window goes by its name in tmux; a window with an agent and other panes is the agent's.

## 20. Several tmux sessions, ssh, tmux in tmux
- **Said:** "what about different tmux shells and nested tmux"; "over several tmux sessions: i take your recommendation."; "how would the tool handle I connecting over ssh in one of the windows to a different machine and starting tmux there as well."
- **Settled, several tmux sessions:** each sidebar lists the windows of its own; agents in others show with where they are, their plain windows do not. Time follows the window looked at in any of them.
- **Prototype:** fc6aa45: a line "in other:0" below the title, since a name does not fit the column of the numbers. Enter goes there, checked in a copy of the mock.
- **Found, tmux in tmux on one machine:** without an inner sidebar all of it counts for the folder it was started from; with one, coming back to the outer window gives the time to the wrong repository, as the inner tmux does not notice.
- **Found, ssh:** the window here is plain, so its time goes to the folder ssh was started from; dwa there, when synced, counts too, and a merge lets the one who started later win; tmux there stays attached when the person looks elsewhere, so it goes on counting.
- **Proposed, not yet answered:** the machine the person sits at keeps the only clock. dwa in the inner tmux tells the repository of its current window through the title of the terminal, which passes through ssh; the outer dwa gives the time to that repository. Checked with two tmux on this machine that such a title arrives and changes at once; not over ssh.
- **Open:** how dwa there knows that a dwa here counts, so that it does not.

## 21. Away from the keyboard
- **Said:** "any robust way to recognize AFK? Keep in mind: the terminal is not the only app the user works. It may have an editor, a browser e.g."
- **Found:** macOS gives the seconds since the last key or mouse event in any app, with no permission, read in about 0.02 s (`HIDIdleTime`); also whether the screen is locked, and whether an app keeps the display on, as for a video or perhaps a call (seen for a video in Firefox). Windows has the like (`GetLastInputInfo`); Linux depends on the desktop. Neither tried.
- **Settled ("Nice. Yes."):** after 5 min without input in any app, or a locked screen or sleep, the clock stops, back-dated to the last input, and goes on by itself at the next input; no break and no screen. Not while an app keeps the display on, unless locked. Only this machine's input counts.
- **Prototype:** 0f1f65f, macOS only; elsewhere the person is never away. The clock is grey with "away" after it. The count goes back to the last input, for sleep to when the machine slept. A break goes on whether the person is there or not. Checked in a copy of the mock with made-up signs (away, back, locked, video, break); sleep only in unit tests; the real signs are read, but not waited for. Over ssh what is typed in tmux counts instead of the input of the machine; not tried.
- **Tooling:** a file `.sidebar/idle` in the data folder stands in for the system: seconds without input, and `locked` or `held`.
- **Open:** two machines that sync and both show the sidebar: the one left alone would stop the clock of the other (belongs to "one clock", 20); an app that always keeps the display on, such as Amphetamine, turns this off; whether 5 min should be a setting.
- **Follows:** time in a browser or editor goes on counting for the window looked at last in tmux.

## 22. One clock: ssh, tmux in tmux, two machines
- **Said:** "yes." (to working out simple rules before building)
- **Settled ("yes."), (1) and (2) for the mock, (3) for the real build:** (1) the clock runs on the machine whose keyboard the person uses; (2) a dwa reached through another terminal, over ssh or in a tmux in a tmux, never counts: it tells the outer one the repository of its current window, which gets the time as after a `cd`; its sidebar shows windows and agents, but no clock, circles or breaks; (3) of two machines that sync, the one with the latest input has the clock, and one left alone never stops the clock of the other.
- **Replaces:** the title of the terminal as the way to tell (20), and typing over ssh as input (21).
- **Checked:** tmux takes an OSC 7 message from the inner terminal as `#{pane_path}` and leaves the title alone, between two tmux on this machine; not over ssh. It stays after the inner tmux ended, so it may count only while ssh or tmux runs in that pane.
- **Refined while building:** a dwa counts by itself when a plain terminal shows it, such as a phone; it leaves the clock to the outer one only when every terminal that shows its tmux session is a window of a tmux, which tmux tells (`client_termtype`). So no time is lost over ssh from a device without dwa, and what is typed there tells whether the person is away (21).
- **Prototype:** f92000b. Checked in a copy of the mock with a second tmux with data and an ssh environment of its own: the window here goes to the repository there, also after leaving it and coming back, and back to its folder when the inner tmux ends; the clock there stands still; a plain terminal on it starts it. Not tried: real ssh (it is off on this machine), mosh, Windows.
- **Known:** the outer sidebar follows within about 4 s. An outer tmux without dwa counts nothing. When ssh is started by a script, tmux may name the shell instead of ssh, and the window stays with its folder. With sync set up on both, the clock there is not stopped, which is for (3).
- **Tooling:** `mock.sh server` adds a window `ssh` that stands for such a machine; `mock.sh other` an agent in another tmux session.

## 23. The specification becomes one page
- **Said:** "I am even wondering whether we even need the specification folder."; "it is a test project. But indeed, with a mock and an agent in a tight loop, we covered way more ground."; of one page in medl with cases to predict: "that is fine with me. Let us try it. So we can actually build it all in this branch and merge in main."
- **Settled:** spec/ gives way to `model/model.medl`: the words, the rules each with a case, and what cannot be seen. Written after the mock, from what survived. Mateus predicts the results before the build; `model/answers.md` holds what was meant, committed before that. A case predicted otherwise means a rule that is unclear, wrong or not needed.
- **Then:** the real build on this branch, a review by an agent that did not write it, spec/ and its tooling removed once what routing and sync need from it is carried over, merge into main. Pushing main publishes a release and needs the sync repository and the other machines emptied: ask first.
- **Predictions, 2026-12-23:** case 1 (r-focus) as meant, once "the window I have the focus" was cleared up: `notes`. Case 2 (r-start): "it depends, did I open tmux?", so the rule had a gap.
- **Settled by choosing among options:** time in another app goes to the window looked at last; opening tmux, or the first thing done in it on a day, starts the clock, no longer the first prompt; a break ends by Space, or by the first prompt after its meant length; hiding the sidebar goes on counting, against the recommendation.
- **Follows:** the clock, the focus and the breaks can no longer depend on a pane of the sidebar, which does them in the prototype.
- **Then given as options, all settled:** as recommended for circles, order, a closed repository, target, routing, runs and sync. Not as meant: a break runs on as overdue with a `+` until any key in tmux, in place of a prompt (4); the first 5 minutes of an absence count, so nothing is back-dated (6); ssh is a window like any other, "Am I overthinking this?" (7). So the dwa inside another tmux goes (20, 22), and private use in the evening counts no more once a break has begun.
- **For the experiment:** the free answers to cases 1 and 2 found a gap in a rule (when a day starts). With options and the recommended one first, the rest shows what Mateus prefers, not what they would have predicted.
- **Results:** now in `model/model.medl` beside each rule; `answers.md` is gone (f52b5aa has it).

## 24. The mock follows the page
- **Said:** "can you ge the mock up to speed?"
- **Prototype:** "proto(sidebar): the rules of the page": a background process per tmux server (`dwa sidebar track`) counts, whether the sidebar is shown or not, and ends with tmux; the panes only draw. The clock starts with the first thing done in tmux on a day; a break past its length shows `break +mm:ss` until any key in tmux; the first 5 minutes of an absence count; without a terminal on tmux nothing counts; agents are no longer told to ask for a goal; the code for a dwa inside another tmux is reverted.
- **Checked:** the rules of the clock as tests (`sidebar/track.rs`), and in a copy of the mock with keys from a real terminal: hiding and showing, a locked screen, an overdue break ended by a key.
- **Left for the real build:** the commands (`goal`, `domains` and the like) still exist; the data still has the old form; two machines (r-one-clock) and sync are untouched; the old conformance corpus was not run and no longer fits.

## 25. A short name for session and window
- **Said:** "any compact notation for session and window to show instead of just the window number?"
- **Prototype:** tmux's own `session:window`. An agent in another tmux session has `other:0` where the others have their number, in place of the line "in other:0"; the session's name is cut to 8 columns. Windows of this tmux session keep the bare number, which is also the key after the prefix.
- **Settled:** "it reads well."

## 26. Stats
- **Said:** "Also add a stats (s) to show the work done by repo by day, week and month. also routing stats"
- **Prototype:** `s` opens a popup: repositories against the last 7 days, and with `←` `→` weeks or months; for days also the full circles. Below, for the same stretch, the runs by kind of work and answer (ok, fixed, redone, unsaid, tokens, and the model the next goes to, by all runs until now), and by model. A break that begins takes its place, since tmux shows one popup at a time.
- **Data:** nothing new is stored. Closed repositories are in it. A stretch is of the day it started on, as in the sidebar.
- **Tooling:** `mock.sh history` adds made-up past weeks and runs; a fresh mock has them.
- **Seen once, not explained:** after a reload of the copy in a break, its sidebar pane was blank with tmux's `[0/0]`; about ten further reloads did not bring it back.

## 27. Built
- **Said:** "that is good. I think it has everything. Build it, merge to main, and push."
- **Built:** the page (`model/model.medl`) in core, store and program; each of its cases is a test (`r_…`), and `crates/dwa-cli/tests/cli.rs` runs the program as agents, setup, updates and a second machine do. The specification, its corpus and tools are gone; so are sessions, goals, results, domains, tasks, units, `dwa models`, `dwa runs import`, `dwa revert`. The models file out of date is said by `dwa route`.
- **Data:** a new format. The first start copies the old state beside it and begins an empty one. An older dwa refuses the new state (the live check found that it would have emptied it).
- **Not tried yet:** a real sleep, `x` on a real Claude Code or agy, psmux.

## Handover from the orchestrating session (2026-12-23)
It has wrapped up; the redesign stays here, with Mateus. This file is the list from now on, no longer the copy in its scratchpad. What it passed on:
- `main` is at ac3817c (part 4, agy waiting, git access in worktrees); `ui/feedback` started from 740f0c7 and lacks it. Merged on 2026-12-23, with Mateus's yes.
- Order of work: specification first, reviewed by an agent that did not draft it, agreed by Mateus, then unfold. spec/ may be taken over once Mateus wants the rules written.
- @sidebar/sidebar-selected on main is written but not built; points 8 and 9 replace it.
- A push to main with a new version in Cargo.toml publishes a release. The new format (point 7) needs a new version, and the sync repository and other machines emptied with it. Ask Mateus before pushing or wiping.
- In psmux on Windows the sidebar draws nothing and squeezes the shell. Turning it off there was proposed to Mateus, not answered.

## Tooling
`mock.sh reload` puts the program built last into the open mock, windows and data kept. `mock.sh group` adds a second session in shop-api, in a worktree; a fresh mock has it.
