# Kea: architecture

Status: agreed with Oladayo on 2026-12-23, before any code. Parts marked **(to prove)** depend on a trial in milestone A.
When a decision changes, change this file in the same commit and add a short record in `docs/decisions/`.

## 1. What Kea is

Kea is an agentic developer environment. You and your agents work in the same place, with the same tools.

- **The server is the real thing.** It keeps your work running. The window is one of its clients.
- **Kea gives the place and the tools. The agent brings the brain.** Kea is not an agent harness.
- **Everything a person can do, an agent can do**, through the same commands.
- **It does not matter which agent you run.** Claude Code, Pi, Codex, and a plain shell are equal.
- **It does not matter where the work runs.** A session on another machine feels like a local one.
- **It does not look like a terminal emulator.** The editor is Neovim, drawn natively.

### What Kea never does

Kea never calls a model, writes a prompt, stores a conversation, plans work, or decides which agent does what.
Pull requests, diffs, task lists, inboxes, and orchestration are plugins, or they stay outside.

**The test for each new core feature:** does it work the same for a plain shell, Claude Code, and Codex? If not, it is a plugin.

## 2. The model

| Word | What it is |
| --- | --- |
| **Machine** | A computer that runs a Kea server. |
| **Project** | A piece of work with a name. It has any number of folders, also none. It is not a folder. |
| **Tab** | One layout of panes in a project. |
| **Pane** | A space on the screen that runs one app. It can be hidden and still exist. |
| **App** | What runs in a pane: the terminal, the editor, or a view from a plugin. |
| **Command** | A named action with typed arguments. Every action is one. |
| **Client** | Something connected to a server: the Kea app, the `kea` command line, another server. |
| **Plugin** | Adds commands, background work, and views. |

There is no "session", "item", or "mode" in the model. We looked at each and removed it.

```text
Machine: pc
└─ Project: new checkout
   ├─ Folders: shop-api, shop-web, payments
   ├─ Tab: work
   │  ├─ Pane: terminal, Claude, no repository   (the user's orchestrator)
   │  ├─ Pane: terminal, Pi, in shop-web
   │  └─ Pane: editor, in shop-api
   └─ Hidden panes
      └─ Pane: terminal, dev server, in shop-api
```

### Rules

- **The folder belongs to the pane.** A new pane takes the folder of the pane it was opened from, unless the caller gives one.
- The project's folder list only helps the file picker, search, and similar tools.
- `kea .` opens a project with that one folder. More folders can be added later.
- A project lives on one machine. Its agents can still reach agents on another machine (section 9).
- **An agent is a program in a terminal**, not a kind of pane. An orchestrator is an agent like the others.
- **Closing a pane:** a pane whose program is only an idle shell ends. A pane with running work is hidden, and its program goes on. Ending it is a separate command. The app always shows how many hidden panes a project has.

## 3. The processes

```text
 CLIENTS          Kea app (Rune)      kea command line      another server
                        └──────────────────┼──────────────────────┘
                          one protocol: commands, state, events, streams
                             (local socket, or SSH to another machine)
                                           │
 SERVER                        Kea server (one per user and machine)
                               projects, tabs, layout, commands, access
                                    │                      │
 BEHIND IT          worker, one per project          plugin host
                    holds the running programs       plugins' background work
```

| Process | Owns | Must survive |
| --- | --- | --- |
| **Worker** | The pseudo-terminals, their screen state, and the Neovim processes of one project | A crash, restart, or update of everything else |
| **Server** | Projects, tabs, layout, hidden panes, the command registry, events, access, connections | The app closing |
| **Plugin host** | The background part of each plugin | Nothing: it can restart at any time |
| **App** | Drawing, input, the leader and its hints, theme, fonts, clipboard | Nothing |

### The worker is small on purpose

A running shell or Claude Code ends when the owner of its terminal ends. It cannot be moved to a new process. So:

