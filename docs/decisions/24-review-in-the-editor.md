# 24. The editor shows what changed

Decided by Oladayo on 31 December 2026, with a yes to the sentence below.

## The question

Agents change a lot of code, and the person wants to see it with their own eyes, in Neovim, and to answer with comments. The architecture said that diffs are plugins. A plugin can draw a page, but it cannot draw in an editor or give it keys, and a page has no `gd`, no search, and nothing to edit.

We tried Neovim's own diff side by side: it needs two panes, cuts long lines, and shows removed lines in green on the old side. diffview.nvim and codediff.nvim are made of windows of Neovim, which cover a pane of Kea.

## Decision

1. **"Pages of diffs are plugins. The editor shows what changed in its own files."** It passes the test for the core: it reads only Git, so it is the same for a plain shell, Claude Code, and Codex.
2. **The old lines stand between the new ones,** drawn in the real file. The cursor cannot go into drawn lines, so `go` shows the old text as a text of its own.
3. **A file is seen when one goes past its last change.** One key does all.
4. **Language servers also start in a worktree outside of the folders of the project,** when it is one of a repository there. They run code of that folder, so Kea believes only what the repository of the project itself lists, and not what the folder says of itself.
5. **A review has a tab of its own,** because code needs the width. Each worktree has one.
6. **One commit shows its own text,** which nobody can edit, and not the file of today: the lines can be others by now. A comment there still goes to the file of today.

## What it costs

Kea keeps the text of each file that the person saw, in the folder of the profile, because only then it can show what is new since that. On Linux, it watches each folder of the worktree that Git does not ignore while a review is open. A long removed line is cut at the edge of the pane, and `go` shows all of it. Files over 1 MiB, those after the first 64 MiB, and files without text are in the list, but not compared line by line.
