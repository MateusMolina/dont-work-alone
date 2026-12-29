# dwa-route beside subtask, Harness Router and claude-code-router

29 December 2026. dwa 0.2.6; the others at the commits linked below.

## Recommendation

**Keep dwa's router, replace it by none of these, and take over one thing: stop a subagent and go on with a correction.**

- None of the others chooses by the task, by what is left of both subscriptions, and by what came of earlier runs. None runs agy with a
  model chosen for the task.
- The gap that counted most against dwa is half closed already. A `dwa run` on agy that is interrupted can go on with `dwa route warm` and a
  brief with the correction: tried, it works. **On claude it fails**, for dwa learns the id of the conversation only from the answer at
  the end. `claude --session-id <uuid>` would let dwa choose it before the start (not tried). Then name the way in the README and in what
  `dwa route` prints: nothing says today that it exists.
- A message without stopping is a later step: both programs list `--input-format stream-json` in their `--help`. Not tried.

**How sure:** quite, that none fits as it is: that rests on their source. Not at all, on whose results are better: only dwa was run.

**What would change it:** harness-dispatch reading what is left of a subscription and going on with a conversation; a need for Codex or Cursor,
which it runs and dwa does not; or keeping up with claude and agy becoming more work than dwa's router is worth.

**What dwa does worse:** harness-dispatch keeps a run alive when the agent that asked ends, shows its output meanwhile, goes to another
program when one fails, and can make the worktree itself; dwa does none of these. The first line of `dwa route` said `fix on sonnet` while
the run went to a Gemini model: only `dwa runs --json` told. An interrupted run on claude also loses its count of tokens.

## On paper

"subtask" is two projects. The link leads to a plugin of [PocketConservatory][pc]; [zippoxer/subtask][zs] is an unrelated, better known one,
and the only one with corrections. Harness Router is now called [harness-dispatch][hd].

| | dwa-route | subtask (PocketConservatory) | subtask (zippoxer) | harness-dispatch | claude-code-router |
| --- | --- | --- | --- | --- | --- |
| Runs agy | yes | no: codex, gemini, cursor ([skill][pc-skill]) | no: claude, codex, opencode ([harness][zs-h]) | yes, with every permission check skipped ([config][hd-agy]); on in 0.12.0, off on main | no |
| Subscriptions through the programs | yes | yes; what is left comes from `npx cclimits`, which reads the stored logins ([script][pc-q], [cclimits][ccl]) | yes | yes, never reads logins | no: a proxy; it can import the login of Claude Code ([source][ccr-login]) |
| Chooses by | task, quota, earlier outcomes (`route.rs:189`, `:215`) | kind of task and quota, by instructions to the model ([table][pc-ctx]) | nothing: you set program and model | fixed scores per program; quota of a CLI always counts as full ([quota.ts][hd-q]). Tiers of model only on main, not in 0.12.0 | rules per request, or a tag the model writes ([routing][ccr-r]) |
| Refuses subagents started past it | yes, by hook | only when claude runs low ([hook][pc-hook]) | no | no; only a subagent that dispatches again ([source][hd-n]) | no |
| Records tokens / outcomes | yes / yes | no / no | not looked at / no | yes / only success or failure ([log][hd-log]) | yes / no |
| Goes on with a conversation | yes | no | yes, `--resume` ([claude.go][zs-c]) | no; passes on the earlier prompt and answer | does not apply |
| Message during the work | no; stop and go on: agy yes, claude no | no | stop and go on: `interrupt`, then `send` ([send.go][zs-s]) | no; cancel and start anew | does not apply |
| Denied permission | not given; told with the answer | another program, or a looser sandbox | does not arise: `bypassPermissions` ([claude.go][zs-p]) | route skipped if it cannot keep to the profile; what claude was denied is not passed on ([config][hd-cl]) | does not apply |
| Writes | hooks of claude and agy, a line for tmux | plugin with two hooks | skill in `~/.claude`; updates itself daily | `~/.harness-dispatch`; an MCP entry in Claude Code, if asked | `~/.claude/settings.json`, to lead claude to itself ([source][ccr-set]) |
| Licence, last release | MIT, 0.2.6 | MIT, no releases | MIT, 0.2.0, January 2026 | MIT, 0.12.0, 4 October 2026 | MIT, 3.1.6, 21 November 2026 |
| Upkeep | one person | one person, 11 commits | one person, **archived** | one person, 410 commits | 76 contributors, active |

**claude-code-router** is not comparable: it chooses a model for each request, below the program, and dwa a program and model for a task. The
two could be stacked, but with subscriptions only by handing the login to a proxy, and [Anthropic][a-legal] means that login for "ordinary use
of Claude Code and other native Anthropic applications". With API keys it would be another matter.

**Terms:** harness-dispatch holds that Google forbids starting agy from other tools. The [terms][g-terms], read on 29 December, allow "using the
Antigravity CLI in headless mode" and "calling it as a tool or subagent from another harness". `claude -p` [draws on the subscription][a-sdk].

## Runs

harness-dispatch was the only one left to run. It was installed in a temporary folder and its `status` worked. The command that would have
started its first three subagents, one of them with an unrestricted shell, was refused by the permission check of Claude Code. It was not tried
in another way. So this is dwa alone, six runs of the twelve allowed: **a baseline, not a comparison**.

