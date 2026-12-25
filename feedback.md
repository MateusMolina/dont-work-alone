# When a break is overdue

## 1. Only a full circle gives a break its 10 minutes
- **Said:** "I think autobreak and manual break should start as overdue time and not from the default break time of 10min. The default break time should only show when the focus unit ends (the 45min blocks)."
- **Found:** there was one kind of break, always with the length of the setting. "Autobreak" is taken to be the break that starts when you are away (5 minutes without input, a locked screen, sleep).
- **Settled:** not yet
- **Prototype:** Space and being away start a break that counts up from `+00:00`, yellow. A full circle starts one of 10 minutes, as before.
- **Chosen by the agent:** overdue means what it meant: any key in tmux ends it, Esc too, so such a break cannot be hidden and go on, nor get `+`/`-` minutes. The screen says "Break", not "The break is over". Keys in the first 2 seconds do not end it.
- **Open:** the kind of a break is in the beginning of its id (`own-`, `away-`), a shortcut. A machine with an older dwa still gives them 10 minutes. Three tests hold the old rule and fail: `r_away_sleep_starts_a_break_at_once`, `r_break_end_only_a_key_in_tmux_ends_an_overdue_one`, `r_one_clock_a_break_holds_on_every_machine`. The page (r-break-end, the word Break) and the README are not changed.
- **Seen beside it:** after `reload` during a break its screen did not come back within 17 seconds, only the sidebar showed it. Cause not looked for.
