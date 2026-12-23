# 1. The view engine and the plugin host

Trial 1 of milestone A, 2026-12-23, on the PC (Linux 7.3, Node 26.15.0, Rune at kea-v1's revision), with the sandbox also run on the Mac (macOS 27.2.1, Node 26.15.1). Status: **Oladayo decided on 2026-12-23 that the host is Node and that Kea brings its own. The rest, also how a view is written, was recommended by the trial and accepted with the pull request that added this record.** Code: branch `trial-1-plugin-reload`, folder `trials/1-plugin-reload` (see `README.md` in this folder).

## Question

Which engine draws a plugin's view, how is a view written, how does Node run its background part, and which permissions can Kea really enforce?

## What we looked at

| Reference | Answer | Why |
| --- | --- | --- |
| Rune, `rune-psychoscript` | **Copy** the engine, **differ** in the reload | Its own `Script::reload` does not draw the new version first (below) |
| OpenCode, plugin runtime and spec | **Adapt** | Same engine, described views, a manifest with permissions that are off by default. But its background half runs in the app too. Ours runs on the server's machine, in a process |
| React, TanStack Redact | **Differ** | Redact is "an alternative runtime for React apps". Its package offers entries for the browser, a server, and bundlers, and we found none for another renderer (README and package file read, not the source) |
| React's Fast Refresh | **Adapt** the idea, no code | A component whose hooks changed starts again (from knowledge, not looked up) |
| Pi Roam, plugins | **Differ** | Its `server.ts` runs "as trusted code" in the server. We take only the idea that a failed plugin is left out and reported |
| Zed, `node_runtime` | **Adapt** the idea, no code (GPL) | It takes a Node from the PATH if it is new enough, else it downloads a pinned one. We take only the second half |
| Zed, `sandbox` | **Adapt** the idea, no code (GPL) | Also bubblewrap and `sandbox-exec`. It limits the network to named hosts with a proxy outside the cage |

## What we tried

A Rune window gets a view's TypeScript over a socket. A server starts the background part in a process and passes state and commands. Real keys, in a headless desktop. Raw output: `trials/1-plugin-reload/results/`.

**The view: all six points hold.**

- A new version was checked and swapped in 0.4 to 2 ms. The click counter and the half-written text stayed:

```text
{"state":"newest","shows":1,"newest":1,"view_state":{"clicks":2},"fields":{"note":"half written"},"plugin_count":2,"refused":null}
{"state":"newest","shows":2,"newest":2,"view_state":{"clicks":2},"fields":{"note":"half written"},"plugin_count":2,"refused":null}
```

- Nine broken versions (syntax, throws, endless loops, memory, recursion, and two that fail only later) never hurt the app. The last good one stayed, and the error is data: `{"kind":"Syntax","message":"view.ts:27:18: Unexpected token","stage":"Load","version":2}`.
- A view reaches no network, files, processes, or `eval`, and cannot `require` outside its folder. It gets two functions from Kea: call a command, read a field.
- **Rune's own reload is not enough.** It answers `ok` for a version that throws in `render`, and the good one is gone. The newest Rune has the same code. Kea starts the new version beside the old one, gives it the state, draws once, and then swaps.
- **Rune's time limit is for one call, not for a frame.** 60 short timers held the window for 219 ms with the default. With a budget of 4 ms per round, no round took more than 30 ms.

**How a view is written: TSX.** Rune turns it into its own elements, with no build step. The test view as TSX passed `keep` and all nine broken versions in a real window, with and without hooks.

- *Works:* components, props, children, fragments, spread props, conditions, lists with keys, `import type`.
- *An error that names the cause:* `<div>`, `<button>`, `<input>`, `onClick`, `className`, `style`, `ref`, class and async components, and `import ... from "react"` (`module not found: "react"`). Rune's release build only logs a wrong property, so Kea turns on `strict_props`.
- *No error:* a list without keys, and a throw in an event. The throw is only in the log.

**A small `useState` of our own** is 70 lines of script plus 5 of Rust (`src/hooks/entry.js`). A value belongs to the component's name, its key, and the number of the hook. After a new version came:

| The new version | The state |
| --- | --- |
| Same hooks; one added or removed at the end; a list in another order, with keys; the component moved | kept |
| A hook added in front; hooks of different types swapped; the component renamed | that component starts again |
| Two hooks of the same type swapped | **each gets the other's value, with no error** |
| A list without keys in another order | **the value goes to the wrong row** |
| A `Map` or a `Date` as value | **becomes `{}`** |

**Two fresh agents, one page.** Claude Code (Opus 5.6) and Pi (GPT-5.6 Sol) each wrote a pull request list with a filter field and a button that hides the drafts, twice with each guide. They had the guide, the plugin's state, and a command that loads the view and prints the error.

| | TSX as it is | TSX with `useState` |
| --- | --- | --- |
| Views that passed all 8 checks | 4 of 4 | 4 of 4 |
| Used `useEffect` or imported `react` | 0 | 0 |
| Used `useState` when the guide did not name it | 0 | |
| State kept over a reload | 4 of 4 | 4 of 4 |
| Lines | 59, 64, 83, 85 | 54, 55, 77, 77 |
| Time | 32 to 39 s | 31 to 44 s |

All eight made the same single mistake, `<box grow>`: `grow must be a number, got boolean`. It was our guide's fault, and each agent fixed it alone from the error. The task was small, with one value to keep, so it does not show how agents do with state in many components.

**The background part, in Node with both layers.** Killing it changed nothing on the screen; it was back with its state. A new version took over from the old one. A broken version left the old one running, and the error is data. The same with each layer alone and with none.

**What each layer enforces.** Layer 1 is Node's `--permission`. Layer 2 is the cage: bubblewrap on Linux, `sandbox-exec` on macOS. Everything was forbidden. "Reached" means that the plugin got through.

| The plugin tries | Plain Node | Layer 1 | Layer 2 | Both | macOS, both |
| --- | --- | --- | --- | --- | --- |
| Network: HTTP, TCP | reached | stopped | stopped | **stopped** | **stopped** |
| Network: UDP, a DNS question | reached | stopped | stopped | **stopped** | **stopped** |
| Network: a Unix socket | reached | stopped | stopped | **stopped** | **stopped** |
| Network to one host only | reached | no such switch | no such rule | **a promise** | **a promise** |
| Read a file | reached | stopped | stopped | **stopped** | **stopped** |
| List a folder, write a file | reached | stopped | stopped (1) | **stopped** | **stopped** |
| Read through a link in the plugin's folder | reached | **reached** | stopped | **stopped** | **stopped** |
| Read and write with `node:sqlite` | reached | **reached** | stopped (1) | **stopped** (1) | **stopped** |
| Static import of a file | reached | stopped | stopped | **stopped** | **stopped** |
| Run a program | reached | stopped | stopped | **stopped** | **stopped** |
| Start a child Node | reached | stopped | runs, inside | **stopped** | **stopped** |
| Worker thread without the switches | reached | stopped | runs, inside | **stopped** | **stopped** |
| Native code: addon, `process.dlopen`, `node:ffi` | reached | stopped | runs, inside | **stopped** | **stopped** |
| `process.binding`, loader hooks, inspector, WASI | reached | stopped | runs, inside | **stopped** | **stopped** |
| Signal another process, open its debugger | reached | **reached** | stopped | **stopped** | **stopped** |

The macOS column is the Mac agent's run of the same probe with both layers. There too, layer 1 alone leaked the link, the signal, and the debugger, and layer 2 alone let native code and Node's inner doors start but kept them inside. On macOS, Node did not need to list the folders above the plugin. Bun did.

"Runs, inside": it starts, but it could not read the forbidden file (checked for the child, the worker, the addon, and `process.binding`).
(1) A write works, but only in the cage's own memory. Nothing reached the disk.

- **Layer 2 is the wall.** Node's documentation says that layer 1 "does not provide security guarantees in the presence of malicious code", and names the link, `node:sqlite`, and the debugger as known gaps. The run confirms all three.
- **Layer 1 is still worth it.** It costs nothing, closes doors that the cage leaves open inside, and gives an error that an agent can act on: `Use --allow-net to manage permissions`.
- **With programs allowed, layer 1 no longer protects files:** `cat` read the secret. With both layers, `cat` ran and could not see the file.
- **Landlock** (documentation only) needs no extra program and no user namespace. It hides nothing, it only refuses. It covers TCP from version 4 of its interface, signals from 6, Unix sockets from 9, and UDP only from 10, so older kernels leave gaps. Bubblewrap covers all of them today.

**Start and memory**, with Bun measured in the same minute (second of two runs, both in `results/measure.txt`):

```text
│   │ runtime         │ start (median of 11) │ slowest │ 1 plugin │ 10 processes │ 10 in one process │
│ 0 │ bun             │ 15 ms                │ 19 ms   │ 25.1 MB  │ 123.8 MB     │ 25.2 MB           │
│ 2 │ bun in the cage │ 25 ms                │ 27 ms   │ 25.3 MB  │ 125.7 MB     │                   │
│ 3 │ node            │ 36 ms                │ 38 ms   │ 29.7 MB  │ 259.2 MB     │ 33.8 MB           │
│ 4 │ node, switches  │ 36 ms                │ 43 ms   │ 29.7 MB  │ 259.3 MB     │                   │
│ 5 │ node, cage      │ 44 ms                │ 49 ms   │ 30.1 MB  │ 261.3 MB     │                   │
│ 6 │ node, both      │ 44 ms                │ 47 ms   │ 30.0 MB  │ 261.1 MB     │                   │
```

Memory is Pss: shared pages count once. Four sets of V8 memory flags saved at most 3 MB of 259.

**Compared and not chosen** (first round):

| | Why not |
| --- | --- |
| Bun 1.3 | No permission switches, so only one layer. Oladayo prefers the runtime with more years of use |
| Deno 2.9 | 20 ms, 41.8 MB for one, 159.2 MB for ten. A static `import` read a forbidden JSON file, and an allowed program was outside its sandbox |
| Script engine without a window | 1 ms, 5.8 MB. No packages, and Kea must write each function (network, files) itself. It stays the engine for views |

**TypeScript in Node** is stable since 24.12. Node removes the types and checks nothing. Not possible: `enum`, parameter properties, namespaces with code, decorators, `.tsx`, and an import without `.ts`. The error names the reason: `TypeScript enum is not supported in strip-only mode`. `tsconfig.json` is ignored.

## Decision

1. **View engine: `rune-psychoscript`**, with Kea's own swap, 50 ms per call, 4 ms per round, 16 MB. Text fields belong to the app, not to the script.
2. **How a view is written: TSX as Rune has it, without hooks** (recommended). State is a variable at the top of the file, and two functions hand it over at a reload. The agents did equally well both ways, so hooks bring a cost and no gain that we could measure. `useState` can come later without breaking a view, if real plugins need state inside many components.
3. **Plugin host: Node, one process per plugin, with both layers.** The cage is per process, so shared processes would share permissions and crashes.
4. **Node 26, and Kea brings it** (decided by Oladayo: "yes lets bring our own node"). 26 is the first long-term version whose switches stop the network: with 22.24 and 24.22 the plugin reached it. Kea downloads one pinned version from nodejs.org into its own folder at the first plugin, checks it against a checksum that is built into Kea, and never looks at the PATH. A new Kea release brings a new Node. A scheduled check looks at Node's security releases, and a fix for the pinned version starts a new Kea release, so nobody has to remember it. The cost: Kea must release when Node has a security fix.

   | Way | Why or why not |
   | --- | --- |
   | The user's `node` on the PATH | It differs by how Kea starts. On this PC: 26.15.0 in a shell, 26.13.1 with a plain PATH. An update for another project can break a plugin |
   | A path in the settings | Work for the person on each machine, and it breaks when `mise` or `nvm` removes that version |
   | **Kea downloads a pinned one** | The same everywhere, also without a screen. About 35 MB once, 146 MB on the disk. Needs the network once |
   | Kea ships one | The same, but each download and update of Kea grows by about 35 MB, also for people without plugins |

   When it is missing, plugins stay off, the rest of Kea works, and `kea` says: *"Plugins need Node 26.15.1, and Kea could not download it: no network. Kea tries again at the next start. To do it by hand, put node-v26.15.1-linux-x64.tar.xz in <folder>."* "Too old" cannot happen, because Kea picks the version.
5. **Packages:** they live in the plugin's own `node_modules`, which the cage shows read only. Whoever writes the plugin, a person or an agent, installs them before it loads, with install scripts off. Kea never installs at load time. Links inside the folder work (pnpm's layout). A store outside the folder does not, and packages with native code or TypeScript sources do not.
6. **What Kea may promise,** where the cage works:
   - *Network off, files off, no programs of the machine:* **enforced.**
   - *Network on* means all of the network. A limit to one host is **a promise**. A proxy outside the cage could enforce it later, as Zed does. Not tried.
   - *Programs on:* they stay in the cage. But a useful one, such as `gh`, needs the network and its login file, and then the plugin has them too.
   - *Control of panes* is **full trust**: who can type in a terminal can do everything.
   - Without a cage, everything is a promise, and Kea says so.

