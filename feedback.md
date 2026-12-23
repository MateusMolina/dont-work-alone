# Redesign: branch and worktree in the sidebar (from 2026-12-23)

## 1. See the branch and the worktree
- **Said:** "i want to see branch/worktree in the sidebar as well. Maybe as a toggable option"
- **Settled:** not yet
- **Prototype:** 4279244; only checked by the agent, in a copy of the mock.
- **Chosen by the agent:** a grey line below the title: `fix-login`, and in a linked worktree `fix-login in api-login`; at most two lines. On every window, with an agent or not. `b` shows and hides it in all windows at once; it starts shown. Without a branch, the commit. A tile without a title goes by its agent's kind, no longer by its branch, while the line is shown.
- **Open:** the same `master` on many tiles may be noise. Shortcuts: a file in `.sidebar` stands for the setting; git is asked for every folder each time tmux is looked at (about every 4 s, in panes that are seen); no tests. Agents on other machines show the branch they opened with. Not known: whether the folder of the pane follows a real Claude Code that moves into a worktree by itself.

## 2. Symbols
- **Said:** "maybe add some symbols to better distinguish?"
- **Settled:** not yet
- **Prototype:** 95fea4d; only checked by the agent. `⌥ fix-login` for the branch and `□ api-login` for the worktree, in place of "in" (1).
- **Found:** the user's terminal is Terminal.app. The usual branch signs (`⎇`, that of Powerline) are not in its fonts and would sit crooked; `⌥` and `□` are in SF Mono, Menlo and Fira Code.
- **Chosen by the agent:** magenta symbols, grey names; one line each, cut at the end, in place of two lines for a long branch; both on one line when they fit.
- **Open:** whether every window shows it, or only those in a worktree or off the main branch (asked, not answered). Fonts on Windows and Linux not checked.

## 3. `g`, and commits not pushed
- **Said:** "instead of b, make it g (for git). Also add the information about commits added without pushing (like this upper arrow, maybe the down arrow too)"
- **Settled:** the key is `g` (replaces `b` in 1).
- **Prototype:** c47ca90; only checked by the agent, against `git status`. `⌥ fix-login ↑2 ↓1`: ↑ commits not pushed, ↓ commits of the remote that are not here. Nothing when there are none.
- **Chosen by the agent:** the arrows in the normal text colour; a long branch name gives way to them. ↑ of a branch that was never pushed counts the commits that no branch of the remote has. A repository that never had anything from a remote shows none.
- **Follows:** ↓ is only as fresh as the last `git fetch`: dwa does not fetch.
- **Open:** changed files that are not committed are not shown. Agents on other machines show only their branch.

## 4. Only when it says something; built
- **Said:** "lgtm. implement mock, merge in main and push"
- **Settled:** no line on the main branch, in the main folder, even with the remote.
- **Built:** the rule `r-git` on the page, tests, the setting `show-git`; git is asked beside the drawing, so keys never wait for it. This list goes with the merge and stays in the history.
- **Chosen by the agent:** the main branch is the one the remote has as such, or `main`/`master` where git does not know.
