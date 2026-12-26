# 13. What a plugin may run, and how it loads

Decided by Oladayo on 26 December 2026, from two trials and the plan of milestone E. It changes parts of [record 1](1-plugin-view-and-host.md). [Record 14](14-no-question-for-plugins.md) took away the question to the person in point 1.

## Decision

1. **A program with the person's login, such as `gh`: whole command lines, not the program.** The manifest has the line, such as `gh pr list --repo {repo} --json number,title`. The person sees it and says yes. Kea runs it outside the sandbox, and the plugin only fills in the words in `{ }`. Each of them is one argument, is not empty, and does not begin with `-`. A changed line asks again.
2. **No other programs, also not inside the sandbox.** They find no login there, so they help little.
3. **A plugin loads by a command, `kea plugin load`,** which gives the error back at once. Kea does not watch the folders. That can come later, if somebody misses it.
4. **Only a plugin that somebody added runs.** Kea never looks for plugins in a project, so a cloned project starts none.
5. **The pull request watcher alone is the proof,** written by an agent inside Kea. The link for Claude Code is in the core since [record 12](12-claude-link.md).

## Why whole lines

A plugin in the sandbox asked a small server for programs, with a stand-in for `gh` and a made-up login:

| It asks for | The whole program allowed | The first words allowed | Whole lines allowed |
| --- | --- | --- | --- |
| `gh pr list --repo o/r --json number,title` | works | works | works |
| `gh auth token` | prints the token | refused | refused |
| `gh alias set --shell x '...'`, then `gh x` | runs any program | refused | refused |
| `git grep -O<program>`, with `git grep` allowed | runs any program | runs any program | refused |

## What it costs

- Each other form of a command is a line of its own.
- A line does what it does: with `gh pr merge {number}`, a plugin can merge. It sees all that comes back, also of private repositories.
- A child that starts a session of its own lived on after the time limit in the trial.
