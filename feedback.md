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
