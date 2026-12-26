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

## Who shows the file

From the file of `selection_changed`, Claude Code draws `[⧉ In cart.rs]` inside its input. Oladayo, 26 December 2026: "one feedback check how the old kea app does this, it didnt put it in the input box". So Kea has a plugin for Claude Code, which `kea guide claude` writes. It draws the file on the line above the input. `Label` in `crates/kea-claude/src/label.rs` has the two states:

| Who shows it | When | What Claude Code hears without a selection |
| --- | --- | --- |
| `Claude` | At the start, and as soon as the plugin does not ask | The file |
| `Plugin` | While the plugin asks with `kea claude sees --known <its label>`, and 2 seconds after | No file |

- **The question is the state.** It waits until there is another label, a minute at most. The plugin asks first when Claude Code really draws the place above the input. When the plugin, Claude Code, or the place at the start is not there, nobody asks, and Claude Code has its own label. No message says "off", so none can get lost.
- **The plugin shows only what the link tells.** It shows nothing when the link is off, when this Claude Code is not connected, or for a file of another project.
- **One line for the model with each prompt:** the file, and the selected lines or the line of the cursor. Without it, the model would not hear of the file any more. A selection it hears from Claude Code only once. The plugin asks Claude Code before (`$.tool.check` for `Read`), and says nothing of a file that a `Read` deny rule keeps back.
- **A selection still goes out in full,** and Claude Code draws `[⧉ 3 lines selected]` into the input. Only an empty selection would take that away. Then the plugin would have to send the text itself, and a plugin that fails would lose it. So it stays.

What is documented (read on 26 December 2026, with the types of Claude Code 2.1.356): modules of a plugin (called mods), the place `BesidePrompt` from 2.1.331 on, only in the fullscreen layout, `prompt.submit`, and `CLAUDE_CODE_PLUGIN_DIRS`. Nothing promises that they stay as they are. That an empty file takes Claude Code's label away is in no documentation.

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

## Pi

Pi loads an extension, a TypeScript file, in its own process. So its link is only `crates/kea/pi-extension/kea.ts`, with no port and nothing in the server: `kea events` says when to look, and `kea editor show` and `kea editor diagnostics` say what is there. Its documentation (Pi 1.10.0) names all that it uses: `setWidget`, `before_agent_start`, `tool_result`, and the list `extensions` in its settings.

**The label and the sentence for the model are written twice, for Claude Code and for Pi,** about 10 lines: a command for them in the core would be more than they are.

Pi has no rules for files that must not go to a model, and Kea adds none. The label shows before Enter what goes along.

A message that the person types while Pi works fires no `before_agent_start`. A line put into Pi's queue before it (tried with `input` and `sendMessage`) gets an answer of its own, because Pi hands over one queued message at a time. So such a message brings nothing along.

## Looked at and not taken

- **A port for each pane,** as in Kea v1: more ports and files, and nothing gained, because Claude Code says its process ID.
- **A plugin of Kea (milestone E) in place of the link:** it would need a port and a file in the folder of another program. The plugin of Claude Code above is another thing: it only draws, and adds one line.
- **Only the hooks of Claude Code:** they can add text to a message, but they cannot tell Claude what an edit broke within the edit.

## What it costs

- 17 more crates in the server, for the WebSocket. The worker gets none.
- 40 open files that the server keeps back. On a Mac, with 256 files for a process, 184 clients have a place instead of 224.
- One waiting `kea` for each Claude Code with the plugin, and a new one at each change of the label. It has one connection to the server.
- It follows a program that can change. When Claude Code changes its way in, the link stops, and the commands go on.
