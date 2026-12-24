# Quitting dwa

## 1. `q` is uneventful
- **Said:** "I think it is a bit uneventful that it quits and then nothing happens. Maybe some small splashcreen animation with the stats for the day."
- **Settled:** not yet
- **Prototype:** a screen over the terminal: the time of the day counts up, the circles and a bar for each repository fill, in 1.4 seconds.
- **Chosen by the agent:** it stays until a key; dwa is off behind it already. Only today; no runs, breaks or comparison with other days. At most 5 repositories.
- **Open:** `q` always shows it, also in the middle of a day.

- **Then said:** "it looks really good."

## 3. A random positive message
- **Said:** "What about one random positive message?"
- **Prototype:** one of 12 in italics below the repositories, once the counting ends; also while it asks.
- **Chosen by the agent:** the 12 texts, in English, built in; each has to be true of a short or bad day too. The same one can come twice in a row.
- **Then said:** "I think we can remove the message. It clutters." **Settled:** removed.

## 4. Did the sync work?
- **Said:** "I would like a sync indicator, maybe when the splashscreen shows it starts to sync. This sync indicator should be the same used in the sidebar when it is syncing. Something sutile. Rationale: I am always wondering if the sync worked or not."
- **Found:** the sidebar had none; it only said once that syncing failed. Quitting already synced a last time, in the background, and its failure was said nowhere.
- **Prototype:** `↕`, grey when in step, white while it syncs, yellow when it failed. In the sidebar at the right of the last line, thin too; `?` says it in words with the time. On the screen of `q` with words.
- **Chosen by the agent:** the symbol (SF Mono has no `↻` or `⇅`); no motion; without a sync repository nothing shows; `q` on the question goes on to the goodbye instead of closing, so that the sync is seen; "synced" there means one that began after dwa was off.
- **Settled:** not yet
- **Open:** after 90 seconds without a sync the screen says that nothing came of it; a cut off sync shows as going on for 3 minutes.

## 2. Work left open
- **Said:** "if any unwrapped work was left, if I want another 5 min to wrap up. Not so sure what constitutes unwrapped here. If we don't have a really weak rule (not assuming much about the user and repo habits), then better let this part go."
- **Rule proposed:** `q` asks first only while an agent on this machine waits for you. `+` presses `q` again for you in 5 minutes. Git is not looked at: whether changes are committed or pushed is a habit.
- **Settled:** not yet
- **Chosen by the agent:** agents at work are a grey line and hold nothing up, as they go on without dwa.
- **Open, not for the real build:** two `+` give two timers; the timer shows nowhere; it is a delayed run-shell, lost with tmux; in the mock 5 minutes are 20 seconds (`DWA_MOCK_MORE`); agents of all tmux servers of the machine count.

## 5. How often it syncs
- **Said:** "I think every 5min is a better one. And fix the offline."
- **Found:** that the clock still runs already went out only every 5 minutes. 100 of 278 commits held nothing but what agents do (and the clock).
- **Built:** what agents do waits up to 5 minutes, or goes with anything else. `offline` only for the network, else what git says.

## 6. The review of the code (an agent that did not write it, 6 findings), fixed
- `+` was lost when a break or no terminal was in the way; closing the terminal at the question quit; `synced` could mean the sync before the last; a quit that failed halfway could not be repeated; a break that began during the question had no screen; README on closed agents.
