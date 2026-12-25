# Agents in Kea

An agent is a program in a terminal pane, and it can do all that a person can. Two things help it: it knows which `kea` is the one of its pane, and `kea guide` tells it how to work with panes and files.

## What a program in a pane gets

| Variable | Meaning |
| --- | --- |
| `KEA_BIN` | The path of the `kea` that belongs to the server of this pane, on the machine of the pane |
| `KEA_PANE` | The pane and its worker, such as `5@3fa9c1d2`. A command without a pane takes this one. A Neovim has none, because several panes can share it |
| `KEA_PROFILE` | The profile of the server |
| `PATH` | That of your login shell, with the folder of `KEA_BIN` first. It has only `kea` in it |
| `TERM`, `COLORTERM`, `TERM_PROGRAM` | `xterm-256color`, `truecolor`, and `kea` |

- **`"$KEA_BIN"` is the sure way.** The startup files of a shell can put another folder first on the `PATH`, and then a plain `kea` is another program.
- **When that is another build of this Kea,** it runs the one of the pane in its place. It does not do so when it is asked for another profile (`--profile` or `KEA_PROFILE`), for `serve`, `worker`, and `connect`, or when `KEA_BIN` leads to nothing. So a build that you test, with a profile of its own, stays the one that runs. Kea v1 cannot do this.
- **After an update,** `KEA_BIN` leads to the new `kea` when the new server has started, also in the panes from before.

## How an agent learns of it

`kea guide` prints a short guide, made from the commands of the server. In a pane, it says which one that is. Kea itself does not know agents, so the sentence that sends them to the guide is in your `keys.toml`. A new file has it. Kea never changes a file that exists, so change these two entries there:

```toml
[[new_pane]]
key = "c"
name = "Claude"
command = ["claude", "--append-system-prompt", 'You run in a pane of Kea, a development environment that you can drive. Run "$KEA_BIN" guide before you open panes or files.']

[[new_pane]]
key = "p"
name = "Pi"
command = ["pi", "--append-system-prompt", 'You run in a pane of Kea, a development environment that you can drive. Run "$KEA_BIN" guide before you open panes or files.']
```

The sentence is added to the system prompt of this one start. Nothing in your own setup of Claude or Pi changes. An agent that you start by hand in a shell does not get it.

For Codex, the words are `"codex", "-c", 'developer_instructions=...'` with the same sentence. This takes the place of `developer_instructions` in your own Codex settings, and Codex calls `-c` deprecated.
