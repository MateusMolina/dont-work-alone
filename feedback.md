# Redesign: branch and worktree in the sidebar (from 2026-12-23)

## 1. See the branch and the worktree
- **Said:** "i want to see branch/worktree in the sidebar as well. Maybe as a toggable option"
- **Settled:** not yet
- **Prototype:** this commit; only checked by the agent, in a copy of the mock.
- **Chosen by the agent:** a grey line below the title: `fix-login`, and in a linked worktree `fix-login in api-login`; at most two lines. On every window, with an agent or not. `b` shows and hides it in all windows at once; it starts shown. Without a branch, the commit. A tile without a title goes by its agent's kind, no longer by its branch, while the line is shown.
- **Open:** the same `master` on many tiles may be noise. Shortcuts: a file in `.sidebar` stands for the setting; git is asked for every folder each time tmux is looked at (about every 4 s, in panes that are seen); no tests. Agents on other machines show the branch they opened with. Not known: whether the folder of the pane follows a real Claude Code that moves into a worktree by itself.