## What it costs

- **Without hooks:** a value that is not in both `saveHotState` and `loadHotState` is lost at a reload, with no error. State for each row of a list needs an object by key, written by hand.
- **With hooks, if chosen:** 75 lines in Kea that wrap a function inside Rune (`__rune_jsx`), which Rune does not document and can change. More rules for an agent: only at the top of a component, plain data, keys. A component inside Rune's memoised lists (`ui.each`) loses its state. And `useState` invites the rest of React (`useEffect`, `useMemo`), which is not there.
- With both, the new version starts beside the old one and gets the state before its first picture. When that picture fails, the old version still has its own.
- **About 26 MB for each more plugin,** against 11 MB with Bun. Ten idle plugins use about 260 MB.
- 44 ms to start, against 25 ms. Nobody will see it: the old version works until the new one is ready.
- **Kea must update Node** when Node has a security release. Node 26 ends in April 2029.
- Two cages. Apple marks `sandbox-exec` as deprecated. Ubuntu can forbid the user namespaces that bubblewrap needs, so Kea must test the cage at start and not assume it.
- `--allow-net` is in "active development". Node prints a warning, and the switch can change in a new major version.
- A command that changes the state while a new version starts can be lost: the new one got the state from before. The product must hold commands during the swap.
- After a late failure, the view goes back to the version before, with the view state from the moment of the swap.
- Rune changes fast (973 commits in three days). Pin the revision.
- A view can move and raise its parts. Kea must clip it to its place, so it cannot paint over a permission question.