- The worker holds programs and their screen state, and nothing else. It knows no commands, layout, plugins, or agents.
- A change to the worker is expensive: a new version reaches a project only when its programs have ended. Avoid it.
- The worker keeps a Neovim process alive, but does not read its messages. Neovim listens on a socket of its own, and the server attaches to that.
- The server starts workers so that they are not in its own process group or service group. On Linux, a systemd service ends its whole control group by default, so the unit or the worker's start must prevent that. launchd on macOS needs the same check.
- At start, the server reads its saved state, finds the running workers, and reconnects. It handles a worker with no saved project and a project with no worker.

Pi Roam also has one process per conversation, but its server stops the workers when it closes, because they can start again from a store. A terminal cannot, so Kea's workers outlive the server.

### Two programs

- **`kea`**: the command line, the server, and the worker in one binary. It has no Rune in it, so it runs on a machine without a screen.
- **The Kea app**: the Rune window.

## 4. The code

One Cargo workspace, in Rust.

| Crate | Role | May depend on |
| --- | --- | --- |
| `kea-protocol` | Messages, framing, versions, names of states | nothing in Kea |
| `kea-term` | Terminal state on libghostty-vt, status and resume reports | nothing in Kea |
| `kea-worker` | The worker | protocol, term |
| `kea-nvim` | Talks to Neovim, reads its screen events | protocol |
| `kea-server` | The server and the command registry | protocol, nvim |
| `kea-client` | Connects, reconnects, keeps a copy of the state | protocol |
| `kea` | The binary: command line, `serve`, `worker` | server, worker, client |
| `kea-app` | The window, on Rune | protocol, client, term, nvim |

**Only `kea-app` may depend on Rune.** A check in the build enforces it.

Why Rust and not Go: the terminal, Neovim, and server code of `kea-v1` is Rust, the app and the server share one protocol definition and one terminal engine, and that engine is a native library, which takes away most of Go's easy cross-building. The protocol itself must not depend on Rust, so that another client stays possible.

## 5. The protocol

One protocol for the app, the command line, agents, and other servers. There is no private route for the app.

**Connection.** Local: a Unix socket that only the user's account can open. Remote: `ssh <host> kea connect`, which joins its input and output to that socket. There is no open port and no login system of our own.

**Framing.** A length, a kind, and the content: a JSON message, or raw bytes of a stream. This comes from `kea-v1` (`crates/serve/src/protocol.rs`).

**Channels.** One connection carries many streams. Each stream has its own flow control, so one noisy terminal cannot block the others or the commands.

| Part | What it does |
| --- | --- |
| `hello` | Versions, who is calling, what each side can do |
| `commands.list`, `.describe`, `.call` | Every action |
| `state.get` | The whole state, with a revision number |
| `events.subscribe` | Changes after a revision |
| `stream.attach` | The content of a pane: terminal bytes, or Neovim's screen events |

**Reconnecting is normal.** After sleep or lost Wi-Fi, a client says the last revision it saw. It gets the changes since then, or the whole state again. A terminal comes back as its full state, then live output.

**Versions differ in daily use.** The Mac app can be newer than the PC's server.
- Both sides ignore fields they do not know. A new optional field needs no new version.
- Any other change raises the version, and the old one stays supported and tested with saved messages.
- The app says clearly when a server is too old, and never ends its work to update it.

**What crosses the network for a terminal** is the program's output, and the app has its own terminal state to draw from. The worker keeps a second one, which answers the program and serves a client that comes later.

**Size with several clients:** a pane has one size, set by the client that used it last.

## 6. Commands: how agents get everything

- One registry holds every command: a stable name, typed arguments, a description, and a result.
- Keys, clicks, menus, the command line, agents, and plugins all call it.
- **A feature without a command is not finished.** The main tests drive Kea only through commands.
- Every state that a person can see, an agent can read.
- `kea skill` prints a guide made from the registry, so it always matches the version. `kea-v1` already does this.
- MCP can come later, as a thin layer over the same commands.

### The command line

`kea-v1` had `kea ctl`. The new one has no `ctl`.

| Command | What it does |
| --- | --- |
| `kea` | Opens the app |
| `kea .`, `kea src/main.rs` | Opens a folder or a file |
| `kea split -- claude` | A new pane with a program |
| `kea agents --on pc` | The agents on another machine |
| `kea send <pane> <text>` | A message to a pane |
| `kea serve` | Runs the server |
| `kea pr list` | A plugin's command, under the plugin's name |

