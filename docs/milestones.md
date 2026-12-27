# Kea: milestones

Seven steps, A to G. Each ends with something Oladayo can try, and with a clear check. The next one starts after Oladayo says yes to the one before.

The rules for all of them:

- Every action is a command from its first day, and the main tests drive Kea through commands.
- Remote is not added later: from B on, each check runs on one machine and between the Mac and the PC.
- While we build, Kea uses its own profile (`dev`): its own socket, settings, and state folders. `kea-v1` is installed on the Mac and must keep working.
- Before each milestone, look at `docs/references.md` and write down what we copy, what we adapt, and what we do differently.

## A. Prove the risky parts

Small throwaway trials, in `trials/`, not the product. Each ends with a short record in `docs/decisions/`: the question, what we measured, the decision.

1. **A plugin that reloads live.** A view in Rune's script engine changes while the app runs, keeps its state, and survives a broken version. Its background part runs in its own process. Decides: the view engine, and the runtime of the plugin host.
2. **Typing delay.** A key goes from the Mac to a program on the PC and back to the screen, at home and over Tailscale's relay, compared with Rex on the same path. Decides: the limit we accept, and if typing prediction is needed early.
3. **Kea owns the layout, Neovim edits.** Two editor panes from one Neovim, in a layout that Kea controls. `:split`, `:q`, and `Ctrl+W` move Kea's panes. Decides: how an editor pane maps to a Neovim window.
4. **Work outlives the server.** A worker keeps a program running while its server is killed and started again, on Linux under systemd and on macOS. Decides: how the server starts workers.

**Done when:** the four records are written, and `docs/architecture.md` has no "(to prove)" left.

**Done.** The records: [1, the view engine and the plugin host](decisions/1-plugin-view-and-host.md), [2, typing delay](decisions/2-typing-delay.md), [3, how an editor pane maps to a Neovim window](decisions/3-editor-layout.md), [4, workers outlive the server](decisions/4-workers-outlive-server.md).

## B. The server, without a window

The workspace, the protocol, the server, the worker, and the `kea` command line. Projects, tabs, panes, folders, hidden panes, and terminals. State on disk. Events. Status reports from programs. Connection over SSH.

From the trials: the first worker has the rehearsal, the way back, and the exit code "unknown", because they cannot be added later. A machine can have several addresses. The bytes of the pane that the person types in go first, and the typing delay next to a noisy terminal is measured again, with server and worker as two processes.

From the command line (decided by Oladayo on 23 December 2026): a command that needs a pane takes the one that it runs in, and `kea split -- claude` opens a program beside it. `kea pane end` gives programs 5 seconds after the hang-up, and then kills all that is left in the pane.

**You can try:** start Claude in a project on the PC with `kea`, close everything, and attach to it from the Mac's terminal.

**Done when:**
- a program goes on through a server restart, and through closing the Mac;
- a client that was away gets the right state again;
- `kea agents --on pc` shows each agent and its status;
- one very noisy terminal does not slow another down.

**Done** on 24 December 2026.

- **A program goes on:** a real Claude Code on the PC, started from the Mac, was detached and attached again with the same conversation. A real Claude on the Mac kept its status through a server stop. Not tried with a real Claude on the PC: the server restart. Not confirmed: a closed lid. A cut and a silent connection came back in 2 to 8 seconds.
- **A client that was away** got the picture again, and no key from between.
- **`kea agents --on pc`** showed each agent with its name and status, from the Mac.
- **A noisy terminal:** a key beside a flood in the same project takes 0.06 to 1.4 ms on the PC, with server and worker as two processes.

Left for later, not built:

- The server cannot update a worker that runs. A new server works with an old worker.
- Each command signs in again over SSH, and a dead first address costs 1 second each time.
- At the first contact, a server can start on a wrong machine before Kea knows which one it is.
- Access levels (See, Read, Control) are not there: whoever can sign in with SSH as the user can do everything.
- Nobody starts a server again after it crashed, until the next command.
- Seen once on the Mac and not again: a program's end that was not told, and a new size that was told twice.

## C. The app

The Rune window: machines and projects in a sidebar, tabs, panes, native terminals, floating panes, hidden panes. The leader, the hints, the command panel. Settings and themes that apply when saved.

The look follows [the design](design/README.md) that Oladayo accepted as the starting point on 24 December 2026. Its HTML is a picture, not code to port.

From the trials: the typing limit is measured at the same moment as plain SSH on the same network.

From Oladayo on 24 December 2026, keyboards: Kea uses the layout that the system has set, and has no layout setting of its own. German and US layouts must work. On a Mac, Option makes the layout's character. A default shortcut uses keys that are easy on both.

