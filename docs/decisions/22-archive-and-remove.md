# 22. A project can be archived, or removed with all its data

Oladayo decided on 30 December 2026: "lets then have both removing and archiving, removing does exactly what it means, remove the project and all its data, archive should do that exatly, only arcivhe it and no data removal". This replaces "removing a project deletes nothing" of records [19](19-local-or-in-cloudflare.md) and [20](20-project-owns-conversations.md).

## Why

"Remove" kept the folder, the repository, and the conversations, and still deleted the tasks. So nobody could put a project away and keep all of it, and nobody could get rid of its data either.

## Decision

1. **Archive deletes nothing.** The panes end, the project goes from the lists, and `kea project unarchive` brings it back with all it had.
2. **Remove deletes all that Kea keeps for the project,** on each computer and in the account: its tasks with their threads, its small folder with every file in it and the Git repository of it, its saved conversations in both forms, its comments, and its place in the sidebar. Nothing brings it back.
3. **What Kea did not make stays:** the folders that were added to the project, their repositories, worktrees, and branches, pull requests, and the own files of the agents, such as `~/.claude`.
4. **The small folder goes only when it is nothing else.** The state must say that Kea made it for this project. When it is a link, is a folder with code of any project, has one in it or lies in one, has another repository in it, is a repository that Kea did not make, or has another origin, it stays, and Kea says why. A link in it goes, and never what it points to. Other files in it go, also code: an agent of a project without other folders starts there. So the question says how many files are not Markdown, such as "57 other files in ~/kea/shop". It counts what is on the computer that answers, and another one can have files that did not come here yet.
5. **Nobody deletes by accident.** `kea project remove` changes nothing without `--delete-all-data`: it says what would go, and names `archive`. So a script or a window from before gets a refusal. The window always asks, and "Archive" is a button of that question.
6. **It is one way.** The wish is on disk before anything ends. What cannot go now is named, the same command goes on with it, and so does Kea by itself. A computer that was off deletes its part when it is back, also notes that it never sent, and brings nothing back. Only text in an editor that is not saved holds a project back on another computer, and a notification names the file. For what a local project started there, an older Kea or a limit in `[allow]` holds it back too, and the person hears once what to do.
7. **The account keeps the ID of a removed project,** and nothing else of it. That is how a computer that was off knows it. For a local project, the state of its own computer keeps its number (`removed` in `state.json`), and no project gets that number again. So what it started on a computer that was off goes when that one is back.

## What it costs

- The Worker in the account must be the new one: run `kea cloud login` once. Until then, a remote project can be neither archived nor removed, and nothing is half done.
- A Kea from before this, on another computer, does not know "removed". It lets the project go as one that left the account, and keeps its folder and conversations there. So update all computers first.
- A project that was made local before is not in the account any more, so its old repository there stays: see "Not built" in record 20.
- When a project has the home folder as one of its folders, the small folders in it count as code and stay.

**References:** The state of its own for the way out, on disk before the first step, is adapted from how Kea ends a pane.
