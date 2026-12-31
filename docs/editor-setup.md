# The setup of the editor

Kea's Neovim has its own setup, apart from the Neovim of your terminal. Kea can download what it needs to function. Its editor starts and works without a plugin.

## Where it is

On the machine of the project, `<profile>` is `main`, unless you start Kea with another one:

| What | Folder |
| --- | --- |
| Your setup | `~/.config/kea-<profile>/nvim` |
| Data, such as plugins that you install | `~/.local/share/kea-<profile>/nvim` |
| State: swap files, undo, the log | `~/.local/state/kea-<profile>/nvim` |
| Cache | `~/.cache/kea-<profile>/nvim` |

The `XDG_*_HOME` variables of your login shell move them. `:echo stdpath('config')` shows the first one. A `nvim` that you start inside Neovim's own `:terminal` has these folders too, because Neovim passes its variable on. One in a terminal pane of Kea has your own.

**`init.lua` is yours.** Kea writes it once, with comments only, when there is no `init.lua` or `init.vim`. After that it never changes it. It counts when a Neovim starts, so [restart the editor](#change-it-from-inside-kea) after a change. When it has an error, Kea says so in a note, with the file and the line, and `:messages` has all of it. What the file did before the error counts.

## Change it from inside Kea

- **Open it:** "Setup of the editor" in the command panel, or `kea editor setup`.
- **Save it.** Kea says "The setup changed" and offers "Restart the editor". It says nothing when the text is again as it was when you opened it. Only a save in Kea's editor counts; after another change, restart it yourself.
- **Restart it:** that choice, "Restart the editor" in the command panel, or `kea editor restart`. All editors of this server restart, because they share one setup. `kea editor restart 5` restarts only the Neovim of pane 5.

**What comes back:** the panes, their files, the cursors, and the scroll positions. Undo goes back as far as the undo files, which Neovim writes when you save. **What does not:** folds that you made by hand, files that no pane showed, windows that a plugin or a script opened inside a pane, and the marks and registers that Neovim does not keep itself.

**Text that is not saved is never lost.** Then Kea names the files, and offers to save them first or to leave it. A command is refused, and no option goes around that. Also nothing restarts while you type, select, or have a question open, or while a program runs in a `:terminal` of an editor.

**When the setup is wrong,** the panes open all the same, with Kea's defaults and what your file did before the error. The note has the file and the line, and `kea editor restart` prints the same and fails. Mend it, save, and restart again. A loop in Lua that works for more than 5 seconds is stopped and is such an error. When the setup hangs in another way, no file opens: mend the file in a terminal, and `kea editor restart` ends that Neovim.

**Remove a plugin:** delete its line and restart, and it does not load any more. Its files stay in `~/.local/share/kea-<profile>/nvim/site/pack/core/opt`, where you can delete its folder.

## Kea's defaults

They run before your file, so your file wins. They are in `crates/kea-server/src/setup.lua`.

- **Seeing:** `number`, `cursorline`, `signcolumn=yes`, `scrolloff=8`, `linebreak`, `breakindent`, and `breakat` with a space, a tab, `,`, and `;`, so that a long line does not break inside `->`. Each further row of a long line begins with a faint hook (`showbreak`, and `breakindentopt=sbr`), which is never part of what you copy. The starting file has the lines to cut long lines instead. A page of the help has no line numbers, no signs, and no band on the line of the cursor; a `FileType help` command of yours wins.
- **Scrolling is Kea's:** the text follows the hand by single rows, also inside a wrapped line. So Kea keeps `mousescroll=ver:1,hor:1` and `smoothscroll`, and your file cannot change these two.
- **Writing:** `expandtab`, `shiftwidth=2`, `tabstop=2`, `undofile`. The indent of 2 is only a fallback: an `.editorconfig` of the project wins, and then the rule that Neovim has for the file type (Rust: 4 spaces, Go and Makefiles: tabs). Neovim has no such rule for PHP.
- **Searching:** `ignorecase`, `smartcase`.
- **Completion:** the menu opens with a letter of a word, and after a sign that means something there, such as `.`, `::`, or a `/` in a path. It has what the language server knows and then words of open files. `Ctrl+N` and `Ctrl+P` choose, `Ctrl+Y` takes, `Ctrl+E` closes, and a click takes a row. Enter is always a new line until you choose. `Ctrl+X Ctrl+O` opens it anywhere, also in a comment.
  - The options are `autocomplete`, `complete=o,.,w,b`, `completeopt=menuone,noselect,fuzzy,nosort`, and `pumheight=10`. `noselect`: nothing goes into your text that you did not choose. `nosort`: the best match is first, and then the order is that of the language server. The menu has the best 100, and each letter looks through all of them again. When your `LspAttach` calls `vim.lsp.completion.enable` itself, yours counts, and the menu is as Neovim makes it.
  - **When it comes** is the group `kea_menu`. `vim.api.nvim_create_augroup('kea_menu', {})` in your `init.lua` removes it, and then the menu comes after each character, as Neovim does it. `vim.o.autocomplete = false` lets it come only by hand.
  - **Kea draws the menu of Neovim**, also for a plugin that fills it. A plugin that draws a window of its own, such as `nvim-cmp` or `blink.cmp`, still shows that one. Put `vim.o.autocomplete = false` into your `init.lua` with such a plugin, or both menus come.
- **The card at a word:** `K`, or a mouse that rests on the word, shows what the language server says, and first what is wrong there. When nothing is wrong at the word itself, `K` shows first what is wrong in the line. `Ctrl+W` `d` shows only what is wrong in the line, and `]d` and `[d` do after the jump. `K` again goes into the card: then the arrows, `j`, `k`, `Ctrl+D`, `Ctrl+U`, and your other `[card_keys]` and `[list_keys]` scroll it or choose a fix, Enter takes that, and `q` closes. "Give this to an agent", below the fixes, is in [agents](agents.md). Esc and any other key close it. It is there for `vim.lsp.buf.hover()` and `vim.diagnostic.open_float()`, so a mapping of yours can call it. When you or a plugin replace one of the two, Kea leaves that alone. When a fix or a new name also changes files that no pane shows, a note names them, because they are not saved.
- **A Markdown file opens as a page to read.** The leader and then `r`, or `kea editor page`, changes between the page and the source. It opens as source when it is new or empty, over 2 MiB, or opened at a line, such as a search hit. The page is the same text with the same cursor, so motions, search, and yank work. `j`, `k`, `Ctrl+D`, and `Ctrl+U` go by the lines of the page, and with a count or an operator by those of the file. A key that changes the text goes back to the source, at the same place. A click on a link to a file of the project, or `gf`, opens it in the same pane, and `Ctrl+O` goes back. Your own `keys.toml` from before does not have the key: add `"r" = "editor.page"`. A mapping of yours for one of these keys in the file is back when the page closes.
- **The arguments of a function** show above the line as you type them, after the signs that the language server names, such as `(` and `,`. The one at the cursor is bold. Esc leaves Insert mode as always, and then the card stays away for that call. `Ctrl+S` shows it by hand, and again shows the next form of the function: map another key to `vim.lsp.buf.signature_help()` if you like. To have it only by hand, put `vim.api.nvim_del_augroup_by_name('kea_signature')` into your `init.lua`, also when a plugin of yours shows its own.
- **The next keys of a longer command** show at the bottom right when you wait after the first ones, such as your leader, `g`, `z`, `Ctrl+W`, `[`, or `"`. They are your mappings with their `desc`, those of plugins, and what Neovim has itself. A mapping without a `desc` shows its command. A `desc` on a mapping to `<Nop>` names its group: `vim.keymap.set('n', '<leader>f', '<Nop>', { desc = 'Find' })`. Kea only looks, and Neovim gets each key at once. With `:set noshowcmd`, Neovim does not say which keys are half typed, so nothing shows.
  - Neovim waits one second (`timeoutlen`) for the rest of a mapping. Then it takes the keys as its own, so your mappings leave the list, and after a leader the list goes away. With a `timeoutlen` below 800 there is no time to read them, so your mappings do not show at all, and only Neovim's own keys do. `vim.o.timeout = false` in your `init.lua` lets it wait without end. Then a mapping that is also the start of a longer one waits for another key too.
  - A plugin such as `which-key` or `mini.clue` shows its own list for the keys that it takes. `vim.api.nvim_del_augroup_by_name('kea_hints')` in your `init.lua` turns Kea's off.
- **The command line:** what fits shows as you type, and nothing is inserted before you choose. `Tab`, `Shift+Tab`, and the arrow keys go through the list; without a list, up and down go through the commands of before. Left and right always move in what you typed. `q:`, `q/`, `q?`, or `Ctrl+F` in the command line list those, and what you type then filters them. The options are `wildmode=noselect:lastused,full` and an empty `cedit`. With another `wildmode`, or when it takes long to find what fits, the list comes with `Tab`.
- **Closing:** `:q`, `:wq`, `:x`, `ZZ`, and `ZQ` close the pane, and Kea asks when text would be lost. `:qa`, `:wqa`, and `:xa` do it for all editor panes of the tab. With `!`, nothing asks. When a window of Neovim covers the pane, such as a list, `:q` closes that first. A mapping of yours to `:q` asks too. "Close without saving" drops only the text that the question named: when there is more by then, nothing closes, and Kea asks again. `:bd`, `:cq`, and a script do what Neovim does. When a script, or a mapping to `<Cmd>close<CR>`, closes a pane whose text is not saved, Neovim keeps the text, and a note names the file and says how to see it again.
- **Splits, tabs, and `Ctrl+W`** act on the panes and tabs of Kea: see [below](#panes-and-tabs).
- **A file that changes on the disk** is read again by Kea alone, so Neovim's own watcher is off (`loaded_autoread`). With text that is not saved, or in the middle of a question, Kea waits and asks.
- **Swap files:** the folder of the terminal's Neovim is the second one in `directory`. So Kea says when a file has text there that was not saved, and `:recover` finds it. When Neovim cannot write into Kea's own folder, it makes its swap files in that second one, which is better than none.

Some things Kea sets after your file, because it draws them itself: `showmode` is off and `shortmess` has `I` (no start text of Neovim) and `q` (the header of the pane has the mode, the register that keys are recorded into, the number of a match, and the keys of a half-typed command), `winbar` stays empty (the pane has a title), `foldtext` stays empty (a closed fold is its first line, and a chip says how many lines it has), and `fillchars` has a space for `fold` and `diff` (the lines that a diff leaves free are a tinted band). What Neovim says is a note in a corner of the pane, and "Press ENTER" never comes. Several lines are a list that `q` or Esc closes. The signs of diagnostics and Git, and the marks of folds, are Kea's shapes, also when your setup gives them another text.

**What is wrong stands behind the code,** on each line with an error or a warning: the first line of the worst message, and `+1` when there is more. A click on these words, or on the sign beside the line, opens the card with all of it, and `K` does the same from anywhere in the line. The words stay away from the line that you type in until you leave Insert mode, and when less than 12 letters fit. While you type, the marks of the other lines stay as they were. With two language servers and little room, the words can be those of the lesser fault. `vim.diagnostic.config({ virtual_text = false })` in your `init.lua` turns them off.

**Hints in the code** (inlay hints: types, names of arguments) are off at the start, because they push the code to the side. "Hints in the code" in the command panel or `kea editor hints` switches them for all editors of the same Neovim. `vim.lsp.inlay_hint.enable()` in your `init.lua` has them on from the start.

Diagnostics and colours are as Neovim has them, but the worst diagnostic of a line has the sign (`severity_sort`), and many at the same place share one line under it. Neovim 0.12 has no colours for Svelte, but [Kea can get them](#finer-colours).

**Plugins are welcome in your `init.lua`.** Neovim's own `vim.pack` gets what you add, on the machine of the project, into Kea's own data folder.

**The files of a folder:** the starting file shows [oil.nvim](https://github.com/stevearc/oil.nvim), also as lines that you can switch on. Its first start needs the network and git. When that fails, `:messages` says so, and the editor works without it.

- `Space` `e` opens the folder of the file, and `Space` `E` the working folder. `kea edit <folder>` does it too. The lines make Space the leader of your mappings.
- `Enter` opens, `-` goes up, and `g?` shows all keys. `Ctrl+S`, `Ctrl+H`, and `Ctrl+T` open a file or a folder in a pane at the side, in one above or below (`splitright` and `splitbelow` say which), or in a new tab of Kea: the lines do that, because oil's own keys would make windows of Neovim. The preview (`Ctrl+P`) is such a window, and `Ctrl+W` goes between them.
- A folder is text. Change a name, add or delete a line, and `:w` does it to the files, after a question that `y` or `n` answers.
- **Kea gives it the look of its own lists:** the icons of the picker, so no icon plugin and no special font is needed, folders in bold without the `/` at the end (it shows in the line where you type), no line numbers, and the folder in the title and at the bottom. The question before a save is Kea's form. When something would be deleted for good, Enter alone means no. `g?` is a list that `q` closes.
- **Your own setup wins.** With `mini.icons` or `nvim-web-devicons`, oil shows those icons. If you took these lines from an older starting file, delete the two parts with `mini.icons` to get Kea's. A `FileType oil` command of yours can bring back the numbers.
- **What you delete goes to the system's trash,** and `g\` shows it. On Linux that is `~/.local/share/Trash`, or `.Trash-<your user number>` at the top of another disk. It needs no program.

## Finer colours

Neovim brings a parser, the exact reader of a language, for a few languages only, such as Lua and Markdown. Kea can get one for Rust, Go, TypeScript, JavaScript, Svelte, HTML, CSS, PHP, Python, Bash, JSON, TOML, and YAML.

- **Kea offers it once** for each language on a machine, in a note when your hands rest in such a file. "Get them" is the yes. Later, choose "Finer colours for this file" in the command panel, which is the yes too. `kea editor colours <pane>`, which an agent can use, only shows the offer again. Nothing is downloaded without your yes.
- **When it is done, the open files change at once.** The preview of the picker has the new colours too. When it fails, a note says why, and you can try again. It ends after 15 minutes, or when Kea's server stops.
- **It needs** `curl`, `tar`, a C compiler, and `tree-sitter` 0.26.1 or newer on the `PATH` of your login shell. Without one of them there is no offer, and the row in the panel says which one is missing.
- **What comes, and from where:** one fixed commit of [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter), and the source of the parser from its own project on github.com. That commit names one commit for each parser, so you get the same tomorrow. A language also brings those that can be inside it: Svelte brings HTML, CSS, TypeScript, and JavaScript. A parser is code that runs in the editor.
- **Where it goes:** `~/.local/share/kea-<profile>/nvim/colours`. Delete that folder and restart the editor, and all is as before.
- **The indent and the folds stay as they were,** because Neovim's older colours stay on below the new ones. This was tried on a short text in each of these languages, for Rust without its own parser.
- **A Svelte file of more than 1000 lines** keeps the simple colours, because the parser makes each key wait while a tag is not finished.
- **Your own setup wins.** With nvim-treesitter in your `init.lua`, Kea offers nothing and uses nothing of its own here. If you took the lines for it from an older starting file, you can keep them or delete them.

## Panes and tabs

**What you type acts on the panes and tabs of Kea**, and a file, a count, and words such as `:vertical` and `:botright` mean what they mean in Neovim:

| You type | What happens |
| --- | --- |
| `:split`, `:vsplit`, `:new`, `:vnew` | A pane beside this one, with the same text at the same place, a file, or nothing. The options `splitright` and `splitbelow` say the side. A number before it does nothing: the pane gets half |
| `:tabnew`, `:tabedit`, `:tab split` | A tab after the last one of the project |
| `:close`, `:only`, `:tabclose` | Close this pane, the other editors of the tab, or the tab. Text that is not saved asks first, also with `!`. A program goes on, and its pane is hidden. `:only` leaves terminals and agents where they are |
| `gt`, `gT`, `:tabnext`, `:tabprevious`, `:tabfirst`, `:tablast` | Another tab of the project, with a count too |
| `:resize +5`, `:vertical resize -5`, `:resize` | A bigger or smaller pane, or as big as it can be. Kea has no command for an exact size |
| `:help` | A page in a pane beside this one. The next `:help` in the tab uses it again |
| `:terminal`, `:terminal npm test` | A terminal pane of Kea, in the working folder of the editor, with your shell or this program |

After `Ctrl+W`, also with `Ctrl` held for a letter, and with the arrow keys:

| Keys | What they do |
| --- | --- |
| `h` `j` `k` `l` | Go to the pane on that side, also a terminal. When a plugin has a window of its own there in the same pane, they go to that first |
| `w` `W` `t` `b` `p` | Go to the next, the previous, the first, the last pane, or the one before |
| `s` `v` `n` `^` | Split, split to the side, a new text, a split with the file of before |
| `q` `c` `o` | `:q`, `:close`, `:only` |
| `x` | Change places with the next pane |
| `H` `J` `K` `L` | Move the pane to that edge of the tab |
| `=` `+` `-` `>` `<` `_` `\|` | The same size for all, bigger, smaller, as high or as wide as it can be |

`r`, `R`, `T`, and a number before `_` or `|` only say that Kea does not have them. All other keys are Neovim's.

**What a script or a plugin opens stays inside its pane**, as a window of Neovim that covers it. So does a terminal that a mapping or a plugin opens, and a line with more than one command, such as `:split | terminal`. Only help gets a pane of Kea also then.

**A quickfix or location list opens in Kea's picker,** with `:copen`, `:lopen`, or `grr`. Enter jumps, and `:cnext` goes on from there. The leader and `q` shows it again, also after `:grep` or `:make`, which open no list by themselves. Neovim's own window of the list closes at once, so a plugin that works in that window (nvim-bqf, quicker.nvim) and your mappings for it have no effect in Kea, or the plugin complains that its window is gone. `:cdo` and `:cfdo` work as before.

To have Neovim's own window in place of the picker, make it a float in your `init.lua`. `:cclose` closes it:

```lua
vim.api.nvim_create_autocmd('FileType', { pattern = 'qf', callback = function()
  vim.api.nvim_win_set_config(0, { relative = 'editor', row = 1, col = 0, width = vim.o.columns, height = 10 })
end })
```

**Kea only says why it does nothing** when a number comes before `:close`, `:only`, or `:q`, when `:only` is in a line with another command, and when a macro would change the panes. The macro ends there.

**For your own mappings, `:Kea` does what a command does when you type it:**

```lua
vim.keymap.set('n', '<leader>v', '<Cmd>Kea vsplit<CR>')
vim.keymap.set('n', '<leader>t', '<Cmd>Kea terminal<CR>')
vim.keymap.set('n', '<C-h>', '<C-w>h')                               -- works as it is
vim.keymap.set('n', '<C-l>', function() vim.cmd.wincmd('l') end)     -- this too, for h, j, k, and l
vim.keymap.del('n', '<C-w>x')                                        -- as Neovim has it
```

## Your mappings

All keys in the editor are mappings of Neovim, and Kea sets only these. Your `init.lua` runs after them, so it can change or remove each one:

| Mode | Keys | What they do |
| --- | --- | --- |
| Normal | `ZZ`, `ZQ` | Close the pane |
| Normal, Visual | `Ctrl+W` and a key of the table above | Panes |
| Normal | `gt`, `gT`, `<C-PageDown>`, `<C-PageUp>` | Tabs |
| Normal | `q:`, `q/`, `q?` | List the commands of before. Not while you record, because `q` alone ends that |
| Command line | `<Up>`, `<Down>`, `<Left>`, `<Right>`, `<C-f>` | Move in the list and in the text |
| Normal, in a list of messages | `q`, `<Esc>` | Close it. The list has the file type `kea-list`, so a `FileType` command can change them |

```lua
vim.keymap.set('n', 'ZZ', '<Cmd>wa<CR>')   -- another one
vim.keymap.del('n', 'ZQ')                  -- as Neovim has it
```

**A mapping can call each command of Kea.** Put this into your `init.lua`:

```lua
-- Runs a command of Kea for the pane of this window.
local function kea(...)
  if not vim.env.KEA_BIN then
    vim.notify('This Neovim does not run in Kea.', vim.log.levels.WARN)
    return
  end
  -- In Kea's editor, the window knows its pane. In a terminal pane, the environment has it.
  local env = vim.w.kea_pane and { KEA_PANE = tostring(vim.w.kea_pane) } or nil
  vim.system({ vim.env.KEA_BIN, ... }, { env = env }, vim.schedule_wrap(function(done)
    if done.code ~= 0 then
      vim.notify(vim.trim(done.stderr), vim.log.levels.ERROR)
    end
  end))
end

vim.keymap.set('n', '<F6>', function() kea('split', 'right', '--', 'npm', 'test') end)
```

The same lines work in the Neovim of your terminal. Outside Kea, the key only says that it is not in Kea.

## Language servers

Each one starts for its files when its program is on the `PATH` of your login shell. The Neovim for files outside of all project folders starts none. Kea installs none. `:checkhealth vim.lsp` lists them, and says which program is not there.

| Files | Name | Program |
| --- | --- | --- |
| Rust | `rust_analyzer` | `rust-analyzer` |
| TypeScript, JavaScript | `vtsls` | `vtsls` |
| Svelte | `svelte` | `svelteserver` |
| Go | `gopls` | `gopls` |
| PHP | `intelephense` | `intelephense` |
| Lua | `lua_ls` | `lua-language-server` |

**A language server can run code of the project**, such as build scripts of Rust or the Svelte configuration. It starts when a file of a project opens, and nobody asks: you made the folder a project, so Kea trusts it. A worktree of a repository in the project counts too, wherever it is, and no other folder does. That is also so when an agent runs `kea edit`. For code that you do not trust, turn them off first.

In your `init.lua`:

```lua
vim.lsp.enable({ 'rust_analyzer', 'vtsls', 'svelte', 'gopls', 'intelephense', 'lua_ls' }, false)  -- none
vim.lsp.enable('gopls', false)                                   -- not this one
vim.lsp.config('pyright', { cmd = { 'pyright-langserver', '--stdio' }, filetypes = { 'python' } })
vim.lsp.enable('pyright')                                        -- one more
```

Intelephense can send usage data to its maker. Kea turns that off, and `telemetry = { enabled = true }` in its `settings.intelephense` turns it on.

Use `vim.lsp.config()` to change `cmd`, `filetypes`, or `root_markers` of one in the table. Kea sets these with the same function, and Neovim puts that above the files in a `lsp` folder. Other settings in such a file count.