| Case | Model that dwa chose | Tokens | Time | Result | By hand |
| --- | --- | --- | --- | --- | --- |
| Review of `554f339` | gemini-4-neon-high | 297,000 | 7 min 41 s | 3 of the 6 known problems, 1 more | nothing |
| Review of `a4756ed` | gemini-4-neon-high | 228,000 | 5 min 39 s | 3 of the 6 known problems, 1 more | nothing |
| Fix of `cebeed6`, from its parent, stopped after 45 s | gemini-4-hydrogen-medium | 48,000 | 44 s | no change in the files yet | the signal to stop |
| The same conversation, with one more thing to do | the same | 27,000 | 43 s | done; the later tests of this repository pass for both parts | a route, a short brief |
| The same fix on claude, stopped after 40 s | sonnet (agy taken out of `models.toml`) | not recorded | 40 s | files changed, **conversation lost**, `warm` refused | all of it again |
| Mechanical: two tests made to fail, in two crates | gemini-helium-low | 19,000 | 9 s | both reported, with line and values | nothing |

- The known problems are those in `feedback.md` at `22dec53` and `447b8f9`, matched by hand. The one more is the same in both reviews: `q` sends no
  last sync when none runs yet. By the
  code it is real, in a short moment, and still there in 0.2.6 (`Tracker::rest`); not reproduced. Other findings were not checked, so false
  ones were not counted.
- What was found is the work of the model, not of the router. dwa's part: it chose agy each time, by what was left, sent the
  reviews to the highest tier and the mechanical run to the lowest, and recorded tokens of all but the stopped claude.

## Not tested

- Any run of harness-dispatch, and so whether its results, times or tokens differ: refused, as said above.
- Both subtasks and claude-code-router: they do not run agy; the first also reads stored logins, the second is archived, the third is a proxy.
- A long refactoring, a denied permission in a real run, macOS, `claude --session-id`, and messages through `stream-json`.
- Whether dwa's tiers move well with the outcomes: six runs in an empty record cannot show it.

[pc]: https://github.com/PocketConservatory/plugins/tree/78315839ef2024758fab74a04af68113718bed05/subtask
[pc-skill]: https://github.com/PocketConservatory/plugins/blob/78315839ef2024758fab74a04af68113718bed05/subtask/skills/delegate/SKILL.md
[pc-ctx]: https://github.com/PocketConservatory/plugins/blob/78315839ef2024758fab74a04af68113718bed05/subtask/skills/delegate/context.md
[pc-q]: https://github.com/PocketConservatory/plugins/blob/78315839ef2024758fab74a04af68113718bed05/subtask/quota-pressure.sh
[pc-hook]: https://github.com/PocketConservatory/plugins/blob/78315839ef2024758fab74a04af68113718bed05/subtask/pre-tool-quota-check.sh
[ccl]: https://github.com/cruzanstx/cclimits#credential-locations
[zs]: https://github.com/zippoxer/subtask/tree/0d4fa0e796da1b931ca26b803f4806defcc319da
[zs-h]: https://github.com/zippoxer/subtask/tree/0d4fa0e796da1b931ca26b803f4806defcc319da/pkg/harness
[zs-c]: https://github.com/zippoxer/subtask/blob/0d4fa0e796da1b931ca26b803f4806defcc319da/pkg/harness/claude.go#L67
[zs-p]: https://github.com/zippoxer/subtask/blob/0d4fa0e796da1b931ca26b803f4806defcc319da/pkg/harness/claude.go#L219
[zs-s]: https://github.com/zippoxer/subtask/blob/0d4fa0e796da1b931ca26b803f4806defcc319da/cmd/subtask/send.go#L434
[hd]: https://github.com/fstubner/harness-dispatch/tree/cf907e77d974db4ac82f8da7c80daf66ce914b1f
[hd-agy]: https://github.com/fstubner/harness-dispatch/blob/cf907e77d974db4ac82f8da7c80daf66ce914b1f/config.default.yaml#L379-L382
[hd-cl]: https://github.com/fstubner/harness-dispatch/blob/cf907e77d974db4ac82f8da7c80daf66ce914b1f/config.default.yaml#L106-L108
[hd-q]: https://github.com/fstubner/harness-dispatch/blob/cf907e77d974db4ac82f8da7c80daf66ce914b1f/src/quota.ts#L4-L24
[hd-n]: https://github.com/fstubner/harness-dispatch/blob/cf907e77d974db4ac82f8da7c80daf66ce914b1f/src/nested-dispatch.ts
[hd-log]: https://github.com/fstubner/harness-dispatch/blob/cf907e77d974db4ac82f8da7c80daf66ce914b1f/src/dispatch-log.ts#L115
[ccr-login]: https://github.com/musistudio/claude-code-router/blob/6b6ca0cbc47398fb95d55cf01cc5734d45da1130/packages/core/src/agents/local-providers/claude-code.ts#L224
[ccr-r]: https://github.com/musistudio/claude-code-router/blob/6b6ca0cbc47398fb95d55cf01cc5734d45da1130/docs/src/content/docs/en/configuration/routing.md
[ccr-set]: https://github.com/musistudio/claude-code-router/blob/6b6ca0cbc47398fb95d55cf01cc5734d45da1130/packages/core/src/profiles/service.ts#L2429-L2445
[a-legal]: https://code.claude.com/docs/en/legal-and-compliance
[a-sdk]: https://support.claude.com/en/articles/15036540
[g-terms]: https://antigravity.google/terms
