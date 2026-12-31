# Kea: architecture

Status: agreed with Oladayo on 2026-12-23, before any code. The four trials of milestone A settled the parts that were open then. Their results were accepted with the pull request that added the four records, `docs/decisions/1` to `4`.
When a decision changes, change this file in the same commit and add a short record in `docs/decisions/`.

## 1. What Kea is

Kea is an agentic developer environment. You and your agents work in the same place, with the same tools.

- **The server is the real thing.** It keeps your work running. The window is one of its clients.
- **Kea gives the place and the tools. The agent brings the brain.** Kea is not an agent harness.
- **Everything a person can do, an agent can do**, through the same commands.
- **It does not matter which agent you run.** Claude Code, Pi, Codex, and a plain shell are equal.
- **It does not matter where the work runs.** A pane on another machine feels like one on this machine.
- **It does not look like a terminal emulator.** The editor is Neovim, drawn natively.

### What Kea never does

Kea never calls a model, plans work, or decides which agent does what. It writes to an agent only to hand over a message. A conversation belongs to its project, so Kea keeps it there ([section 2](#conversations)).
Pull requests, diffs, task lists, and orchestration are plugins, or they stay outside.

**The test for each new core feature:** does it work the same for a plain shell, Claude Code, and Codex? If not, it is a plugin.

## 2. The model

Each word has one meaning here.

| Word | What it is |
| --- | --- |
| **Machine** | One of your computers, with Kea on it. "Computer" is the same thing: the commands say `machine`. |
| **Server** | The Kea on a machine, one for each. It runs things: agents, terminals, editors. Servers talk to each other directly. |
| **Client** | A window. It shows all servers that it can reach, and holds nothing of its own. Two clients on one project change nothing. The `kea` command line, and a server that asks another one, connect in the same way, so the protocol calls them clients too. |
| **Account** | Your own Cloudflare account. It keeps things, and runs no agents. |
| **Project** | A piece of work with a name. It keeps README, notes, tasks, and conversations. It is remote or local, and everything of it is in that one place. It is not a folder, and it can have any number of folders with code, also none. A new one also has a small folder with a README for its goal, decisions, and notes. |
| **Remote** | Only said of a project: it is in the account. Its agents can run on different servers. |
| **Local** | Only said of a project: it is completely on one server, with all its agents. Agents on two servers need a remote project. |
| **Conversation** | What you and an agent said, and what the agent read and did. It belongs to the project, and not to the agent or its machine. It is active on exactly one server at a time. |
| **Agent** | A program in a terminal that works for a project. It runs on one server. |
| **Code** | It is in Git, with a clone on each machine that needs it. It is not part of the project. |
| **Tab** | One layout of panes in a project. One of its panes has the focus: it gets what a person types. |
| **Pane** | A space on the screen that runs one app, or is empty until somebody starts something in it. It can be hidden and still exist. It can have a name, which no other pane of its project has. |
| **App** | What runs in a pane: the terminal, the editor, or a view from a plugin. |
| **Command** | A named action with typed arguments. Every action is one. |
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

### What lives where

Agreed with Oladayo on 29 December 2026 ([decision 20](decisions/20-project-owns-conversations.md)). "shop" is remote, and "garden" is local, on the PC:

```text
 ACCOUNT                 shop: README, notes, tasks, conversations*
 keeps things                  the list of what is active where*
                                   │
                       ┌───────────┴────────────┐
 SERVERS               PC ─────── directly ──── Mac
 run things            agents of shop           agents of shop
                       a clone of its code      a clone of its code
                       garden: README, notes,
                       tasks, conversations,
                       all its agents
                       └───────────┬────────────┘
 CLIENT                         a window
 holds nothing                  shows both                * not built
```

| | A remote project | A local project |
| --- | --- | --- |
| **The project keeps it** | | |
| Goal (in the README) and notes | The account, as a Git repository. Each server that joined it has a clone | Its server, in the small folder |
| Tasks and their threads | The account. Each server that joined it has a copy | Its server |
| Conversations, in two forms | The account, in R2. **Not built:** today each server has those of its own agents | Its server, in Kea's own folder |
| Code that is not pushed. **Not built** | The account, with the conversation: the newest state, at most 50 MB | Nowhere else. It is packed only at a transfer |
| Which conversation is active on which server. **Not built** | The account. This list is the lock | Always its server |
| **It runs on a server** | | |
| Agents, terminals, editors | The server of the pane. They can be on different servers | Its server, all of them |
| Tabs, panes, and the list of folders | The server that has them | Its server |
| Messages between agents | The server of the pane that gets it. For a machine that is off: the account, until it arrives | Its server |
| Code, in Git | A clone on each machine that needs it | A clone on its server |

### Conversations

**Decided, and partly built.** Kea saves each conversation of Claude Code [on the machine where it ran](protocol.md#saved-conversations). It does not go to the account yet. `kea conversation list shop` shows them, `show` prints one in [the common form](protocol.md#conversations), and `open` opens one again, also when Claude Code deleted its own file.

- **Kea saves a conversation after each finished turn, in two forms.** The common form is the same for Claude Code, Codex, and Pi: for people, clients, and other agents. The agent's own file is for the same agent, which goes on from it with its whole memory. Without internet, it is sent later.
- **It is active on exactly one server at a time.**
- **Code that is not pushed goes with it,** for a remote project: only the newest state, at most 50 MB. If it is more, Kea says "push first", and saves the conversation all the same. Ignored files stay behind. Kea never pushes to GitHub by itself.
- **Transfer** makes a conversation, or all of a project, active on another server. An agent finishes its turn first. For a remote project, the new server pulls the last saved state: the old one may be off, and does not go on with it when it comes back. A local project goes as a whole, directly, and both servers must be on.
- **Remote to local:** all agents are transferred to that server. Then Kea fetches everything, checks it, and deletes it in the account, after one line that says so.
- **Each machine that joined the account can read all remote projects.** It fetches a conversation only when you open it there.

### Rules

- **A pane can be empty and be filled later.** A split or a new tab in the window makes an empty pane, which asks what goes in it. Every client sees it, it stays over a restart, and only a close ends it. An agent makes one with `--app empty`. `kea pane start` starts a program in it, and also in a pane whose program ended. An agent that a person opens from the list, or that a new project starts, goes on as their shell when it ends. [Decision 7](decisions/7-empty-pane.md) has the reasons.
- **The folder belongs to the pane.** A new pane takes the folder of the pane it was opened from, unless the caller gives one.
- The project's folder list only helps the file picker, search, and similar tools.
- `kea .` opens a project with that one folder. More folders can be added later.
- **A new project gets a small folder** for what is not code: `~/kea/<name>/README.md`, with the headings Goal, Decisions, and Notes. `project_folder` in the settings of its machine says where. Kea never changes a folder that is there: the next one gets a number. It stays when the project is renamed or archived, and goes when it is removed. It is not in the folder list, so the file picker and the search do not look in it. The README is the only place of the goal, so a person or an agent changes it there. A project that was made of a folder, or before this, has none until `kea project notes <project>`.
- **A project is remote, in the person's Cloudflare account, unless they make it local** ([decision 19](decisions/19-local-or-in-cloudflare.md)). In the account, its small folder is a Git repository, and a normal clone on each computer. Kea keeps them the same.
- **An archived project is put away, and nothing of it is deleted:** its notes, folders, tasks with threads, conversations, and its place in the sidebar stay. Nothing runs in it: its panes end first, on each computer, and text that is not saved holds it back there until somebody saves it. The sidebar, the Board, and the lists leave it out. Whatever would begin something in it is refused, and says how to bring it back. That is a state of the project: in the account for a remote one, on its server for a local one. So a computer that was off does its part when it is back.
- **A removed project is gone with all its data** ([decision 22](decisions/22-archive-and-remove.md)): its tasks with threads, its small folder with every file in it, its saved conversations, and all of it in the account, on every computer. The folders that were added to it, their repositories, and the own files of the agents always stay. A small folder that is a repository which Kea did not make stays too. The question says how many files in the small folder are not Markdown, because code can be among them. Nobody does it by accident: the command needs `--delete-all-data`, and the window asks. A computer that was off deletes its part when it is back, and brings nothing back.
- **A local project is completely on one machine:** its name, folders, tabs, tasks, and all its agents. Kea of today does not hold to this yet: what such a project starts on another machine gets a [place for guests](#servers-that-talk-to-each-other) there. That goes.
- **An agent is a program in a terminal**, not a kind of pane. An orchestrator is an agent like the others.
- **A project has at most one orchestrator on each computer. Normally that is one in all** ([decision 23](decisions/23-one-orchestrator-on-each-computer.md)). It is the pane whose agent leads the work. Each server keeps its own, in a field of the project, and two of them are equal. `kea pane orchestrator 7` says it, for a person and for an agent, and who types to an agent changes nothing (Oladayo, 27 December 2026: "i really think we should "mark" the orcheestrator agents"). The pane has the role, and not the program in it: it stays after a restart, when its agent ends and starts again there, and when its agent opens another conversation. It goes with the pane.
- **A helper is a pane that got a task from another agent.** The tasks say it, so it is stored nowhere else. One function gives the role of a pane: `AgentRole::of` in `kea-protocol`. [What an agent hears of it](agents.md#who-leads-the-work).
- **Closing a pane:** a pane whose program is only an idle shell ends. A shell is idle when it was started to be typed into, waits at its prompt, and has no background jobs. A shell that does not edit its line, such as `dash`, does not show that it waits, so its pane is always hidden. A pane with running work is hidden, and its program goes on. Ending it is a separate command. An editor counts as running work while it has text that is not saved, and ending it is then refused. The app always shows how many hidden panes a project has.

## 3. The processes

```text
 CLIENTS          Kea app (Rune)      kea command line      another server
                        └──────────────────┼──────────────────────┘
                          one protocol: commands, state, events, streams
                             (a socket here, or SSH to another machine)
                                           │
 SERVER                        Kea server (one per user and machine)
                               projects, tabs, layout, commands, access
                                    │                      │
 BEHIND IT          worker, one per project          plugin host, one per plugin
                    holds the running programs       the plugin's background work
```

| Process | Owns | Must survive |
| --- | --- | --- |
| **Worker** | The pseudo-terminals, their recent raw output, and the Neovim processes of one project | A crash, restart, or update of everything else |
| **Server** | Its local projects and its copy of the remote ones, tabs, layout, hidden panes, the screen state of each terminal, the command registry, events, access, connections | The app closing |
| **Plugin host**, one Node process per plugin, in a sandbox | The background part of that plugin | Nothing: it can restart at any time |
| **App** | Drawing, input, the leader and its hints, theme, fonts, clipboard | Nothing |
| **View program**, one per pane with a view, started by the app | The code of one view and what it remembers | Nothing: it can end at any time |

### The worker is small on purpose

A running shell or Claude Code ends when the owner of its terminal ends. So:

- The worker holds programs, their raw output up to a limit with each size, and a saved picture of each terminal, which the server gives it now and then so that old output can be dropped. It never reads what is in them. It has no terminal engine, and knows no commands, layout, plugins, or agents.
- The server builds the screen from them and answers the programs. So a crash of the terminal engine costs a server restart, not the running programs. After such a crash, the server must be able to skip the terminal that caused it, or it would crash again on the same output. While no server runs, a program that asks its terminal a question gets no answer. The server does not answer a question older than 1 second, because a late answer can land in a shell as typed text.
- A change to the worker is a risk. A running worker can replace itself with a new binary (`exec`) and keep its programs. The new binary first rehearses with the real state, and a copy of the old worker goes on if the new one does not take over (the way back). A crash after that ends the programs. So change the worker rarely.
- **Two things must be in the first worker, because they cannot be added later:** the rehearsal and the way back, which the old worker does, and the exit code "unknown" in the protocol, for a program that ended during a way back.
- The worker starts Neovim without a terminal and keeps it alive, but does not read its messages. Neovim listens on a socket of its own, in the worker's folder that only the user can open, and the server attaches to that. Its setup waits until the server is there, for 10 seconds at most, because a setup can ask about the window.
- On Linux, the server starts each worker as a transient systemd user service of its own. On macOS, a launchd job that runs once starts each worker, in a session of its own, and ends. The reason: macOS can end every process that an app ever started when that app is quit, and a new session (`setsid`) does not leave this group. A job of launchd gets a group of its own. Either way, a worker gets no environment and no open file of the server, except a file for its errors.
- Apple's manual advises against a job that starts another process and ends, so a new macOS can break this. [Decision 4](decisions/4-workers-outlive-server.md#macos-the-group-of-an-app) has the evidence, and how to see the group.
- A `kea serve` that somebody runs by hand is in the group of its terminal app, and can end when that app is quit. Its workers are not in that group.
- On Linux, the user's services must be allowed to run after logout (lingering). Kea checks this and tells the user. It does not change it. Without a systemd user manager, or on a Mac where the user is not logged in at the screen, a worker starts as a child of the server in a session of its own. `kea server show` says which way is used.
- At start, the server reads its saved state, finds the running workers, and reconnects. It handles a worker with no saved project and a project with no worker, and never ends a worker by itself. A lock on the folder with Kea's state (one for each profile, such as `main`) allows one server. The profile is the one of `--profile`, else of `KEA_PROFILE`, else `main`, or `dev` in a debug build. The folder is `~/.local/state/kea-<profile>` on Linux and macOS (or in `$XDG_STATE_HOME`), and the server's socket is in it. The server opens before all workers have answered. The folder also has `machine`, which says which Kea this is, and `w/<worker>/`, one folder for each worker, and `bin/kea`, a link to the `kea` of the server for the programs in its panes. Each server sets it at its start, so a pane from before an update finds the new one. `machine` is apart from the saved state, so when that is lost, the running workers still belong to this server. `screen-at-work` says on which screen the server works at this moment.

**What the screens cost.** The server has one for each terminal: about 2 MB when it is empty, 7 MB with 10,000 plain rows of 80 columns, and about 16 MB at most for the rows before the screen. There is no limit for all of them together. They take turns on one thread, and a program whose output costs far more than normal [loses some of it on its screen](protocol.md#output-that-costs-too-much), so that it stops no other.

**A crash of the terminal engine** ends the server, and the next one would read the same output and crash again. So the server writes on disk which terminal it works on, and the next one counts a crash for that terminal: first it reads everything again, then it skips the old output, and at the third time, each within 10 minutes of the one before, it switches only that screen off. The program goes on. `kea pane reset` starts an empty screen. A call that never ends becomes a crash too. [The protocol](protocol.md#when-the-terminal-engine-crashes) has the steps.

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
| `kea-worker` | The worker | protocol |
| `kea-nvim` | Neovim for both sides: the server attaches and keeps the grids, the app draws from them | protocol |
| `kea-claude` | The way in for Claude Code: its port, its lock file, its words, who shows the file | protocol |
| `kea-server` | The server and the command registry | protocol, term, nvim, claude |
| `kea-client` | Connects, reconnects, keeps a copy of the state | protocol |
| `kea` | The binary: command line, `serve`, `worker` | server, worker, client |
| `kea-app` | The window, on Rune | protocol, client, term, nvim |

**Only `kea-app` may depend on Rune.** A check in the build enforces it, and the whole table (`crates/kea/tests/dependency_rules.rs`).

Why Rust and not Go: the terminal, Neovim, and server code of `kea-v1` is Rust, the app and the server share one protocol definition and one terminal engine, and that engine is a native library, which takes away most of Go's easy cross-building. The protocol itself must not depend on Rust, so that another client stays possible.

`toml` reads the settings and the themes. It is in `kea-client` only, so the worker and the server do not have it.

**tokio** (decided on 23 December 2026): the server, the client, and the link for Claude Code use it. The worker and `kea-protocol` never do, and the same check enforces it.

## 5. The protocol

One protocol for the app, the command line, agents, and other servers. There is no private route for the app.
The reference, with every message, is [`docs/protocol.md`](protocol.md).

**Connection.** On the same machine: a Unix socket that only the user can open. To another one: `ssh <host> kea connect`, which joins its input and output to that socket. There is no open port and no login system of our own.

A machine can have more than one address, such as one in the home network and one in Tailscale. Kea tries them all, and uses the first one where the right server answers. It chooses again at each reconnect. The app keeps one connection to each machine.

The person writes the machines into the settings file of the profile, `~/.config/kea-<profile>/settings.toml` (or in `$XDG_CONFIG_HOME`):

```toml
[machines.pc]
addresses = ["oflabs-pc", "ssh://me@pc.example.org:2222"]
kea = "/home/me/bin/kea"
profile = "main"
```

- **A name that is not in the file** goes to `ssh` as it is, as the one address. So `--on` takes any name that works with `ssh`, and the file is only for more addresses, a `kea` path, or a profile.
- **Addresses** go to `ssh` in this order. The next one begins when the one before failed, or after 1 second, so a dead one does not cost its whole 10 seconds. Keys, ports, and ways around, such as a Cloudflare tunnel, are in `~/.ssh/config`.
- **`kea`** is only for a place where Kea does not look. It looks on the PATH, which is short for a command over SSH, and then in `~/.local/bin`, `~/.cargo/bin`, `/opt/homebrew/bin`, and `/usr/local/bin`.
- **The first connection remembers which Kea it met**, in the folder with the state. Another one is refused at every address before it is asked anything, so nobody types into the wrong machine. A command that needs a server can still start one there, when none ran. `kea machine forget <name>` is for a machine that really has a new Kea.

**What this opens, and what not.** Kea adds no way in: the socket stays closed for every other user, and only SSH leads to it. Kea reads no key and no password, and `ssh` never asks (`BatchMode`). **The way back opens one thing:** a machine that this server connects to can ask it things, all of it, unless the settings limit its ID (section 9). That machine needs no key for that. **Whoever can sign in as the user can do everything in that Kea**: read each pane, type into it, start and end programs. That is what SSH alone already gives. The limits of section 9 are a guard against mistakes on top, for agents. Every address is checked, so none is taken for an option of `ssh` or for a command. No code from the other machine runs on this one, and its texts lose what a terminal would obey. A program there can set your clipboard while you are attached to it, as [here](protocol.md#what-passes-in-kea-attach).

**One login for all connections that a server lends** over one address (`ControlMaster`). Oladayo decided this on 28 December 2026. Each lent connection is used once, so before, each use needed a new login, and a program that keeps keys, such as 1Password, could ask the person each time.

- **A dead login holds up each new connection in it.** So when a lent one says nothing for 5 seconds, or a new one gets no answer in 10, the server takes the login out of use (`ssh -O stop`), and the next connection makes a new one. What still goes over the old one goes on.
- **The price:** while the login stands, and up to a minute after its last connection, each program of the same user can open a shell on the other machine through its socket, without the key. The socket is in the folder of the profile, which no other user can open.
- **A window, and each command of its own, still sign in themselves.** So does a lent connection when the other side takes no more on one login (`MaxSessions`, 10 as `sshd` comes).
- **When many commands wait, the server lends several at the same time**, up to 8 in all, so that they fit in one login ([the protocol](protocol.md#the-way-back)).

**Framing.** A length, a kind, and the content: a JSON-RPC 2.0 message, or raw bytes of a stream. This comes from `kea-v1` (`crates/serve/src/protocol.rs`).

**Channels.** One connection carries many streams. Each stream has its own flow control: the sender may have at most 64 KB on its way that the other side did not take yet. So one noisy terminal cannot block the others or the commands. Without this, typing over a relay took 14 times longer (trial 2). The bytes of the pane that the person types in go before the bytes of other panes.

| Part | What it does |
| --- | --- |
| `hello` | Versions, which machine this is, who is calling. What a server can do is in `commands.list`. |
| `commands.list`, `.describe`, `.call` | Every action |
| `state.get` | The whole state, with a revision number |
| `events.subscribe` | Changes after a revision |
| `events.subscribe_account` | The same without what is only on this computer, for a computer that is known only from the account |
| `stream.attach`, `editor.attach` | The content of a pane: terminal bytes, or the editor's grids |

**Reconnecting is normal.** After sleep or lost Wi-Fi, a client says the last revision it saw. It gets the changes since then, or the whole state again. A terminal comes back as its full state, then live output. An editor comes back as its full grids from the server, then the changes. Neither SSH nor TCP notices a lost network quickly. So both sides check that the other one is alive, and give up after about 5 seconds.

**Versions differ in daily use.** The Mac app can be newer than the PC's server.
- Both sides ignore fields they do not know. A new optional field needs no new version.
- Any other change raises the version, and the old one stays supported and tested with saved messages.
- The app says clearly when a server is too old, and never ends its work to update it.

**A worker can be weeks older than its server.** Both sides say their version and the oldest version they still work with.
- A new field is optional, and it must be safe to skip. If skipping it does the wrong thing, it is a new message.
- A worker refuses a message it does not know, and the connection goes on. The server then does without it, or offers to update the worker.
- A server never ends a worker because of its version. It shows a worker that it cannot use.
- Each change is tested with an old worker binary and a new server, and the other way round.

**What crosses the network for a terminal** is the program's output, and the app has its own terminal state to draw from. The server keeps a second one, which serves a client that comes later. Only the server answers a program's questions. The app's state only draws, or a program would get two answers. What the server saves for later is plain terminal output, which any version of the engine can read.

**Size with several clients:** a pane has one size, set by the client that used it last.

## 6. Commands: how agents get everything

- One registry holds every command: a stable name, typed arguments, a description, and a result.
- Keys, clicks, menus, the command line, agents, and plugins all call it.
- **A feature without a command is not finished.** The main tests drive Kea only through commands.
- **An agent reads only what it needs, when it needs it.** At its start it gets one short text. `kea guide` has one line for a new area, and the rest is in the `--help` of its commands. A list has titles and numbers, and `show` has the whole. An error names the one command that helps next. What comes without asking is one line. The guide has a limit, and a test holds it.
- Every state that a person can see, an agent can read.
- `kea guide` prints a guide made from the registry, so it always matches the version. `kea-v1` already does this. How to write a plugin is in `crates/kea/skill`: `kea guide plugin` prints it, and `kea guide claude` and `kea guide pi` bring it as the skill `kea-plugin-author`.
- MCP can come later, as a thin layer over the same commands.

### The command line

`kea-v1` had `kea ctl`. The new one has no `ctl`.

| Command | What it does |
| --- | --- |
| `kea` | Opens the app |
| `kea .`, `kea src/main.rs` | Opens a folder or a file |
| `kea split -- claude` | A new pane with a program, on the right of the one that you are in. `split` is short for `pane split` |
| `kea pane split 3 up -- claude` | The same beside pane 3, above it |
| `kea tab new shop -- npm test` | A new tab with a program |
| `kea split --app empty`, `kea pane start 5 -- claude` | An empty pane, and later a program in it |
| `kea edit src/main.rs --line 20` | Opens a file in an editor, in a new pane. `edit` is short for `pane edit`. With `--reuse`, in the editor of the tab |
| `kea pane close 3`, `kea pane end 3` | Closes a pane and keeps what runs, or ends all of it |
| `kea pane rename 3 server`, `kea capture server` | Gives pane 3 a name. Each command that takes a pane takes its name too. `--name` names a new one (`--pane-name` for `kea tab new`, whose `--name` is that of the tab) |
| `kea pane orchestrator 3` | Makes pane 3 the orchestrator of its project on this computer, in the place of the one before. `--off` takes that away |
| `kea pane focus 3` | Gives pane 3 the keys that you type into its tab |
| `kea pane focus 3 left`, `kea pane swap 3 next`, `kea pane move 3 left`, `kea pane even 3` | Goes to the pane beside it, exchanges two, moves one to an edge of the tab, or gives all the same size |
| `kea tab focus --to next` | Shows another tab in the window where you typed last |
| `kea worker list`, `kea worker end <worker>` | The processes that hold the programs. Ends one that no project has |
| `kea agents`, `kea agents --on pc` | The agents here, or on another machine: what each does, its model, and how full its conversation is |
| `kea pane again 3` | How the program of a pane goes on, also of one that runs: for an agent, the command with its conversation |
| `kea send <pane> <text>`, `kea messages` | A message to the agent in a pane. It waits for its prompt, and says if it arrived. And what waits and what came |
| `kea message hold 3 --why "…"`, `kea message release 3` | Lets the messages for an agent wait, for 10 minutes at most. Who sends one hears why |
| `kea agent open 3 <conversation>` | Opens another conversation in the pane of a Claude Code that rests, in the same process. Refused when another pane has it |
| `kea notify "The build failed" --action "Show it = edit src/main.rs"` | Tells the person something, with what they can do about it. `notify list` has the last ones, and `kea events` says what the person did |
| `kea task` | [A piece of work](tasks.md): who gave it, who does it, why it waits, and its report |
| `kea conversation show 3` | What the person and the agent in a pane said and did: all of it, also long outputs. With `--id` or `--file`, one that no pane has. With `--json`, [the common form](protocol.md#conversations). Only for Claude Code now |
| `kea capture 3 --lines 100` | Prints the screen of a pane as text, with 100 rows from before it. `capture` is short for `pane capture` |
| `kea image list 3`, `kea image open 3 --number 2`, `kea image close` | The images that a program put into its terminal, the oldest first. Shows one large over the window where you typed last, without a number the newest, and closes it. `--to next` goes to another one |
| `kea editor show`, `kea editor read --first 10 --last 40` | What the person sees in their editor: file, cursor, lines in view, selection. And its text as it is now, also what is not saved |
| `kea editor diagnostics --file src/main.rs` | The errors and warnings of the language servers, with one word for what the list is worth: `fresh`, `settled`, or `not_known`. Without `--file`: of the project |
| `kea editor give` | Shows the person what is wrong in a line, and puts it into the prompt of the agent that they choose. The card of an error has a row for it |
| `kea editor mention` | Puts the selection of the person into the prompt of an agent, as `@/…/src/cart.rs#L15-22`. A key of the window does it too |
| `kea comment add "Why?" --pane 3` | Writes a comment on the selected lines of an editor. `list`, `remove`, and `restore` belong to it. Only the window sends them |
| `kea editor page 3` | Shows the Markdown file of an editor as a page to read, or its source again. `--to page` or `--to source` says which |
| `kea editor colours 3` | Offers the person the finer colours for the language of this file |
| `kea editor hints 3` | Shows what the language servers say in the middle of the code, such as types, or takes it away. `--to on` or `--to off` says which |
| `kea editor definition src/main.rs 20 5`, `references`, `symbols src/main.rs` | Where the thing at a line and column is defined or used, and what a file has |
| `kea pane send 3 "npm test" --enter`, `kea pane press 3 ctrl+c` | Types into a pane: text as a paste, and keys by name |
| `kea pane drop 3 ~/a.png` | Pastes the paths of files, as when a person drops them on the pane. For a pane on another machine, `--on pc` with `--from-here` copies the files there first, as a drop in the window does. The paste key of the window does the same with files in the clipboard, and with an image that has no text |
| `kea pick files "sess list"`, `kea pick text useState` | Files of the project by a few letters, also with a typing error, and lines with a text: the rows of the picker. In the window: the leader and `e`, or `t` |
| `kea pick diagnostics`, `changed`, `symbols price`, `outline`, `list` | The errors and warnings, the changed files of Git, the symbols of the project or of the file that the person sees, and the quickfix or location list. In the window: the leader and `d`, `g`, `y`, `i`, `q` |
| `kea project new shop --goal "Sell socks" --folder ~/code/shop` | Makes a remote project, in your Cloudflare account, or with `--local` a local one, only here, with a goal and folders, and says where its small folder is. In the window: "New project", or the plus beside "Projects". Its orchestrator starts in the first tab: Claude Code, or what `--agent pi` and `--model` say |
| `kea project local shop` | Makes a project local, and says when your account still has it, such as without a network. With `--off`, it becomes remote, in your Cloudflare account. `project new` takes `--local`. Its Git repository stays in the account today; to delete it there is [decided, not built](#conversations) |
| `kea project archive shop`, `kea project unarchive shop` | Puts a project away with all that it has, and brings it back. `project list --archived` shows those. In the window: "Archive this project" and "Archived projects", or "Archive" in the question of the cross of a project |
| `kea project remove shop --delete-all-data` | Deletes a project with all its data, on all computers and in your account. Nothing brings it back. The folders that were added to it stay. Without the flag, it changes nothing and says what would go. In the window: "Remove this project", or the cross of a project |
| `kea project remote-control shop on` | Lets the person follow the orchestrator from their phone, with the remote control of Claude Code, now and at each later start. `off` switches it on no more, and says how the person ends a connection that is open. Without a word it says how it is. `project new` takes `--remote-control` |
| `kea cloud login` | Connects this computer to your Cloudflare account, once. `kea cloud invite` prints the command for each other computer, and `kea cloud show` says how it is connected and what waits |
| `kea project move shop --before web` | Gives a project another place in the sidebar, or `--after` one. In the window: drag its row, or "Move this project up" and "down". A local project of another machine has no name here: move it in the window |
| `kea project move shop --fixed-top` | Fixes a project to the top of the sidebar, above all others. Beside a project of the list, or with `--top` (the top of the list), it is not fixed any more. In the window: drag its row to the header, or "Fix this project to the top, or end that" |
| `kea project move shop --bottom` | Fixes a project to the bottom of the sidebar, as one row. While an agent of it works, the window shows it with the others. Beside a project of the list, or with `--top`, it comes back up. In the window: drag its row there, or "Move this project to the bottom, or back up" |
| `kea project fold shop` | Folds a project in the sidebar, also after a new start. `--off` opens it. In the window: click its row, or "Fold or open this project" |
| `kea project notes shop` | The small folder of a project. Makes it for one that has none |
| `kea project open ~/code/shop` | Goes to the project of this folder, or makes one with the name of the folder, which starts with its orchestrator, as each new project. In the window: "Open a folder as a project" |
| `kea pick folders --folder ~/code` | The folders in a folder: the rows from which a person picks one to open |
| `git branch \| kea pick show --title "Which one?"` | A question to the person: rows in, their choice out. Any program or agent in a pane can ask. In the window: the leader and `a` |
| `kea wait 3 --timeout 5m` | Waits for the end of the program, and ends with its exit code. `wait` is short for `pane wait` |
| `kea attach 3` | Shows a pane in your terminal and sends it your keys. `Ctrl+Q` twice detaches |
| `kea pane set-size 3 120 40` | Gives a terminal 120 columns and 40 rows, until a client shows it |
| `kea pane reset 3` | An empty screen from now on. It also brings back one that a crash switched off |
| `kea events` | Prints each change as it comes, and each [end of a turn](protocol.md#conversations) of a Claude Code |
| `kea project list --on pc` | Every command does its work on another machine with `--on` |
| `kea machine list`, `kea machine connect pc`, `kea machine forget pc` | The other machines, which Kea each one is, and whether it is connected. Connects now, without waiting for the next try. Forgets which Kea it was |
| `kea settings list`, `get font.size`, `set font.size 15` | How the window looks and moves: the settings file of the machine where you run it. In the window: a page for all of them (`settings.show`), "Open the settings file" (`settings.open`), and "Open the keys file" (`keys.open`) for the keys |
| `kea theme list`, `set kea-light`, `print`, `check foggy` | The colours of the window of this machine: a file for each theme |
| `kea connect` | What `ssh` runs on the other machine. Not for a person |
| `kea serve` | Runs the server in the foreground |
| `kea server show`, `start`, `stop` | How the server runs, and starts or stops it in the background. The programs go on |
| `kea plugin new hello`, `add`, `load`, `list`, `remove`, `off`, `on` | Makes a plugin, runs it again after a change, turns it off in a project, and says what is wrong with it: [Plugins](plugins.md) |
| `kea pr list` | A plugin's command, under the plugin's name |
| `kea page show pr`, `kea page close` | Shows the page of a plugin, or `board` or `settings`, in the window where you typed last. `close` closes the one that shows, and the tab comes back |
| `kea link open https://…`, `kea link open plan.pdf` | Opens an address or a file, as Cmd+click does: text in the editor of Kea, an image in the window, the rest with the default app of the computer where you sit. Of a program, only its folder opens |

**A command that needs a pane takes the one that it runs in**, when none is given. The server puts it in `KEA_PANE`. A given pane always wins. Outside Kea, or when that pane is gone or belongs to another Kea, the command is refused. It never guesses.

**A pane by its name** is first the one in the project of the caller, and else the only one that has the name. When several have it, the command is refused and says which. Capital letters do not count.

**With `--on`, a pane and a path are of the other machine.** So a pane must be given, also in a pane of Kea, and a path must be a whole one. `--env NAME` still takes the value from here.

**What comes after `--` is a program** and its arguments, word for word. No shell reads them.

**A program gets the environment of your login shell,** whoever starts it, and not the one of the caller: an agent's keys and settings must not spread to what it starts. `--env NAME` passes one variable of the caller, and `--env NAME=VALUE` sets one. The price: a virtual environment or direnv of the calling shell does not reach the new pane.

Every program of the same user on this machine can use every command, and so can one of another machine that the person did not limit (section 9).

**The server starts by itself** when a command needs it, or when the window opens. It outlives the command and its terminal: it starts in the same way as a worker (section 3). `kea events`, `kea server show`, and `kea server stop` start none. Over a connection from another machine, only a command that somebody gave may start one, and never a reconnect.

A known command wins over a file with that name. `kea ./split` opens the file. Every command has `--json`.

### The one exception

**Kea asks nothing and grants nothing.** Another machine may do all, until the person limits it in the settings (section 9). About a plugin Kea asks nothing either ([decision 14](decisions/14-no-question-for-plugins.md)).

This is a guard against mistakes, not a wall. An agent runs as your user, so a hostile program could go around it. Do not describe it as more than that. Real separation of agents needs a different user or a sandbox around them, which is out of scope. A plugin does run in a sandbox (section 8), so what its manifest does not name is out of its reach.

## 7. Apps in a pane

An app in a pane has a small contract: it has a title, it gets a size, focus, and input, and it can answer one question.

### The leader, without modes

Kea is not modal. Apps can be. The leader works in two ways:

1. **A key combination that works everywhere**, also inside Claude Code. After the choice, you are where you were.
2. **The plain leader key** (Space by default), when the app in the pane is not taking text.

The question is: **"Are you taking text now?"**

| In the pane | Answer |
| --- | --- |
| Neovim in insert, command line, or terminal mode, or waiting for a key (the rest of a sequence, or a plugin) | yes |
| Neovim in normal or visual mode | no |
| A plugin's view | no, except in a text field |
| A program in a terminal | always yes |

An app that says nothing counts as "yes". So a terminal always behaves like a terminal, and nobody has to press `i`.

- The leader and its hints run in the app, not on the server, so they are instant, also for a pane on another machine.
- **One shared leader:** Kea's keys come first. What Kea does not know goes to Neovim's own mappings. The hints show both in one list, and Kea reports a clash.
- Views share defaults for moving, searching, and closing. A plugin does not have to use them.
- Scrolling back and copying in a terminal is a reading view, opened by the leader and closed by `Esc` or `q`.

In code this is one explicit type, not a set of booleans.

### Terminal

Native Rust, on libghostty-vt. It works like any good terminal. Kea sets its colours from the theme and says if the theme is light or dark. A program can still choose its own colours.

### Editor

**Kea draws everything that you see in an editor pane** ([decision 9](decisions/9-kea-draws-the-editor.md); Oladayo, 25 December 2026: "i want everything drawn by kea!", "neovim is only backend"). Neovim runs in the background and gives the text of the code, its highlights, and data. Nothing that Neovim lays out as interface reaches the screen as its own rows, also not in a nicer frame: the command line, messages, questions, menus, cards, hints, signs, and folds are Kea's.

**A key in an editor does what a Neovim person expects** ([decision 6](decisions/6-keys-of-the-person.md)): Kea draws the result, takes no key of Neovim's own for another thing except the leader, and gives a new action a command, and a key only behind the leader.

**Neovim's way of editing stays, and its way of being an app goes** ([decision 10](decisions/10-keep-replace-leave-out.md); Oladayo, 25 December 2026). For each thing that Neovim has, one of three holds:

- **Keep, and Kea draws it:** modes, motions, text objects, macros, registers, undo, search, substitute with its live preview, folds, diffs, language features, completion.
- **Replace by a thing of Kea's:** the command line (one command panel for Kea's actions and Neovim's commands, and a small search field in the pane), questions (one simple form), splits, tabs, and `Ctrl+W` (Kea's panes and tabs), `:terminal` (a terminal pane), `:help` (a page in a pane), the quickfix and location lists and the file browser (Kea's list).
- **Leave out:** the status line, the tab line, the command-line window, and a screen of its own for the message history.

Two exceptions to "Kea draws everything": the inside of a float that a plugin of the person fills, and a window that a script or a plugin opens by itself inside a pane. Kea draws their letters, frame, and colours, and the layout is the plugin's. Kea's own parts never use them.

`docs/milestones.md` has the list of what is still Neovim's.

- **One Neovim per folder**, started when a file there is first opened. Each has its own language servers and working folder. Registers and undo are not shared between them. A file outside the project's folders opens in the Neovim that asked for it, or else in one Neovim for the project's loose files, where each pane has the folder of its file.
- **Kea owns the layout, not Neovim.** One editor pane shows one normal Neovim window, and Kea sets the size of its grid, the rows and columns that Neovim draws for that window (`ext_multigrid`, `nvim_ui_try_resize_grid`). Neovim keeps a layout of its own that nobody sees. A Kea tab with editor panes has one tab page in each Neovim it uses.
- **Kea's layout does not follow Neovim's windows.** The trial of [decision 3](decisions/3-editor-layout.md) showed that it can; decision 10 says that it need not.
  - A split, a new tab, a close, or a quit that **the person types** is Kea's command on its panes and tabs. Kea's setup gives the same as commands for the person's own mappings.
  - Two kinds of buffer are always Kea's, whoever opens them: help is a page in a pane, and a quickfix or location list is Kea's list.
  - A terminal is a terminal pane when the person types `:terminal`. One that a script or a plugin opens stays inside its pane.
  - Any other window that a script or a plugin opens stays inside its pane, drawn plain.
  - `Ctrl+W` asks Neovim first: when the pane's Neovim has another visible window of its own in that direction, the key goes there, and else to Kea's pane. Sizes and exchanges act on Kea's panes.
- **The server is Neovim's only UI**, always with `ext_multigrid`. It keeps the grids and gives them to each client. Kea must never let a client without `ext_multigrid` attach to a Neovim, because it can end Neovim and lose unsaved text.
- **It has its own setup**, apart from the person's Neovim in a terminal ([decision 8](decisions/8-own-neovim-setup.md)). Its folders are inside Kea's own for the profile. `init.lua` there is the person's: Kea writes it once and never changes it. Kea's defaults run before it, and need no plugin. Kea can download what it needs to function ([the setup of the editor](editor-setup.md)).
- It is the Neovim program of the login environment on the project's machine, 0.12 or newer. Nothing that Kea does ends one with unsaved text: not a server that restarts, a lost client, or a closed pane.
- Neovim draws only its current tab page. So the server asks it to draw a hidden one when an agent reads it, and on a timer only while a client shows that tab. When Neovim cannot draw now, because it waits for a key, the answer has a field that says the picture is an old one.

### Views from plugins

See section 8. A view can be in one of four places. The plugin can suggest one, and the person or agent decides.

1. A pane.
2. A floating pane, for a quick look.
3. A small status entry in the sidebar or a header.
4. A page of the window, as the Board is, for a plugin that belongs to no project. The manifest says so, with a title and an icon.

## 8. Plugins

The core stays small because everything else is a plugin. You describe what you want, an agent writes it, and it is there without a restart.

**The main idea is that an agent can build plugins while Kea runs, from inside Kea.** In Oladayo's words: "I should be able to use Kea to build Kea."

- **The author of a plugin is first of all an agent in a pane.** So the manifest, the errors, `kea guide`, and the documentation are written for an agent that has never seen Kea.
- **The whole round works from inside a pane, with `kea` commands only:** make the plugin, load it, read the error, look at the view, change it. It needs no restart and no person.
- **The first real plugins are built that way, inside Kea.** Plugins are done when Oladayo says a wish to an agent inside Kea, and the plugin appears.

**Built so far:** commands, background work, state, notifications, a text in the footer, a mod for Claude Code, a view in a pane, the swap without a gap, and the list of what a plugin needs: command lines and the network ([Plugins](plugins.md)). The host is in `crates/kea-server/src/plugin.rs`.

A plugin is a folder with a manifest and TypeScript. It has any mix of:

| Part | Runs | For |
| --- | --- | --- |
| **Commands** | plugin host, on the server's machine | You and your agents |
| **Background work** | plugin host | Watching something, also with no window open |
| **Views** | a program of its own beside the window, in a sandboxed script engine | Showing it |

- **A view is optional.** A plugin that only agents use has none.
- **A view has no powers.** It shows the plugin's state and calls its commands. So an agent can always do what the view can do.
- The server sends the view's code to the app. This is how a plugin on the PC shows its view on the Mac.
- **Views are described, not drawn:** rows, text, lists, buttons, fields. Kea draws them natively. Kea offers its code view, diff view, and terminal as ready parts. Kea clips a view to its place, so it cannot paint over Kea's own parts.
- The view engine is **`rune-psychoscript`**. It is sandboxed and has time and memory limits. Kea does the swap itself: a new version starts beside the old one, gets its state, and must draw once before it is shown. Text fields belong to the app.
- A view is **TSX with Rune's own elements**, in any design that the person describes, **and with Kea's own parts** (list, section, button, field) beside them, which look like Kea with no effort. Corners are round in both: Kea's parts have them by themselves, and an element says the name of its size. There is no build step. It is not React: there are no hooks and no HTML. State is a variable in the file, and the view hands it over at a reload. A wrong element or property is an error.
- The background part runs in **Node, one process per plugin, inside two layers**: Node's own permission switches, and a sandbox of the operating system around the process (bubblewrap on Linux, `sandbox-exec` on macOS). The sandbox is what enforces. The switches give clear errors and close more doors. Node runs TypeScript that only adds types: no `enum`, and imports end in `.ts`.
- **Kea brings its own Node.** At the first plugin it downloads one pinned version into its own folder, checks it against a checksum that is built into Kea, and never uses the one on the PATH. A scheduled check looks at Node's security releases, and a fix for the pinned version starts a new Kea release, so nobody has to remember it. With no network at the first plugin, plugins stay off with a clear error, and everything else in Kea works.
- Packages are in the plugin's own `node_modules`, installed before it loads. Kea never installs at load time.

**Loading.** Only a plugin that somebody added runs, so a cloned project starts none. `kea plugin load` loads a changed one: Kea does not watch the folders ([decision 13](decisions/13-what-a-plugin-may-run.md)). It checks the plugin, loads it beside the old one, and swaps. If it fails, the last good version stays, and the error is readable by a command, so the agent that wrote it can fix it. Kea holds commands during the swap, so no change is lost.

**Safety.**
- Plugins never run in a worker or in the server's process. Each has a process of its own.
- The manifest says what it needs: network, files, command lines to run, control of panes. To add or load the plugin gives it exactly that, with no question, and `kea plugin list` says it in plain words. A list that grew on the disk counts only after `kea plugin load` ([decision 14](decisions/14-no-question-for-plugins.md)).
- Network and files are enforced by the sandbox, and no program runs in it. Without a sandbox, no plugin runs. A limit to one host is a promise. Control of panes is full trust, and Kea says so.
- A view is checked when the plugin loads, also with no window open: the server starts the app's program for it, without a window. `kea pane capture --picture` makes a picture of a view in the same way.
- **The code of a view never runs in the window** ([decision 15](decisions/15-views-run-beside-the-window.md)). The app starts itself as a program without a window, one for each pane with a view, with an empty environment and no core dump. What a view draws is data, so only data goes over its pipes, one JSON line each, and the window checks it all again. The window never waits. A program with no answer in 1 second is ended: the pane says why and keeps what it showed, and the next state or load starts a new one. After 3 in a row with nothing drawn, only a load does. The program ends with the window, also after a crash.
- **A program with the person's login, such as `gh`, runs by whole command lines.** The manifest has the line, such as `gh pr list --repo {repo}`, and Kea runs exactly that, outside the sandbox. The plugin only fills in the words in `{ }`. The line does all that it says, and the plugin sees all that comes back.

**The rule for Kea itself:** build with the same plugin interface whatever can be built with it. Only the terminal and the editor are native, for speed.

**Claude Code, Pi, and Codex always run as they are, in a terminal pane. Kea never replaces them.** What every agent gets is part of Kea and not of a plugin: the pane, the commands, `kea skill`, and the status.

**The links for agents (decision 12, 25 December 2026).** Claude Code and Pi each get a link of their own, so that they know what you select without asking. **What differs for each agent is only the way in. If a part of one link would have to be written again for another, it belongs in the core.** So a link only translates: it keeps nothing of its own, and decides nothing. What you see, what the language servers know, which pane an agent is in, and the mention are of the core, and every program gets them with a command.

- **Claude Code** looks for an editor on a port of the same machine. So the server opens one port, only on 127.0.0.1, with a new random token for each start, in `crates/kea-claude`. The server and the link meet at one narrow trait (`Kea`). It is on by default, and `claude.link` in the settings switches it off. The plugin that `kea guide claude` writes draws the file above the input of Claude Code. Who draws it is one state in `kea-claude`, and the core does not know of it.
- **Pi** needs no port: an extension of Pi, which `kea guide pi` writes, runs `kea events` and `kea editor show`. `pi.link` in the settings switches it off.
- **No link can run a command, write a file, or read the variables of `[env]`.**

## 9. Several machines

- The app connects to several servers at the same time: those of the machines in the settings, and those of the other computers of the person's account, over the connection that each of them makes to here. So there it may do what that computer allows this one. **The sidebar shows the projects of all of them, without rows for the machines.** A remote project stands there once and names no machine; its tabs and agents say where they run, a helper below its orchestrator. A helper in the same tab as its orchestrator says "beside Orchestrator" in the place of its computer. A local project of another machine says so below its name. What a machine had when its connection ended stays there, dimmed and without a state, because nobody knows what its agents do now, and the small screen before the name of the machine is crossed out. A new window shows it too: the app keeps the rows of each other machine in a file (`had.rs`), with names, order, and kinds of agents, and with no path, command, title of a task, or screen. A computer that left the account goes with its rows. A machine that is away and that no row names has a row at the end. **The person gives the projects their order**, one over all machines: the server of the machine with the window keeps it, as a list of keys. The key of a project is its ID in the account, or its machine and its number there. A key that names nothing now, such as of a machine that is away, keeps its place, and a project without a place is last. The projects at the bottom of the sidebar are a second list beside it, with the same keys, and none is in both. The folded ones are a third. So each computer has its own order and its own folds, and they last over a new start of the window and of the server. One click on the name of a machine that is away connects now, and so does "Connect to … again" in the panel.
- When the network changes, Kea reconnects over the fastest address that answers, and the work goes on.
- Files, Neovim, terminals, agents, and plugins are on the machine of their pane.
- **The app never opens a project's file directly.** It asks the server. Every path belongs to a machine.
- Clipboard, links, and notifications work on the machine you sit at. A port on the server's machine can be opened in the browser of the one you sit at.
- If you close the Mac, the PC goes on.
- One server belongs to one person. Several people on one server is out of scope.

**Typing delay.** The leader and hints are in the app. Text goes to the server and back. On a quiet connection, Kea may add at most 2 ms at the median and 5 ms at p95 (the slowest 5 of 100 keys) to plain SSH, typed at the same moment on the same network. Next to a very noisy terminal the goal is 4 ms and 10 ms for now, and milestone B must lower it: the bytes of the pane that the person types in go before the bytes of other panes. Record 2 says how to measure it. On a slow network the network itself is the delay. Showing typed text before the answer comes is a later step for that, for terminals first.

### Servers that talk to each other

- A server can be a client of another server, with the same protocol. `kea agents --on pc` works from an agent on the Mac.
- Each server is the only owner of its local projects. A remote one has the same name and files on each computer: every server keeps one WebSocket to the Worker in the person's Cloudflare account, which has the list and says at once what is new (`cloud.rs` and `cloud/files.rs` in `kea-server`, `worker.js` in `kea`). The same Worker has the tasks of these projects, and the messages for a computer that is off (`cloud/work.rs`). Panes are never copied, and code is not today: the code that is not pushed will go with its conversation ([section 2](#conversations)).
- **A server knows the other computers of the account, also while they are away.** The Worker says which ones there are, and the server keeps the list with its own state, with when each was last connected with this one. So it still knows them after a restart, and without a network. One that is not in the account any more goes from the list.
- **A pane that starts something on another machine, and names no project there, starts it in the same project** when that is remote and is there too.
- **The place for guests goes** (Oladayo, 29 December 2026): agents on two servers need a remote project. Kea of today still has it. What a local project starts on another machine gets a project there that says whose it is (the machine and the project). `tab new` and `task new` make it or use it again. It goes with its last pane, once each of its tasks is done for 7 days, and the window does not show it without a pane. What a helper starts back on the machine of the owner goes to the project itself. When the project goes to the account, the place becomes the project: its panes, programs, and tasks go on as they are. One that was in the account before this computer joined can be an old copy, so the place stays apart from it. It has no folder, so a pane there begins in the home folder unless one is named.
- **A server stays connected to the machines of its settings, and the other one can use that connection backwards.** So a machine that takes no SSH from outside can still be answered, and asked first. What comes backwards is always a caller of another machine, also a person there. Each use has a connection of its own ([the protocol](protocol.md#the-way-back)). `connect = false` switches it off for a machine.
- **The core sends a message to a pane, keeps it until it is taken, and says if it arrived.** A message from another machine says the pane and machine, and the command that answers it. A machine that is away gets nothing, and the sender hears that.
- **In a place for guests, the task of a worker is a task on its machine.** Its giver is the pane here, and hears the same lines as messages ([tasks](tasks.md)). This goes with the place.

**Kea asks for no permission between the machines of a person.** An agent on one can do on the other what it can do at home: start a worker, type, read, and end, with no line in any settings ([decision 17](decisions/17-no-permissions-between-your-machines.md)).

So one machine can copy files, screen content, and clipboard from the other, also between a work and a personal machine. **To give a machine less,** write one line in the settings of the machine that is limited, under `[allow]`, by the ID of the other Kea: `"<id>" = "message"` or `"read"`.

| Level | Allows |
| --- | --- |
| `message` | Messages, and the names and status of the projects that are not local |
| `read` | Also the screens of panes, and the files that editors have open |
| `control` (default) | Everything: typing, starting, and ending |

The levels are for agents in panes of another machine, and for whoever comes backwards over a connection that this server made, not for the person over SSH. The called server enforces them. A command with `--on` in a pane says which machine and pane it is, as the server of that pane found it. There is no SSH key of its own for this ([decision 16](decisions/16-no-key-of-its-own-between-machines.md)): the two use the person's SSH.

A limit is a guard against mistakes, not a wall: an agent runs as your user and can use your own SSH key, with a shell or with a `kea` that says nothing about its pane. What the server starts, also in an editor, for a task, or for a plugin, has `KEA_STARTED`, and counts as no person. **What it does not see:** a program that cleared its environment and left its pane, such as with `setsid`. **A limit holds when both machines have this version:** an older `kea` says nothing of its pane, so it counts as a person. **A limit does not count for what a computer does in your account: it can archive and remove remote projects for all.**

## 10. Status and resume

Both use open formats, so any program can take part, and Kea does not need to know which agent it is.

- **Program Status Protocol (OSC 7501):** idle, working, blocked (permission, question, sign-in), done, error. Claude Code and Pi already report it on Oladayo's machines through hooks.
- **Program Resume Protocol (OSC 7577):** how to start the program again after a reboot. Kea starts a program again only when the person trusts it.

`kea-v1` has code for both.

After a reboot, projects, tabs, layout, and folders come back from the saved state. Programs come back only through resume.

## 11. Settings and themes

Nothing is hardcoded. Kea has defaults, and the settings override them. The file applies when it is saved. A bad file keeps the last good settings, and the error names the line. [The settings of the window](settings.md) has all that are built.

```toml
theme = "kea-light"

[plugins.pr]
check_every = "2m"
```

**The keys are in a file of their own,** `keys.toml`, beside the settings file ([decision 6](decisions/6-keys-of-the-person.md)). The app writes it once, at a start when it is not there, and never changes it after that: it is the person's. The code has no other keys for actions (copy, paste, and the keys that edit text in a field are still in the code). What is not in the file has no key, and the command panel lists every action, also one without a key.

```toml
leader_anywhere = "ctrl+b"
leader = "space"

[leader_map]
"p r" = "pr.open"
"v" = "pane.split direction=right"
"r" = "pane rename 'my server'"
"i" = { program = ["npm", "test"], side = "right" }

[shortcuts]
"cmd+t" = "tab.new"

[list_keys]
"ctrl+n" = "next"

[[new_pane]]
key = "c"
name = "Claude"
command = ["claude"]
```

- Any key can run any command of the window, any command of Kea in the words that one types after `kea`, or a program in a new pane. A command goes to the server of the pane with the keys, and the window reads its words as the command line does (`kea-client`). `settings` and `theme` are the program `kea` itself, so the window runs that. A plugin can suggest keys. The person's keys win.
- **Each card and list hears `[list_keys]`**, one set for all, also a later one, such as completion, hover, and the settings page. The only keys in the code for them are Enter, Esc, and the arrows, so that nobody is locked in. A card, and later a page that one only reads, also hears `[card_keys]`: `j`, `k`, `Ctrl+D`, `q`, and others of Neovim. A hint names the key from the file.
- When the file is wrong at the start, there are no last good keys. Then the starting keys work until it is right.
- `new_pane` lists what a new pane can open. An entry without a command is the person's shell. One with `action = "pick.files"` finds a file of the project and opens it in that pane. An empty pane in the window shows this list and starts nothing before the person chose. On the command line, `kea split` and `kea tab new` still start the shell when no program is given.
- The leader that Kea starts with is `ctrl+b`, as in the design (24 December 2026). `ctrl+space` did not reach Kea: Hyprland and macOS take it. Twice sends it to the program, which Claude Code needs for its own `ctrl+b`.
- **A theme gives colours to roles**, such as text, muted, danger, or added line. Apps and plugins ask for a role, never for a colour. A theme is a file: `themes/<name>.toml` beside the settings. `kea-client` reads it, makes the colours that it does not have, and checks it, for the window and for `kea theme`.
- **A theme names few colours, and one rule makes what lies on each ground** (Oladayo, 28 December 2026: "if this causes us to adjust the way we do theming, then so be it"). The grounds are the content, the sidebar, what floats, and the cards of a page. For each, `kea-client` makes the text, the quiet text, the thin line, and the layers for "under the mouse", "pressed", and "chosen", once when the theme loads. A layer gets stronger until one sees it, and the text until one can read it there. No part of the window mixes such a colour itself. The `selected` of a theme is only the line of the cursor in an editor.
- **A colour that Kea does not know is left out, and is no error,** so that a theme of a newer Kea works in an older one. `kea theme check` names each, because it can be a typing error.
- The editor's code colours come from the theme, by the meaning of each highlight, or stay Neovim's own.

| Group | Lives on | Has |
| --- | --- | --- |
| **Yours** | The machine you sit at | Theme, fonts, keys |
| **The server's** | Each machine | Shell, Neovim and its setup for Kea, plugins and their settings, variables for every pane |

Agents can change settings with a command. No command limits or unlimits a machine.

## 12. Rules for the code

- States are one explicit type with every transition in one place. No combinations of booleans.
- Check input at the edges: the socket, settings files, manifests, plugin messages.
- Nothing in the server waits on a slow client, program, or plugin.
- Look first at how others did it (`docs/references.md`), then build.

## 13. Not now

Several people on one server, Windows, a web or phone client, MCP, a plugin store, typing prediction.