A known command wins over a file with that name. `kea ./split` opens the file. Every command has `--json`.

### The one exception

**Only a person grants access:** a plugin's permissions, and what another machine may do. The app asks, and only the app can answer.

This is a guard against mistakes, not a wall. An agent runs under your account, so a hostile program could go around it. Do not describe it as more than that. Real separation needs a different account or a sandbox, which is out of scope.

## 7. Apps in a pane

An app in a pane has a small contract: it has a title, it gets a size, focus, and input, and it can answer one question.

### The leader, without modes

Kea is not modal. Apps can be. The leader works in two ways:

1. **A key combination that works everywhere**, also inside Claude Code. After the choice, you are where you were.
2. **The plain leader key** (Space by default), when the app in the pane is not taking text.

The question is: **"Are you taking text now?"**

| In the pane | Answer |
| --- | --- |
| Neovim in insert, command line, or terminal mode, or waiting for the rest of a key sequence | yes |
| Neovim in normal or visual mode | no |
| A plugin's view | no, except in a text field |
| A program in a terminal | always yes |

An app that says nothing counts as "yes". So a terminal always behaves like a terminal, and nobody has to press `i`.

- The leader and its hints run in the app, not on the server, so they are instant, also with a remote project.
- **One shared leader:** Kea's keys come first. What Kea does not know goes to Neovim's own mappings. The hints show both in one list, and Kea reports a clash.
- Views share defaults for moving, searching, and closing. A plugin does not have to use them.
- Scrolling back and copying in a terminal is a reading view, opened by the leader and closed by `Esc` or `q`.

In code this is one explicit type, not a set of booleans.

### Terminal

Native Rust, on libghostty-vt. It works like any good terminal. Kea sets its colours from the theme and says if the theme is light or dark. A program can still choose its own colours.

### Editor

Neovim runs in the background, and Kea draws its text, cursor, command line, messages, and menus. It never shows a terminal grid look.

- **One Neovim per folder**, started when a file there is first opened. Each has its own language servers and working folder. Registers and undo are not shared between them.
- **Kea owns the layout, not Neovim.** One editor pane shows one Neovim window. **(to prove)** The first idea is Neovim's external windows (`ext_multigrid` with `nvim_open_win({external = true})`), or resizing each window's grid on its own.
- `:split`, `:vsplit`, `:q`, `:only`, and the `Ctrl+W` keys become Kea's commands through a bridge. In `kea-v1`, Neovim's layout was the pane tree, so this part is new.

### Views from plugins

See section 8. A view can be in one of three places. The plugin can suggest one, and the person or agent decides.

1. A pane.
2. A floating pane, for a quick look.
3. A small status entry in the sidebar or the status bar.

## 8. Plugins

The core stays small because everything else is a plugin. You describe what you want, an agent writes it, and it is there without a restart.

A plugin is a folder with a manifest and TypeScript. It has any mix of:

| Part | Runs | For |
| --- | --- | --- |
| **Commands** | plugin host, on the server's machine | You and your agents |
| **Background work** | plugin host | Watching something, also with no window open |
| **Views** | the app, in a sandboxed script engine | Showing it |

- **A view is optional.** A plugin that only agents use has none.
- **A view has no powers.** It shows the plugin's state and calls its commands. So an agent can always do what the view can do.
- The server sends the view's code to the app. This is how a plugin on the PC shows its view on the Mac.
- **Views are described, not drawn:** rows, text, lists, buttons, fields. Kea draws them natively. Kea offers its code view, diff view, and terminal as ready parts.
- The first choice for the view engine is **`rune-psychoscript`**, which is in the Rune version that `kea-v1` uses. It is sandboxed, has time and memory limits, keeps the old version when a new one fails, and can hand state over at a reload. **(to prove)**
- The runtime of the plugin host (Bun, or the same script engine without a window) is **(to prove)**. Bun gives packages and the network. The script engine gives a real sandbox.

