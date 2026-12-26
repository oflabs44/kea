# 8. Kea's Neovim has its own setup

Status: direction by Oladayo on 25 December 2026: "that begs the question if to have kea's own separate neovim config, and not use plugins tht compete with kea, cos i dont want any terminal like stuff leaking into kea, i prefer to write my own plugin (neovim) if need be, since it is my own editor". Accepted with the pull request that added this record.

## Question

The editor ran the setup of the terminal's Neovim, with its plugins. Whose setup runs in Kea?

## What we looked at

- **The person's own setup.** It has plugins for what Kea does itself, such as a picker, and they look like a terminal.
- **No setup.** Then the editor has no line numbers and no language servers.
- **A setup of its own.** Neovim has a variable for it, `NVIM_APPNAME`, which moves its folders for setup, data, state, and cache together.

## Decision

1. The server starts each Neovim with `NVIM_APPNAME=kea-<profile>/nvim`. So all four folders are inside Kea's own for that profile, and two profiles share nothing.
2. `init.lua` there is the person's, as `keys.toml` is: Kea writes it once, with comments only.
3. Kea's defaults are in its start code and run before that file. So an update of Kea can make them better, and the person's file wins.
4. Kea has a short list of language servers. Neovim starts each one when its program is on the `PATH`.
5. Kea itself brings no plugin and no plugin manager. Kea can download what it needs to function (Oladayo, 26 December 2026: "Change it to kea can download what it needs to function"). For the finer colours it asks first. What they add in their file is theirs.

[The setup of the editor](../editor-setup.md) has the folders and the lists.

## What it costs

- **The list of language servers is ours to keep**: the command, the file types, and the files that mark the folder of a project. They come from nvim-lspconfig.
- **A language server starts without a question**, and some run code of the project. Editors such as VS Code ask first whether you trust a folder. Kea does not: the person made the folder a project, and mostly also runs it in the pane beside. An agent that runs `kea edit` starts them too. A file outside of all project folders starts none. A question for each folder would be a decision of its own.
- **Colours are only what Neovim has, until you add a plugin.** For TypeScript, Rust, Go, and PHP that is the older kind; for Svelte, Neovim 0.12 has nothing. Oladayo on 25 December 2026: "kea has its own setup doesnt mean we should not use plugins where necessary". So Kea brings no parsers: plugins that compete with Kea or look like a terminal stay out, and others are welcome in your own `init.lua`. The starting file showed nvim-treesitter as an example. Since 26 December 2026, Kea offers the parsers itself and gets them after a yes ([finer colours](../editor-setup.md#finer-colours)).
- **The terminal's Neovim and Kea's do not see each other's swap files by themselves.** Kea looks into the other folder and tells about it. The terminal's Neovim does not look into Kea's.

## The change from the old folders

A Neovim that runs while Kea is updated keeps its old folders and its text until it ends. One that starts later has the new folders, and still finds a swap file in the old one. It does not when the login shell sets an `NVIM_APPNAME` of its own, or when the old setup moved `directory`: Kea looks only in Neovim's usual folder.
