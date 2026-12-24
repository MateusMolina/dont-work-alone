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
- **Settled:** not yet

## 2. Work left open
- **Said:** "if any unwrapped work was left, if I want another 5 min to wrap up. Not so sure what constitutes unwrapped here. If we don't have a really weak rule (not assuming much about the user and repo habits), then better let this part go."
- **Rule proposed:** `q` asks first only while an agent on this machine waits for you. `+` presses `q` again for you in 5 minutes. Git is not looked at: whether changes are committed or pushed is a habit.
- **Settled:** not yet
- **Chosen by the agent:** agents at work are a grey line and hold nothing up, as they go on without dwa.
- **Open, not for the real build:** two `+` give two timers; the timer shows nowhere; it is a delayed run-shell, lost with tmux; in the mock 5 minutes are 20 seconds (`DWA_MOCK_MORE`); agents of all tmux servers of the machine count.
