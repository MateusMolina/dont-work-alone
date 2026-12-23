# What was meant

The rules r-start and r-hidden changed after this was written: by what Mateus chose, the clock says 30 and 40 (see `feedback.md`, 23).

Written before any prediction. For each case the result by the rules of `model.medl`, and whether the prototype does so (2026-12-23).

| Rule | Result | Prototype |
|---|---|---|
| r-focus | `notes` gets all 20 minutes, `shop-api` none. | yes |
| r-start | 10:00 minutes, on the clock of an empty circle. | yes, on a day that starts without a session in focus; one left over from yesterday is not settled |
| r-circle | The day `●○` (60 min: one full, 15 min of the next); each repository a grey `●` (30 of 45). The break came 15 minutes into `shop-web`. | yes |
| r-break | 5 minutes. | yes |
| r-break-end | 10:20. The prompt at 10:05 comes before the 10 minutes are over. | not checked: from reading the code, and only when that agent has the focus |
| r-away | 24. The 4 minutes count, since the input came within 5; the half hour does not. | yes, with made-up signs |
| r-one-clock | The one here. `shop-web` gets the 15 minutes; the sidebar on the server shows no clock. | yes, without real ssh |
| r-hidden | 10. | no: the time goes on to the window looked at last |
| r-windows | 0, 3 (`shop-api`), 1 (`shop-web`), 2 (`notes`). | yes |
| r-close | First: `handbook` with `●○` and a grey line for the shell. Then nothing; the 50 minutes stay in the total of the day. | yes |
| r-target | "The day is done" stands there since the 8th. The 9th fills, shows 9/8, and starts a break as always. | not checked beyond the drawing |
| r-route | The next one goes one model lower, unless it is one below the usual already. | as before, not changed |
| r-runs | All three stay with their outcomes, as far as the agent said them. It asks nothing. | no: agents still ask for goals |
| r-sync | 1h30, in two full circles. | not checked; times that overlap on both would be cut |
