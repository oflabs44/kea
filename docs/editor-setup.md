# The setup of the editor

Kea's Neovim has its own setup, apart from the Neovim of your terminal. Kea needs no plugin and downloads nothing.

## Where it is

On the machine of the project, `<profile>` is `dev` until Kea is ready for daily work:

| What | Folder |
| --- | --- |
| Your setup | `~/.config/kea-<profile>/nvim` |
| Data, such as plugins that you install | `~/.local/share/kea-<profile>/nvim` |
| State: swap files, undo, the log | `~/.local/state/kea-<profile>/nvim` |
| Cache | `~/.cache/kea-<profile>/nvim` |

The `XDG_*_HOME` variables of your login shell move them. `:echo stdpath('config')` shows the first one.

**`init.lua` is yours.** Kea writes it once, with comments only, when there is no `init.lua` or `init.vim`. After that it never changes it. It counts when a Neovim starts: one that runs keeps its setup. When it has an error, Neovim shows its message, and Enter goes on. What the file did before the error counts.

## Kea's defaults

They run before your file, so your file wins. They are in `crates/kea-server/src/setup.lua`.

- **Seeing:** `number`, `cursorline`, `signcolumn=yes`, `scrolloff=8`, `linebreak`, `breakindent`.
- **Writing:** `expandtab`, `shiftwidth=2`, `tabstop=2`, `undofile`. A file type or an `.editorconfig` can say something else.
- **Searching:** `ignorecase`, `smartcase`.
- **Completion:** the menu opens as you type, with what the language server knows and then words of open files. `Ctrl+N` and `Ctrl+P` choose, `Ctrl+Y` takes, `Ctrl+E` closes. The options are `autocomplete`, `complete=o,.,w,b`, and `completeopt=menuone,noselect,popup,fuzzy`.
- **Swap files:** the folder of the terminal's Neovim is the second one in `directory`. So Kea says when a file has text there that was not saved, and `:recover` finds it.

Diagnostics and colours are as Neovim has them. It has no colours for Svelte.

## Language servers

Each one starts for its files when its program is on the `PATH` of your login shell. Kea installs none. `:checkhealth vim.lsp` lists them, and says which program is not there.

| Files | Name | Program |
| --- | --- | --- |
| Rust | `rust_analyzer` | `rust-analyzer` |
| TypeScript, JavaScript | `vtsls` | `vtsls` |
| Svelte | `svelte` | `svelteserver` |
| Go | `gopls` | `gopls` |
| PHP | `intelephense` | `intelephense` |
| Lua | `lua_ls` | `lua-language-server` |

**A language server can run code of the project**, such as build scripts of Rust or the Svelte configuration. It starts when you open a file, and nobody asks. For code that you do not trust, turn it off first.

In your `init.lua`:

```lua
vim.lsp.enable('gopls', false)                                   -- not this one
vim.lsp.config('intelephense', { settings = { intelephense = { telemetry = { enabled = false } } } })
vim.lsp.config('pyright', { cmd = { 'pyright-langserver', '--stdio' }, filetypes = { 'python' } })
vim.lsp.enable('pyright')                                        -- one more
```

Use `vim.lsp.config()` to change `cmd`, `filetypes`, or `root_markers` of one in the table. Kea sets these with the same function, and Neovim puts that above the files in a `lsp` folder. Other settings in such a file count.
