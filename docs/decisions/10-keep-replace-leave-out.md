# 10. Neovim's way of editing stays, its way of being an app goes

Status: decision by Oladayo on 25 December 2026. They asked: "because I'm building my own editor based on Neovim, do you think we need all the native features of Neovim, like the command line for instance?" To the proposal below they said: "yes".

## Question

Decision 9 says that Kea draws everything. Must Kea then draw every part of Neovim, also the parts that make Neovim an app of its own: its command line, its windows and tabs, its status line?

## Decision

For each thing that Neovim has, one of three:

- **Keep the ability, and Kea draws it:** modes, motions, text objects, macros, registers, undo, search, substitute with its live preview, folds, diffs, language features, completion.
- **Replace it by a thing of Kea's:** one command panel for Kea's actions and Neovim's commands; a small search field in the pane; one simple form for questions; Kea's panes and tabs for splits, tabs, and `Ctrl+W`; a terminal pane for `:terminal`; a page in a pane for `:help`; Kea's list for quickfix, the location list, and the file browser.
- **Leave it out:** the status line, the tab line, the command-line window, a screen of its own for the message history.

## How the old habits keep working

- While the person types a Neovim command, the keys still go to Neovim's own command line, which gives its content as data. Kea draws the panel from that. So ranges, history, Tab completion, and the live preview are Neovim's work, not rebuilt.
- Neovim's built-in commands cannot be replaced from inside it. So the panel reads the finished line with Neovim's own parser: a split, a new tab, a close, or a quit that the person typed runs as Kea's command. The same from a script or a mapping is Neovim's own and lands inside the pane, plain. (Since 25 December, a mapping to `:q` asks about unsaved text as the typed one does.) Kea's setup gives commands for the person's own mappings, so that a mapping for a split can be Kea's too.
- `Ctrl+W` asks Neovim first, because only Neovim knows its windows: when the pane's Neovim has another visible window of its own in that direction, the key goes there, and else to Kea's pane.
- A mapping of a plugin that types a command must not flash the panel. The panel shows for a colon that the person typed, or when the command line is still open after the mapping ended.

## What it costs, and what it saves

- **Saved:** the layer that makes Kea's layout follow every window that Neovim opens (decision 3 proved it possible). Two kinds of buffer are still always Kea's, by their kind: help, and the quickfix and location lists. Changed on 2026-12-26: a terminal was the third. Now it is a terminal pane only when the person types `:terminal`, because a plugin that opens a terminal needs it in its own window.
- **Lost:** what a plugin wrote into the status line is seen nowhere. A line that chains commands (a write, then a split) runs whole in Neovim. A plugin that waits for one key by itself, without a prompt of Neovim's, gives Kea nothing to draw.
