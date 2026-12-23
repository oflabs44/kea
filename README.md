# Kea

An agentic developer environment: a server that keeps your projects, terminals, editors, and agents running, and a native app that shows them, from any of your machines.

Everything a person can do in Kea, an agent can do too, with the same commands.

- [Architecture](docs/architecture.md): what it is and how it is built
- [Milestones](docs/milestones.md): the steps, A to G
- [References](docs/references.md): the projects we learn from

## Build and run

You need [mise](https://mise.jdx.dev). It installs the Rust and `just` versions that `mise.toml` pins.

```sh
mise trust && mise install
mise exec -- cargo run -p kea -- --help
just check   # every check that CI runs
```

## Status

Milestone A, the four trials, is done: see [the decisions](docs/decisions/). Milestone B, the server without a window, is in progress. The earlier version is in the repository `kea-v1`.
