# Plugins

A plugin adds commands to Kea. You write it in TypeScript, and it works at once, with no restart. This page is all that you need. Views, access to anything outside, and saved state are not built yet.

## Make one

```text
kea plugin new hello            writes a small one that works, adds it, and runs it
kea hello greet Ada             Hello Ada
kea plugin load hello           after each change of its files
kea plugin list                 each one: starting, running, or broken and why
kea plugin add ./tools/size     one from any other folder. The files stay there
kea plugin remove hello         stops it and forgets it. The files stay
```

`plugin new` says where it wrote the folder. It has two files.

`plugin.json` says which commands there are:

```json
{
  "name": "hello",
  "about": "Says hello",
  "commands": [
    {
      "name": "greet",
      "about": "Greet somebody",
      "args": [
        { "name": "who", "type": "text", "about": "Their name" },
        { "name": "times", "type": "number", "about": "How often", "optional": true },
        { "name": "loud", "type": "flag", "about": "In capital letters" }
      ]
    }
  ]
}
```

`background.ts` exports one function for each command, with the same name:

```ts
export function greet({ who, times = 1, loud }: { who: string; times?: number; loud?: boolean }) {
	const text = `Hello ${who} `.repeat(times).trim();
	return loud ? text.toUpperCase() : text;
}
```

- **What it returns is the answer.** A text is printed as it is, and anything else as JSON. The function can be `async`. With `--json`, the caller gets `{"text": "..."}`. An answer is the plugin's words and not Kea's, also when it looks like a message of Kea.
- **An argument** is a `text`, a `number` (whole, from 0 on), or a `flag`. An optional one is given by its name: `kea hello greet Ada --times 2 --loud`. Kea checks them before your code runs.
- **Names** have small letters, digits, and `_`, that of a plugin `-` in its place. A plugin cannot have the name of a command of Kea, such as `pane`. When a later Kea gets a command with the name of your plugin, Kea's wins, and `plugin list` says so.
- **TypeScript** is what Node runs by itself: types, but no `enum`. An import of your own file ends in `.ts`. Packages must be in `node_modules` in the folder before you load. Kea installs nothing.
- **An `about`** is one line of at most 200 characters, because `kea --help` and `kea guide` show it in full.

## When it is broken

The error has the file, the line, and the column. Mend it, and load it again:

```text
$ kea plugin load hello
kea: hello does not start: background.ts:2:19: SyntaxError [ERR_INVALID_TYPESCRIPT_SYNTAX]: Expression expected
```

- **A failed load stops the plugin,** also when it was good before. This will change: then the last good version goes on.
- **When a command throws,** only that call fails, and the caller gets the message with its place.
- **When the process ends or hangs,** the plugin is broken until the next `plugin load`. Kea never starts it again by itself.
- **Right after a start of the server,** `kea hello greet` waits until the commands of all plugins are known, for at most 2 seconds. When a disk is slower, the answer is that there is no such command. Windows do not wait.
- **To look at a value,** return it or throw it. What `console.log` prints goes nowhere.

## What it can reach

Nothing outside. Each plugin runs in a process of its own in a sandbox: no network, no files but its own folder (which it can only read), no other program, no signal to another process, and none of your variables. What it keeps in memory is gone after each load.

- **On Linux** Kea needs `bwrap` (the package `bubblewrap`), on macOS it uses `sandbox-exec`. Without a sandbox, no plugin runs, and the error says why. On macOS, a plugin can still learn the names of the user, the machine, and its network cards. Only Node's own switch hides the names in `/`, and whether a path exists. Not tried there: Mach services, shared memory, and native add-ons, so add only plugins whose author you trust.
- **A socket in the folder of a plugin** is the one weak place on Linux: the sandbox of the system would let the plugin reach it, and only Node's own switch refuses. So add no folder that has sockets, such as `~/.ssh`.
- **Only the folder that you added runs.** When it becomes a link to another one, the plugin does not load.
- **Only what somebody added runs.** Kea never looks for plugins in a project, so a project that you clone starts none.
- **An agent can add a plugin too.** Kea asks you nothing about it. Later, `plugin.json` says what a plugin needs from outside, and it gets only that ([why](decisions/14-no-question-for-plugins.md)).

| Limit | |
| --- | --- |
| To start, with the reading of its files, and to answer a call | 10 seconds, and 30 seconds. Then the plugin is ended |
| Arguments, and an answer | 64 KB, and 1 MB |
| Calls at once | 100. The next one is refused |
| Plugins | 32 |
| Memory for JavaScript values | 256 MB |

**Not limited yet:** the processor, and memory outside of JavaScript values, such as a large `Buffer`. A plugin that wants to can make the machine slow until it is removed.

## Node

Plugins need Node 26. Kea does not get it by itself yet. Unpack the download for your system from <https://nodejs.org>, so that `node/bin/node` is in the state folder of the profile, such as `~/.local/state/kea-dev/node/bin/node`. The error of `plugin load` names the folder. Kea never uses the Node on your PATH.
