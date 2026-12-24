# Kea

An agentic developer environment: a server that keeps your projects, terminals, editors, and agents running, and a native app that shows them, from any of your machines.

Everything a person can do in Kea, an agent can do too, with the same commands.

- [Architecture](docs/architecture.md): what it is and how it is built
- [Milestones](docs/milestones.md): the steps, A to G
- [References](docs/references.md): the projects we learn from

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
mise exec -- cargo run -p kea -- project new shop --folder .
mise exec -- cargo run -p kea -- tab new shop
mise exec -- cargo run -p kea -- project list
mise exec -- cargo run -p kea -- project show shop
mise exec -- cargo run -p kea -- capture 3          # the screen of pane 3
```

To try the editor apart from your own Neovim folders, set them in the profile of an empty home, and start the server with nothing else in its environment. What the login shell sets wins, so it is not enough to set them for `kea serve`. Give each later command the same `env -i HOME="$T"` and `KEA_PROFILE`. `:echo stdpath('data')` in the editor shows whether it worked.

```sh
T=/tmp/kea-apart; mkdir -p $T/bin && ln -sf "$(command -v nvim)" $T/bin/nvim
echo "export PATH=$T/bin:/usr/bin:/bin XDG_CONFIG_HOME=$T/config XDG_DATA_HOME=$T/data XDG_STATE_HOME=$T/state XDG_CACHE_HOME=$T/cache" > $T/.bash_profile
env -i HOME="$T" SHELL=/bin/bash PATH=/usr/bin:/bin KEA_PROFILE=apart target/debug/kea serve
```

The window shows the projects, their tabs, and the panes of one tab. It begins with the first tab, or with the one that has the pane whose number you give. The server must run.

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
