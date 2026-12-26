# 6. The keys are in the person's own file

Status: decided by Oladayo on 24 December 2026: "the shortcts should actually not be in the app itself, but should be user defined sortcuts!" Accepted with the pull request that added this record.

## Question

The keys of the window were a table in the code. Where do they live, so that they are the person's and not Kea's?

## What we looked at

- **One settings file for all,** as the architecture had it. It can exist already, with the machines in it, and Kea must not write into a file that a person edits. So Kea could not put the starting keys there.
- **Keys in the code, and a file that overrides them.** Then a person does not see all keys in one place, and a new version of Kea can bring a key that nobody asked for.
- **A file of its own that Kea writes once.** All keys are in one place, and all of them are the person's.

## Decision

1. `keys.toml`, in the folder of the profile's settings. The app writes it at a start when it is not there, and never changes it. The text of that first file (`crates/kea-app/src/keys.toml`) is the only place in the code with keys for the actions of the window.
2. Every action of the window has a command name. What is not in the file has no key, and the command panel still lists it.
3. A wrong file is refused as a whole. The last good keys stay, and the bottom of the window says the line and the reason. At the start there are none, so the starting keys work until the file is right.
4. The same file lists what a new pane can open. Oladayo: "there should not be a default!"

## What it costs

- A new action of a later version has no key until the person gives it one. They find it in the command panel.
- A better set of starting keys does not reach a person who has the file already.
- The app looks at the file once a second.

## In an editor, a key does what a Neovim person expects

Oladayo, 26 December 2026: "Let's make sure in our Keymaps we stay as true as possible to the neovim known things. For instance K to view something in a popup box or things like that."

- Kea draws the result, and takes no key of Neovim's own for another thing.
- A new action of Kea gets a command, and a key only behind the leader.
- `Ctrl+B` is the one exception ("Keep for now"): the next key is for Kea, and twice sends it to Neovim.
- What one only reads, such as a card, hears Neovim's keys too: `[card_keys]`, a table of its own, because a letter or `Ctrl+U` in `[list_keys]` belongs to the text field of a list. An older file without the table gets the keys that Kea starts with. This is the one place where a new key reaches an older file. The page of a plugin can use the same table.

## What stays outside

Copy and paste keep the keys of the system (`cmd+c` and `cmd+v`, elsewhere `ctrl+shift+c` and `ctrl+shift+v`), and so do the keys inside a text field. A shortcut in the file wins over them.
