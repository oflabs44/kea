# The settings of the window

They are in `~/.config/kea-<profile>/settings.toml` (or in `$XDG_CONFIG_HOME`), on the machine where the window is. `<profile>` is `dev` until Kea is ready for daily work. The file is yours: Kea never writes it by itself. Without it, everything has its default.

- **A change applies about a second after you save the file**, in the whole window.
- **A file with something wrong in it changes nothing.** The status bar names the line, also when you have hidden that bar. When the file is wrong as the window opens, the window has the defaults. It can then have no other machines until you open it again, and the status bar says so.
- **The keys** are in `keys.toml`, beside it. The other machines (`[machines]`, see `kea machine --help`) and [the variables for every pane](agents.md#variables-for-every-pane) (`[env]`) are in this file too. A change of the machines counts when the window opens again. The server of the machine reads the variables from the same file.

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
# For the sidebar, the titles, and the status bar. This one is in Kea.
family = "Instrument Sans"
# In points (6 to 18). The rows of the sidebar and the bars keep their height, so more does not fit.
size = 12.5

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

[status_bar]
show = true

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

- **Any colour that `kea theme print` shows can be in it.** Colours of code are under `[code]`, and those of programs under `[terminal]`. Red, green, yellow, blue, magenta, and cyan of the terminal also make the colours of code and of states, where the file does not give them.
- **`from = "kea-dark"`** starts from all that another theme says, and the file changes some of it.
- **A theme is light** when its `surface` is lighter than its `ink`. A light one needs a dark `white`, because programs write with it. Where a program has one of the 16 colours behind its text, such as the bar of `tmux`, and one could not read it there, Kea draws the text in `surface`.
- **A change shows about a second after you save**, in each open window of this machine. A file that is wrong, empty, or gone changes nothing, and the status bar says why.
- **The check** fails for a text with a contrast below 3, which a person cannot read. 4.5 is easy to read.
- A file with the name of one of Kea's themes takes its place.
- The colours that your own setup of Neovim gives to a plugin stay. In a light theme, Kea makes those darker that one could not read.
- **A program that asks its terminal for colours, or for light or dark, hears those of the window.** So one that chooses its look that way, such as Claude Code with the theme `auto`, follows each change. With two windows in different themes, it follows the one that you typed in last.
- **Neovim in the editor** has its `background` from the theme too, unless your own setup sets it.

## The row "Open a file" in an older keys file

A `keys.toml` from before 26 December 2026 has no row "Open a file" for an empty pane, and Kea never changes that file. Add these lines at its end, with another letter if `o` is taken in your list:

```toml
[[new_pane]]
key = "o"
name = "Open a file"
action = "pick.files"
```

An older Kea refuses a file with this entry, so first update each window that reads the file.
