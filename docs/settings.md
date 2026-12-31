# The settings of the window

They are in `~/.config/kea-<profile>/settings.toml` (or in `$XDG_CONFIG_HOME`), on the machine where the window is. `<profile>` is `main`, unless you start Kea with another one. The file is yours: Kea writes it only when you change a setting, and when you make a project with another agent or model than the last time ([`new_project`](#all-of-them-with-their-defaults)). Without it, everything has its default.

- **A change applies about a second after you save the file**, in the whole window.
- **A file with something wrong in it changes nothing.** The sidebar names the line, above its foot. While it is hidden, the header at the top does. When the file is wrong as the window opens, the window has the defaults. It can then have no other machines until you open it again, and the sidebar says so.
- **The keys** are in `keys.toml`, beside it. The other machines (`[machines]`, see `kea machine --help`) and [the variables for every pane](agents.md#variables-for-every-pane) (`[env]`) are in this file too. A change of the machines counts when the window opens again. The server of the machine reads the variables from the same file.

**The page** shows all settings of the window with a card that has each change at once: press Cmd+comma, or Ctrl+comma on Linux, or choose "Settings" at the bottom of the sidebar, or "Open the settings" in the command panel (`settings.show`). It is a tab of this window alone: no server and no other window has it.

- **With the mouse:** click what you want. A held plus or minus goes on. "Reset to ..." is there when a value is not the default.
- **With the keys:** Up and Down go to a row, Left and Right change it, and Enter opens a list or takes the next word. Escape closes the page. More keys for the rows are in `[list_keys]`.
- **A step stops at the default,** also when that is between two steps. Any other number between two goes into the file by hand, or with `kea settings set`.
- **It writes this file** as `kea settings set` does: your comments stay. A held button or key writes once, when it is up. While the file has something wrong in it, the page changes nothing, and a click on its first line opens the file at that line.

**To open them in an editor,** choose "Open the settings file" or "Open the keys file" in the command panel, or give `settings.open` and `keys.open` a key. A file that is not there yet is a new one, and nothing is written before you save. Both are files of the machine where the window is. So when the window shows a pane of another machine, it first goes to the first tab of this one, and without any tab here it opens the folder of the settings as a project.

From the command line, for you and for agents:

```sh
kea settings list                 # each one, its value, its default, and what it can be
kea settings get font.size
kea settings set font.size 15     # the comments and all else in the file stay as they are
```

These use the file of the machine where you run them. In a pane of another machine, that is not the file of the window that shows the pane.

## All of them, with their defaults

```toml
# The colours of the whole window: the name of a theme. See below.
theme = "kea-dark"

# Where each new project of this machine gets a small folder with a README.md for its goal, decisions, and notes.
# No code goes there. A whole path, or one that begins with '~/'.
project_folder = "~/kea"

# A row of an editor, as so many times the size of its font (1 to 3), cut to whole points.
line_height = 1.618

# What marks the line with the cursor in an editor, when Neovim's 'cursorline' is on: "none", "gutter" (its
# number), "line" (the band across the pane), or "all".
current_line = "all"

# Less motion: "system" (as the system says), "on", or "off". With less motion, a notch of the
# wheel moves the text at once. On a trackpad, the text follows the fingers either way.
reduce_motion = "system"

[font]
# For code and terminals: a font, or several with commas between them, as in CSS. The first one that is installed
# counts. After yours come JetBrains Mono, which is in Kea, and the Nerd Fonts that have the icons of prompts.
family = "JetBrains Mono"
# In points (6 to 72).
size = 14
# 100 to 900.
weight = 400

[ui_font]
# For the sidebar, the headers, and the pages. This one is in Kea.
family = "Instrument Sans"
# In points (6 to 18). The rows of the sidebar and the bars keep their height, so more does not fit.
size = 14.0

[terminal]
# A row of a terminal, as so many times the size of its font (1 to 3), cut to whole points. Full-screen programs show
# more with less.
line_height = 1.4

[cursor]
# A cursor that is a block: "solid", "outline", "soft", or "underline".
style = "solid"
# Whether the cursor may blink. In an editor it then does, and in a terminal when the program asks for it. It never
# blinks while you type.
blink = false

[sidebar]
# When the window opens. A key shows and hides it too.
show = true

[claude]
# Claude Code in a pane hears by itself which file and lines you select, and sends them to Anthropic with your next message. For this, the server opens a port that only
# programs of this machine with its secret can use. A change counts from the next start of the server, on each machine.
link = true

[pi]
# The same for a Pi in a pane, which sends them to its model. It needs `kea guide pi`. A change counts from the next
# start of Pi: one that runs goes on as before.
link = true

[orchestrator]
# How full the conversation of an orchestrator gets, in percent (5 to 95), before a fresh one takes its place by itself,
# or "off". For the orchestrators on this machine. It needs the plugin `refresh`: see docs/plugins.md.
refresh_at = 60

[new_project]
# What the box "New project" begins with. The window writes your last choice here when the project is made: the agent
# ("claude" or "pi"), and for each agent its own model. A word that the box does not know, such as a model
# that is gone, such as "none", counts as the default. `kea project new` does not look here.
agent = "claude"
# "default" (Claude's own), "opus", "sonnet", "haiku", or "fable".
claude_model = "default"
# "default" (Pi's own), or a model as "provider/id".
pi_model = "default"

[scroll]
# How far the wheel and the trackpad scroll, as so many times the usual (0.1 to 10).
# Not with Ctrl, Alt, or Shift held: there, one notch stays one.
sensitivity = 1
```

## Themes

A theme gives a colour to each role, such as `ink` for text or `failed` for errors. The whole window takes its colours from it: the sidebar, the panel, the code in editors, and the 16 colours of terminals. It has no sizes and no fonts.

```sh
kea theme list                    # those of Kea, and yours
kea theme set kea-light           # writes 'theme' into the settings
kea theme print                   # all colours of the one in use, as a file to start from
kea theme check foggy             # the contrast of each text where it stands
```

In the window, "Change the theme" in the command panel shows each one at once while you go through the list. Enter takes it, and Escape goes back.

**Yours are files:** `themes/<name>.toml`, beside `settings.toml`. Three colours are enough, and Kea makes the others from them:

```toml
surface = "#e6ebec"
ink = "#27343a"
active = "#2f6b78"
```

- **Any colour that `kea theme print` shows can be in it.** Colours of code are under `[code]`, those of programs under `[terminal]`, and those of the word for the mode of an editor under `[mode]`: `normal`, `insert`, `visual`, `replace`, `command`, and `terminal`. Red, green, yellow, blue, magenta, and cyan of the terminal also make the colours of code, of modes, and of states, where the file does not give them.
- **What is chosen or under the mouse has no colour in a file.** Kea makes it for each ground, from `tint` and `ink`, and so strong that one sees it. Without a `tint` it takes `active`, so these grounds have a little of the accent. A theme with neutral grounds, such as `opencode`, names a grey. The thin lines and the quiet text on it follow the same rule. `selected` is only the line of the cursor in an editor, and `selection` is behind selected text.
- **`sidebar`, `selection`, `warning`, and `info`** are made too where a file does not have them. In a dark theme, `floats` counts only when it is clearly brighter than `surface`: what floats has to stand out, and a shadow says little there.
- **`from = "kea-dark"`** starts from all that another theme says, and the file changes some of it.
- **A theme is light** when its `surface` is lighter than its `ink`. A light one needs a dark `white`, because programs write with it. Where a program has one of the 16 colours behind its text, such as the bar of `tmux`, and one could not read it there, Kea draws the text in `surface`.
- **A change shows about a second after you save**, in each open window of this machine. A file that is wrong, empty, or gone changes nothing, and the sidebar says why.
- **The check** fails for a text with a contrast below 3, which a person cannot read. 4.5 is easy to read. It also says how well one sees what is chosen or under the mouse, and names each colour that Kea does not know. Such a colour is left out, and the rest of the theme works.
- A file with the name of one of Kea's themes takes its place.
- The colours that your own setup of Neovim gives to a plugin stay. In a light theme, Kea makes those darker that one could not read.
- **A program that asks its terminal for colours, or for light or dark, hears those of the window.** So one that chooses its look that way, such as Claude Code with the theme `auto`, follows each change. With two windows in different themes, it follows the one that you typed in last.
- **Neovim in the editor** has its `background` from the theme too, unless your own setup sets it.

## Logos of agents

`logos/<agent>.svg`, beside `settings.toml`, is the logo that this window shows for an agent, also for one on another machine. The name is that of the agent in Kea: `claude-code`, `pi`, `codex`, or what `app` says for another one in `kea agent list --json`. Without a file, each agent has the sign of Kea, and Pi its own logo.

- **It keeps its own colours,** and Kea never dims it for an agent that rests.
- **Simple shapes only,** 32 KiB at most: no gradients, styles, scripts, pictures, texts, or movement. An export with "presentation attributes" is right.
- **A change shows about a second after you save.** With a file that is wrong, the usual sign shows, and the sidebar says why.

## The keys

`~/.config/kea-<profile>/keys.toml` has all keys of the window. Kea writes it once, and then it is yours. A change works about a second after you save it, and the sidebar names the line of what is wrong. In your own file from before, add `"N" = "panel.notifications"` for the list of notifications.

**To empty the prompt of an agent,** press Cmd+Backspace on a Mac, or Ctrl+Shift+Backspace on Linux. This key is not in `keys.toml`, as copy and paste are not. It removes what is before the cursor: all of the prompt, also with several lines, when the cursor is at its end. In a terminal without an agent, it sends one Ctrl+U, which empties the line of a shell. A key of yours in `keys.toml` goes first.

**What a key can do,** after the leader (`[leader_map]`) or at once (`[shortcuts]`):

```toml
[leader_map]
"v" = "pane.split direction=right"                      # an action of the window
"r" = "pane rename 'my server'"                         # a command of Kea, as you type it after "kea"
"g" = "theme set kea-light"
"i" = { program = ["npm", "test"], side = "right" }     # a program in a new pane
```

- **An action of the window** has its own name. The command panel shows all actions, and `keys.toml` starts with the usual ones. Some of them are also the name of a command, such as `pane.close` and `tab.new`. Then the action wins: `pane.rename` opens the field in the title. With a space or with arguments, it is the command: `pane rename server`.
- **A command of Kea** is each one of `kea --help`, with its arguments. Quotes keep words together. No shell reads it, so `$HOME`, `~`, and `|` mean nothing special. A command that needs a pane takes the one with the keys, also on another machine, and then the Kea there does it. Where the pane is a choice, such as in `editor restart`, the help says what happens without one. A path starts from the folder of that pane.
- **It says nothing when it worked.** An error is a note in the pane. What a command prints, such as `pane capture`, is dropped: run it in a terminal to read it.
- **Not from a key:** `attach`, `connect`, `events`, `guide`, `machine`, `serve`, `server start`, `server stop`, and `worker` work only in a terminal, and so do the options `--on`, `--json`, and `--profile`.
- **`settings` and `theme`** change the files of the machine where the window is.
- **A program** starts in the folder of the pane with the keys, on its machine. `side` is `right`, `left`, `up`, or `down`, and `right` without it. No shell reads the words: for a pipe, name one, as in `program = ["sh", "-c", "npm test | less"]`.
- **A command that Kea does not have** has its line named in the sidebar, and all other keys work. Any other mistake refuses the whole file, and the keys from before stay.

Only this file counts. No file of a project can give a key something to do.

**The keys in lists** are in `[list_keys]`, one set for the command panel, the pickers, the folders, and the questions of the editor:

| Action | What it does | The key that Kea starts with |
| --- | --- | --- |
| `next`, `previous` | One row down or up | `ctrl+n`, and `ctrl+p` or `shift+tab` |
| `page-down`, `page-up` | Nine rows | `pagedown`, `pageup` |
| `take` | Takes the row | Only Enter |
| `take-beside` | Opens a file in a pane of its own. For all else, as `take` | `ctrl+enter` |
| `look-into` | Goes into the chosen folder. In the other lists, as `next` | `tab` |
| `half-page-down`, `half-page-up` | Four rows | None |
| `first`, `last` | The first or the last row | None |
| `close` | Closes the list, or leaves the question | `ctrl+c`, `ctrl+[` |
| `next-change`, `previous-change` | Goes to the start of a block of changes, with the lines around it. Only in a diff that a plugin shows, as all below | `n`, `N` |
| `next-file`, `previous-file` | The head of a file | `]`, `[` |
| `more-down`, `more-up` | Chooses one more line | `J`, `K` |
| `fold` | Folds the file, or opens it | `z` |
| `viewed` | Says that you read the file, or not any more | `v` |

- **Enter, Esc, and the arrow keys work always,** whatever the file says, so nothing can lock you in. No other key is in the code.
- **An action that you leave out keeps its key from this table.** One that you give a key has only yours.
- **A key that types a character**, such as `"j"`, goes to the field when the list has one, so it works only in a question, and there the letter of an answer wins. Held down, it counts once.
- **`[card_keys]` is for what you only read**, such as the card of `K` after a second `K`: `j`, `k`, `ctrl+d`, `ctrl+u`, `ctrl+f`, `g` for the start (so `gg` works too), `G` for the end, and `q` closes. The actions are the same, and the keys of `[list_keys]` work there too. `Ctrl+B` is the leader, so Page Up goes a page up. When your file has this table, only its lines count.
- A question with a text field, and the command line of the editor, are Neovim's: their keys are mappings in your `init.lua`.

## An older keys file

Kea never changes your file, so what is new works like this:

- **No `[list_keys]`** (before 27 December 2026): the keys in the table above work.
- **No `[card_keys]`** (before 27 December 2026): the keys that Kea starts with work in a card.
- **No key for the page with the settings** (before 27 December 2026): add `"cmd+," = "settings.show"` and `"ctrl+," = "settings.show"` under `[shortcuts]`.
- **No key for a review** (before 31 December 2026): add `"R" = "editor.review"` under `[leader_map]`.
- **No key for a new project** (before 27 December 2026): add `"P" = "project.new"` under `[leader_map]`.
- **A new action of the window** has no key until you give it one. The command panel lists it.
- **No row "Open a file"** for an empty pane (before 26 December 2026): add these lines at the end, with another letter if `o` is taken in your list:

```toml
[[new_pane]]
key = "o"
name = "Open a file"
action = "pick.files"
```

An older Kea refuses a file with something that it does not know, so first update each window that reads the file.

## Other machines

```toml
[machines.pc]
addresses = ["oflabs-pc"]
connect = false   # default: true
```

See `kea machine --help`. The server of this machine stays connected to each one over SSH, so that the other can use `--on` this machine [without SSH of its own](agents.md#agents-on-two-machines). `connect = false` switches that off. A change counts at the next `kea machine list` or restart of the server. An older Kea does not know `connect` and cannot read such a file.

## What another machine may do

Everything: Kea asks for no permission between your machines. These lines, in the settings of the machine that is called, give one less:

```toml
[allow]
"0123456789abcdef0123456789abcdef" = "read"
```

The key is the ID of the other Kea, as `kea machine list` shows it. `message` is messages, and the names and status of the projects that are not local. `read` adds the screens of panes and every file that an editor has open (`editor read`). `control` is all, as without a line. It counts for [agents in panes there](agents.md#agents-on-two-machines), and for all that comes back over a connection that this machine made, at their next request. A limit does not count for what a computer does in your account: it can archive and remove remote projects for all.