**Loading.** Kea watches the plugin folders. It checks a changed plugin, loads it beside the old one, and swaps. If it fails, the last good version stays, and the error is readable by a command, so the agent that wrote it can fix it.

**Safety.**
- Plugins never run in a worker or in the server's process.
- The manifest says what it needs: network, files, running programs, control of panes. Each is off until the person allows it. A new version that asks for more, asks again.

**The rule for Kea itself:** build with the same plugin interface whatever can be built with it. Only the terminal and the editor are native, for speed.

The Claude Code integration of `kea-v1` (its IDE server and its hooks) becomes a plugin. Without it, Claude still runs, with fewer extras.

## 9. Several machines

- The app connects to several servers at the same time. The sidebar shows each machine with its projects.
- Files, Neovim, terminals, agents, and plugins are on the project's machine.
- **The app never opens a project's file directly.** It asks the server. Every path belongs to a machine.
- Clipboard, links, and notifications work on the machine you sit at. A port on the server's machine can be opened in the local browser.
- If you close the Mac, the PC goes on.
- One server belongs to one person. Several people on one server is out of scope.

**Typing delay (to prove).** The leader and hints are local. Text goes to the server and back. Milestone A measures this and sets a limit. If it is too slow on a bad network, showing typed text before the answer comes is a later step, for terminals first.

### Servers that talk to each other

- A server can be a client of another server, with the same protocol. `kea agents --on pc` works from an agent on the Mac.
- Each server is the only owner of its projects. Nothing is merged or copied.
- **The core sends a message to a pane and says if it arrived.** An inbox is a plugin.

| Level | Allows |
| --- | --- |
| **See and message** (default) | Names, status, messages |
| **Read** | The screen of a pane |
| **Control** | Typing, starting, and ending |

These levels are for agents and other servers, not for the person in the app. A normal SSH key gives a full shell, which would make the levels meaningless. So a server uses its own key, limited on the other side to `kea connect` with its name.

One machine is for work and one is personal. The default level must never copy files, screen content, or clipboard between them.

## 10. Status and resume

Both use open formats, so any program can take part, and Kea does not need to know which agent it is.

- **Program Status Protocol (OSC 7501):** idle, working, blocked (permission, question, sign-in), done, error. Claude Code and Pi already report it on Oladayo's machines through hooks.
- **Program Resume Protocol (OSC 7577):** how to start the program again after a reboot. Kea starts a program again only when the person trusts it.

`kea-v1` has code for both.

After a reboot, projects, tabs, layout, and folders come back from the saved state. Programs come back only through resume.

## 11. Settings and themes

Nothing is hardcoded. Kea has defaults, and the settings override them. The file applies when it is saved. A bad file keeps the last good settings, and the error names the line.

```toml
theme = "paper"

[keys]
leader = "space"
leader_anywhere = "ctrl+space"

[keys.leader_map]
"p r" = "pr.open"
"s r" = "pane.split direction=right"

[keys.shortcuts]
"cmd+t" = "tab.new"

[plugins.pr]
check_every = "2m"
```

- Any key can run any command. A plugin can suggest keys. The person's keys win.
- `ctrl+space` is only a first idea for the default. It can clash with macOS input switching and with completion in Neovim. Check it in milestone C.
- **A theme gives colours to roles**, such as text, muted, danger, or added line. Apps and plugins ask for a role, never for a colour. A theme is a file.
- The editor's code colours come from the theme, by the meaning of each highlight, or stay Neovim's own.

| Group | Lives on | Has |
| --- | --- | --- |
| **Yours** | The machine you sit at | Theme, fonts, keys |
| **The server's** | Each machine | Shell, Neovim, plugins and their settings |

Agents can change settings with a command. They cannot grant access.

## 12. Rules for the code

- States are one explicit type with every transition in one place. No combinations of booleans.
- Check input at the edges: the socket, settings files, manifests, plugin messages.
- Nothing in the server waits on a slow client, program, or plugin.
- Look first at how others did it (`docs/references.md`), then build.

## 13. Not now

Several people on one server, Windows, a web or phone client, MCP, a plugin store, typing prediction, one project across machines.
