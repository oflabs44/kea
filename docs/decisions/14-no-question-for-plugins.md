# 14. Kea asks nothing about a plugin

Decided by Oladayo on 26 December 2026: "i dont want it to ask me anything! a plugin is write once reuse many times, asking me everytime doesnt make any sense for ui ux". Then: "there is and wont be other people plugins in kea. it is MY ADE", and about the list: "lets keep the permissions list for now, when i dont like it we can remove". It changes [record 13](13-what-a-plugin-may-run.md), point 1: the lines stay, the question goes.

## Decision

Point 1 is the decision. The list and the sandbox stay for now, against mistakes. They are in one place in the code, so that they are easy to take out.

1. **`plugin.json` says what the plugin needs:** network, files, command lines, panes. To add or load the plugin gives it exactly that, at once, also when an agent does it. No window asks, at a load or at a call.
2. **The sandbox holds it to that list.** What the list does not have fails, and the error names the line to add.
3. **One can always read it.** `kea plugin add`, `load`, and `list` say in plain words what a plugin may do.
4. **A list grows only by a command.** Kea keeps the list of the last `add` or `load`. When the server starts and the file asks for more, such as after a `git pull`, that plugin does not start. The error says what is new, and `kea plugin load` takes it.

## Why this is enough

- An agent in a pane runs under the account of the person and can do all of this without a plugin. A question for its plugin protects little.
- A question that comes often is answered without reading.
- The list still stops mistakes: a plugin that shows pull requests cannot delete files.
- Point 4 is for the one way where nobody did anything: a folder that changed on the disk.

## What it costs

- **Kea is not built for plugins of strangers.** Who adds one is responsible for it. A project that you clone still starts none.
- **An agent whose own program asks before each command** can go around that with a plugin, when `kea` is allowed there as a whole. It can do the same with a new terminal pane today.
- Network and files together can send files out. The list says both, and nothing more warns.
