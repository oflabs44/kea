# Kea

An agentic developer environment: a server that keeps your projects, terminals, editors, and agents running, and a native app that shows them, from any of your machines.

Everything a person can do in Kea, an agent can do too, with the same commands.

- [Architecture](docs/architecture.md): what it is and how it is built
- [Milestones](docs/milestones.md): the steps, A to G
- [Plugins](docs/plugins.md): how to write one
- [References](docs/references.md): the projects we learn from

## Install

After `mise trust && mise install` (below):

- **Linux:** `mise exec -- just install` puts `kea` and `kea-app` into `~/.local/opt/kea/<version>`, points `~/.local/opt/kea/current` at it, and adds Kea to the app launcher. It restarts a server that runs; the programs in the panes go on. An open window stays the old version until you open it again. It removes the versions before, but not one that a program still runs from: that one goes at a later install.
- **macOS:** `mise exec -- just bundle` makes `target/bundle/Kea.app`, signed with the certificate "Kea Local Signing" when the keychain has it. Kea v1 is also named `Kea.app`, so do not copy this one over it. To update, quit Kea, replace the app, run `Contents/MacOS/kea server stop` inside it, and open it again.

The window starts the server of this machine if none runs. It gets the environment of your login shell for the programs in its panes, but the window itself has the short one of the desktop. So set `KEA_PROFILE`, `XDG_STATE_HOME`, or `XDG_CONFIG_HOME` for the whole desktop, not only in a shell's startup files.

## Build and run

You need [mise](https://mise.jdx.dev). It installs the Rust, Zig, and `just` versions that `mise.toml` pins. The first build downloads the source of Ghostty's terminal library and builds it with Zig, which takes one to four minutes more. Zig downloads five packages for it (uucode, Highway, Wuffs, translate_c, and aro), checks them by the hashes in the library's `build.zig.zon` files, and keeps them in `~/.cache/zig`, outside this folder.

```sh
mise trust && mise install
mise exec -- cargo run -p kea -- --help
just check   # every check that CI runs
```

The tests of the editor need a Neovim 0.12 or newer on your `PATH`, and fail without one. `KEA_TEST_NO_NEOVIM=1` leaves them out.

To try the server, start it, and use it from a second terminal. It keeps its state in `~/.local/state/kea-dev`.

```sh
mise exec -- cargo run -p kea -- serve
mise exec -- cargo run -p kea -- --help             # with every command of the server
mise exec -- cargo run -p kea -- project open .      # makes a project of this folder, or goes to it
mise exec -- cargo run -p kea -- project new shop   # with its orchestrator, and a README in ~/kea/shop
mise exec -- cargo run -p kea -- tab new shop
mise exec -- cargo run -p kea -- project list
mise exec -- cargo run -p kea -- project show shop
mise exec -- cargo run -p kea -- capture 3          # the screen of pane 3
```

The editor has its own Neovim setup and does not touch yours. [The setup of the editor](docs/editor-setup.md) says where it is and what Kea sets. [The settings of the window](docs/settings.md) lists fonts, sizes, the cursor, and more. To try it with nothing from before, use another profile for the server and each command, such as `KEA_PROFILE=apart`.

The window shows the projects, their tabs, and the panes of one tab. It begins with the first tab, or with the one that has the pane whose number you give. It starts the server if none runs, with the `kea` beside it. Without a project, it has two buttons: "New project", also with Enter, and "Open a folder". The command panel has both.

```sh
mise exec -- cargo run --release -p kea-app -- 3
```

To try a worker, the process that keeps programs running, start one and connect to it from a second terminal. It shows a shell, and you type whole lines. End the second command with `Ctrl+C` and run it again: the shell goes on.

```sh
mkdir -p /tmp/kea-try && mise exec -- cargo run -p kea -- worker --state /tmp/kea-try --project try --machine 00112233445566778899aabbccddeeff
mise exec -- cargo run -p kea --example try-worker -- /tmp/kea-try/socket 00112233445566778899aabbccddeeff
```

The worker ends after 10 seconds if nothing connects, and when the shell ends (`exit`).

## Status

Milestone A, the four trials, is done: see [the decisions](docs/decisions/). Milestone B, the server without a window, is in progress. The earlier version is in the repository `kea-v1`.