## Proposed change to the architecture

Section 8:

- Old: "The first choice for the view engine is **`rune-psychoscript`**, which is in the Rune version that `kea-v1` uses. It is sandboxed, has time and memory limits, keeps the old version when a new one fails, and can hand state over at a reload. **(to prove)**"
  New: "The view engine is **`rune-psychoscript`**. It is sandboxed and has time and memory limits. Kea does the swap itself: a new version starts beside the old one, gets its state, and must draw once before it is shown. Text fields belong to the app."
- Add after it: "A view is **TSX with Rune's own elements**, with no build step. It is not React: there are no hooks and no HTML. State is a variable in the file, and the view hands it over at a reload with `saveHotState` and `loadHotState`. A wrong element or property is an error."
- Old: "The runtime of the plugin host (Bun, or the same script engine without a window) is **(to prove)**. Bun gives packages and the network. The script engine gives a real sandbox."
  New: "The background part runs in **Node, one process per plugin, inside two layers**: Node's own permission switches, and a cage of the operating system around the process (bubblewrap on Linux, `sandbox-exec` on macOS). The cage is what enforces. The switches give clear errors and close more doors. Kea downloads one pinned Node into its own folder and never uses the one on the PATH. Node runs TypeScript that only adds types: no `enum`, and imports end in `.ts`. Packages are in the plugin's own `node_modules`, installed before it loads."
