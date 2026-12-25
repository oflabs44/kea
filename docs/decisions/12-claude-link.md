# 12. A link for each agent only translates

Status: decision by Oladayo on 25 December 2026. To the proposal of live links for Claude Code and for Pi they said: "okay to 2 but then it means we would have an integration for claude and another one for pi".

## Question

Every agent can ask Kea what the person sees (`kea editor show`). Claude Code and Pi can also get it live, without asking, but each in its own way. How do two integrations not become two editors for agents?

## Decision

**What differs for each agent is only the way in. If a part of the Claude link would have to be written again for Pi, it belongs in the core.** So the link translates and decides nothing. The mention of the selection moved into the core for this reason, and so did "which pane is this process in".

## What Claude Code asks for

Seen with Claude Code 2.1.356 on Linux, without a sign-in, with a made-up API and editor. Its documentation names the lock file, its rights, the token, and the address. `CLAUDE_CODE_SSE_PORT` is in no documentation, so a new version can change it.

- It reads the port from `CLAUDE_CODE_SSE_PORT`, and the token from `~/.claude/ide/<port>.lock`. Then it speaks MCP over a WebSocket, and says its process ID. So one port is enough for all panes.
- It uses `selection_changed`, and `getDiagnostics` around each of its edits. The model gets `getDiagnostics` and no other tool that Kea could give. So the link has only this one. `openFile`, `getOpenEditors`, and `getCurrentSelection`, which Kea v1 had, reach no model any more. Claude opens a file with `kea edit`.
- It hears notices only after the answer to `tools/list`, the last request when it connects. So Kea says again then what the person sees.
- After a lost connection it tries for about 20 seconds, on the same port, and reads the lock file again. So the server keeps its port over a restart, and takes a new token.

## The port

| Risk | What closes it |
| --- | --- |
| Another machine | The port is only on 127.0.0.1 |
| A web page in the browser of the person | Each request with an `Origin` is refused, and each with another `Host` than `127.0.0.1:<port>`. A page also has no token |
| Another user of the machine | A random token of 256 bits, new for each start, checked in constant time before anything else. The lock file is 0600 in a folder that is 0700. A folder that others can write to is refused |
| Too much | 8 connections at the door for 5 seconds, 32 inside, 64 KiB for a message, 8 questions at once, and a silent one is closed |
| A Claude in another project | It hears only of the editors of the project of its pane. One that Kea finds in no pane hears of none |
| A program that got in | It can read the selection and the diagnostics. It can run nothing, write nothing, and read no variables |
| A lock file that leads nowhere | It goes when the server stops. After a crash, the next server removes it, also when the link is off. Only files with Kea's own mark |

A program that runs as the person can read the lock file, and then the selection. It can also run `kea editor show`, so this gives it nothing new.

## Looked at and not taken

- **A port for each pane,** as in Kea v1: more ports and files, and nothing gained, because Claude Code says its process ID.
- **A plugin of Kea:** the plugins come in milestone E, and one would need a port and a file in the folder of another program.
- **Only the hooks of Claude Code:** they can add text to a message, but they cannot tell Claude what an edit broke within the edit.

## What it costs

- 17 more crates in the server, for the WebSocket. The worker gets none.
- 40 open files that the server keeps back. On a Mac, with 256 files for a process, 184 clients have a place instead of 224.
- It follows a program that can change. When Claude Code changes its way in, the link stops, and the commands go on.
