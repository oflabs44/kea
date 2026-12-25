# Agents in Kea

An agent is a program in a terminal pane, and it can do all that a person can. Two things help it: it knows which `kea` is the one of its pane, and `kea guide` tells it how to work with panes and files.

## What a program in a pane gets

| Variable | Meaning |
| --- | --- |
| `KEA_BIN` | The path of the `kea` that belongs to the server of this pane, on the machine of the pane |
| `KEA_GUIDE` | The command that prints the guide for agents, as a shell takes it: `/…/bin/kea guide` |
| `KEA_PANE` | The pane and its worker, such as `5@3fa9c1d2`. A command without a pane takes this one. A Neovim has none, because several panes can share it |
| `KEA_PROFILE` | The profile of the server |
| `PATH` | That of your login shell, with the folder of `KEA_BIN` first. It has only `kea` in it |
| `TERM`, `COLORTERM`, `TERM_PROGRAM` | `xterm-256color`, `truecolor`, and `kea` |

- **`"$KEA_BIN"` is the sure way.** The startup files of a shell can put another folder first on the `PATH`, and then a plain `kea` is another program.
- **After an update,** `KEA_BIN` leads to the new `kea` when the new server has started, also in the panes from before.

## How an agent learns of it

`kea guide` prints a short guide, made from the commands of the server. In a pane, it says which one that is. Every agent can find it: `env` shows `KEA_GUIDE`. Kea sends no text to an agent by itself. These are the ways to tell one at its start:

- **Claude Code: run `kea guide claude` once on each machine.** After that, each Claude Code that starts in a new pane knows, also one that you type in a shell. The command writes a small plugin for Claude Code into the state folder of the profile, and names it in the settings file, as below. When you have a settings file, the command does not change it, and prints the line to add. Your own setup of Claude Code stays as it is. It needs Claude Code 2.1.280 or later. After an update of Kea, run it again: the text can be new. **First update each `kea` that is installed on the machine:** an older one cannot read a settings file with `[env]`, and then its `kea machine list` and `--on` fail.
- **Pi has no such way.** No variable names one more folder for it. So the entry for Pi in the list of a new pane has the sentence, with `--append-system-prompt`. A `pi` that you type has only `KEA_GUIDE`. A `keys.toml` from before does not have it, and Kea never changes that file:

  ```toml
  [[new_pane]]
  key = "p"
  name = "Pi"
  command = ["pi", "--append-system-prompt", 'You run in a pane of Kea, a development environment that you can drive. Run "$KEA_BIN" guide before you open panes or files. When the person says this, here, or the selected code, "$KEA_BIN" editor show has what they see.']
  ```

- **Codex:** `codex -c 'developer_instructions=…'` with the same sentence. This takes the place of `developer_instructions` in your own Codex settings, and Codex calls `-c` deprecated. It is not tried.

## What an agent sees of your editor

Say "this function", "here", or "the selected code": the guide tells the agent to ask what you see.

- `kea editor show`: the file, your cursor, the lines on your screen, and what you selected with its text. It is the editor pane that had your keys last, also while you type to the agent in a terminal.
- `kea editor show` and `kea capture` also say what the editor asks you, with the choices. `kea editor answer` answers it, but the guide tells an agent that your questions are yours.
- `kea editor messages`: what the editor said, as `:messages` has it.
- `kea editor read`: the text as it is now, also what you did not save. `--first` and `--last` choose lines, `--file` another file that is open.
- `kea events`: a line when you go to another file or select something, once it rests.

It moves nothing for you. In the middle of a command, or at a question of Neovim, the agent hears that it must try again. Details: [the protocol](protocol.md#what-agents-see-of-an-editor).

## Variables for every pane

They are in `settings.toml` of the profile, on the machine where the panes are. `kea server show` names the file. Kea does not know what they are for.

```toml
[env]
EDITOR = "nvim"
CLAUDE_CODE_PLUGIN_DIRS = { add = "~/.local/state/kea-dev/claude-plugin" }
```

- A text sets the variable. `{ add = "…" }` puts one more entry at the end of what your login shell has there, with a `:` before it. Kea replaces nothing in the text: Claude Code itself knows the `~`.
- A change applies to the next program that starts.
- What belongs to the terminal or to Kea, such as `TERM` or `KEA_PANE`, cannot be set here: the program starts without it, and a notice names it. `--env` of a command wins.
- When the file is wrong, programs start with the last good variables that the server read. After a restart of the server there are none. A notice names the line, and never shows what is there.
- A startup file of your shell runs after this. One that sets the same variable must keep what is there. An `env` block with the same variable in the settings of Claude Code replaces it for Claude Code (seen with Kea v1).