- Old: "Each is off until the person allows it."
  New: "Each is off until the person allows it. Network, files, and programs are enforced by the cage. Where there is no cage, Kea says that they are only a promise. A limit to one host is a promise. Control of panes is full trust, and Kea says so."

Section 3, table: "**Plugin host** | The background part of each plugin" becomes "**Plugin host**, one Node process per plugin, in a cage | The background part of that plugin". In the drawing, "plugin host" becomes "plugin host, one per plugin".

## Not checked

- **Agents with a larger view,** with a wrong start from React, or without a guide. No agent imported `react`, so we do not know if that error is enough. Codex did not run.
- Hooks inside `virtualList`.
- **A package from the registry.** The packages in the check were made by hand. To check, in `trials/1-plugin-reload`:
  `d=$(mktemp -d) && (cd $d && echo '{"type":"module"}' > package.json && pnpm add ms@2 --ignore-scripts && echo 'import ms from "ms"; console.log(ms("2m"))' > a.ts) && host/cage.sh $d --permission --allow-fs-read=$d $d/a.ts` (good: `120000`)
- Kea's download of Node. The official Linux build also needs `libatomic`, and a glibc of 2.28 or newer, so not Alpine.
- Bubblewrap on Ubuntu, and Landlock (both from documentation only).
- The window on macOS. `kea-v1` uses the same Rune there.
- Limits on the CPU time and memory of a background process, and the clipping of a view.