Tests do not wait for a person: the app's test build presses keys itself.

**You can try:** a day of terminal and agent work in Kea in place of Rex, on the Mac, with projects on the PC.

**Done when:**
- typing is within the limit from A;
- you never press `i` in a terminal;
- no key and no colour is hardcoded;
- each action in the window exists as a command.

## D. The editor

Neovim as the engine, one per folder, with Kea's layout, and everything drawn by Kea. One command panel, messages, completion, hover cards, and your own mappings in the hints. Much of this comes from `kea-v1`.

From the trials: the safe way to attach to Neovim (never without multigrid, see the architecture, section 7), and a hidden tab that is drawn on request.

Step 2 is built: `kea edit` opens a file in the window, with Kea's colours, the mouse, and your clipboard. Kea draws the gutter (shapes for diagnostics, bars for Git, chevrons for folds, the numbers), a fold, the free rows of a diff, the text under the finger while one scrolls (`glide.rs`, the same for a terminal), the scroll bar, and the dot for unsaved text.

**The rules (architecture, section 7): Kea draws everything, and Neovim's way of editing stays while its way of being an app goes.** What is still Neovim's own, each with its step, in the order of the work:

| Step | What | Keep, replace, or leave out |
| --- | --- | --- |
| 3a | What the person sees, for every agent, as commands: the file, the cursor, the lines in view, the selection with its text, the mode, unsaved or not; the text as it is now; events for a change of file and selection; a few lines in `kea guide`. The last editor pane with a file that had your keys is the one that agents see | New |
| 3b | What the language servers know, as commands: diagnostics as a list that says whether it is fresh, settled, or not known; a file that an agent changed is read again; go to definition, references, and the symbols of a file | New |
| 3c | Live links, each a thin translation of the data of 3a and 3b with no logic of its own: Claude Code gets your selection live, as in `kea-v1` (it opens files with `kea edit`); then Pi, with an extension that `kea guide pi` writes (built). Built before the plugins of milestone E, in a part of its own, by a decision of Oladayo (25 December 2026: "okay to 2 but then it means we would have an integration for claude and another one for pi"). So what differs for each agent is only the way in. If a part of one link would have to be written again for another, it belongs in the core | New |
| 4a (built) | One command panel for Kea's actions and Neovim's commands; `:` opens it in an editor, a key of Kea's anywhere. A small search field in the pane for `/` and `?`, with the number of matches. `:q`, `:wq`, `:x`, `ZZ`, `ZQ` close the pane, and unsaved text asks first | Replace. Ranges, history, Tab completion, and the live preview of `:s` stay Neovim's own work |
| 4b (built) | Messages as a box in the corner of the pane, in plain words, their history as a plain list, one simple form for every question, the card for a file that changed on disk, progress of a language server in the footer | Replace |
| | (Built.) The editor's setup from inside Kea: open it, and restart the editor after a change | New |
| 5 (built) | Splits, tabs, close, and `Ctrl+W` act on Kea's panes and tabs, with commands for your own mappings. Help is a page in a pane, and `:terminal` a terminal pane | Replace |
| | The picker, first part: one window of Kea's to pick anything, with files (the last opened first) and a choice (`vim.ui.select`, `vim.ui.input`). A source only gives rows and says what Enter does; listing and matching run in the server; agents get the same sources by a command | Replace |
| 4c (built) | One card at a word, for `K`, a mouse that rests, and the diagnostics: what is wrong, what fixes it, and what the language servers say | Keep, Kea draws |
| 4d (built) | The arguments of a function while one types them, in the same card, above the line | Keep, Kea draws |
| 4e (built) | Completion menu at the word, below the line, with its documentation beside it | Keep, Kea draws |
| | (Built: the search behind it, for files and for text in all files, with `kea pick`. The window too: the panel finds files and text, with the file beside the list. And its second part: symbols, diagnostics, the quickfix and the location list, and the changed files of Git.) | Replace |
| (built) | The files of a folder: `oil.nvim`, which the starting setup file has as lines that you can switch on, with Kea's icons, colours, and questions. Kea's own file tree is set aside (Oladayo, 26 December 2026: "Let's pack aside file tree for now. Let's just use oil and make sure it is \"styled\"") | Keep, Kea draws |
| (built) | Finer colours for a language that Neovim has no parser for: one quiet offer, and Kea gets them after a yes | New |
| 4f (built) | Key hints with your own mappings | Keep, Kea draws |
| 4g (built) | Comments on lines, for an agent: written beside the lines and on the page, sent together | Keep, new look |
| 4h (built) | In the text: the words of an error behind its line, inlay hints, the mark of a wrapped line. `listchars`, hidden text, and the text of plugins were right in the cells of Neovim | Keep, Kea draws |

Left out: the status line, the tab line, the command-line window (`q:` opens the command panel with its history), and a screen of its own for the message history.

Each part has its commands and its state for agents. Around these come the settings page (when the panel and the form exist) and the Markdown page.

Step 3 comes first (Oladayo, 25 December 2026: "what about the integration of the editor with the agents? is that built? how do the agents become aware of what is going on in the editor? can they get diagnostics information too??"): agents are the point of Kea, and it is data that Neovim has already, with nothing to draw. The picker is Oladayo's idea of the same day: "i would even have it as an idea of pcikers, cos you could then reuse it to pick anything? word search files, etc etc".

**You can try:** read and edit code in a project with two repositories, one of them on the PC.

**Done when:** no row of the table above is still Neovim's, Kea's own Neovim setup is good without a change (Oladayo, 25 December 2026: "kea's own separate neovim config, and not use plugins tht compete with kea"), your changes to it work, the `:split` family and `Ctrl+W` work as you expect, and it is at least as fast as `kea-v1` by the same timing tool.

## E. Plugins

The plugin host, the manifest with what a plugin may do, live reload, views in the three places, and the ready parts (code, diff, lists). `kea guide` teaches an agent to write one. One real plugin proves it: a pull request watcher, written by an agent inside Kea. The link for Claude Code is in the core (decision 12). Claude Code, Pi, and Codex themselves always run as they are, in a terminal pane, and Kea never replaces them.

The main idea is that an agent builds plugins while Kea runs, from inside Kea. In Oladayo's words: "I should be able to use Kea to build Kea." So the manifest, the errors, `kea guide`, and the documentation are written for an agent that has never seen Kea.

From the trials: Node brought by Kea, the two layers around a plugin, and the scheduled check for Node's security releases. A program that needs its sign-in, such as `gh`, runs by whole command lines from the manifest ([decision 13](decisions/13-what-a-plugin-may-run.md)), and Kea asks nothing ([decision 14](decisions/14-no-question-for-plugins.md)).

| Step | What one can do after it |
| --- | --- |
| 1 (built) | Plugins with commands only: `kea plugin new hello`, then `kea hello greet Ada`. An agent reads the error of a broken one. No plugin reaches anything outside its folder: [Plugins](plugins.md) |
| 2 (built) | A plugin says in `plugin.json` which command lines it runs, such as `gh pr list --repo {repo}`, and if it needs the network. It gets exactly that, and Kea asks nothing. A project can turn a plugin off |
| 3 (built) | A plugin keeps its state, works by itself, and tells the person something. A new version takes over without a gap, and when it is broken, the last good one goes on. `kea guide plugin` teaches an agent |
| 4 (built) | Kea gets the Node for plugins by itself. A plugin says something in the footer, for all projects or for one, and can bring a mod for Claude Code. `plugins/claude-week` shows how much of the weekly Claude limit is left |

Much later, by Oladayo on 26 December 2026: a panel for agents that Kea draws itself. Nothing prepares it now.

**You can try:** tell an agent in a pane what you want, and watch the plugin appear.

**Done when:**
- Oladayo says a wish to an agent inside Kea, and the plugin appears. The pull request watcher is built that way;
- an agent does the whole round from inside its pane with `kea` commands only (make, load, read the error, look at the view, change), and Kea asks the person nothing;
- Claude Code, Pi, and Codex can each write a small plugin that works;
- a broken plugin harms nothing, and the agent can read why;
- the pull request watcher works from the command line with no view open.

## F. Machines that work together

Servers as clients of each other, messages between panes with a receipt, a way to limit what another machine may do, and projects that use agents on another machine, shown together ([decision 18](decisions/18-one-owner-and-helpers.md)). Kea asks for no permission ([decision 17](decisions/17-no-permissions-between-your-machines.md)).

**You can try:** an orchestrator on the Mac asks one on the PC for its state and gets the answer.

**Done when:** an agent starts a worker on the other machine, gives it work, and hears that it is done, with no line in any settings; an agent of a limited machine cannot read a screen or type through Kea; and a message to a sleeping machine is reported as not delivered.

## G. Your daily tool

Resume after a reboot, install and update on both machines, a diff plugin, polish, and speed. The `dev` profile becomes the normal one, and `kea-v1` is retired.

**You can try:** a full week in Kea, without Rex and without `kea-v1`.

**Done when:** you say so.
