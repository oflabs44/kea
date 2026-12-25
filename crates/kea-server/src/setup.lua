-- Kea's own defaults for the editor. The server gives this to each Neovim that it starts, as `--cmd`, so it
-- runs before the person's `init.lua`, and what that file says wins. `docs/editor-setup.md` lists it all.

local config = vim.fn.stdpath('config')

-- The person's file. Kea writes it once, when there is none, and never changes it.
local start = [=[
-- Your setup for the editor in Kea. This file is yours: Kea wrote it once and never changes it.
--
-- It is apart from the Neovim of your terminal: ~/.config/nvim does not count here, and plugins,
-- data, and undo files have folders of their own too (`:echo stdpath('data')`).
--
-- Kea's own defaults run before this file, so what you set here wins. They are in
-- docs/editor-setup.md of Kea's repository. `:checkhealth vim.lsp` shows the language servers.
--
-- For example:
-- vim.o.relativenumber = true
--
-- Language servers run in the folders of a project, and can run code of the project. To turn all off:
-- vim.lsp.enable({ 'rust_analyzer', 'vtsls', 'svelte', 'gopls', 'intelephense', 'lua_ls' }, false)
--
-- Plugins are welcome. Kea brings none and downloads nothing: what you add here, Neovim's own
-- `vim.pack` gets on this machine. For finer colours, folds, and indent, this is nvim-treesitter.
-- Its first start needs the network, git, a C compiler, and the `tree-sitter` program, and takes a while.
-- After that first install, close the files of this project once: the Neovim that installed does not get
-- the finer colours, the next one does.
--
-- vim.pack.add({ { src = 'https://github.com/nvim-treesitter/nvim-treesitter', version = 'main' } }, { confirm = false })
-- require('nvim-treesitter').install({ 'typescript', 'tsx', 'javascript', 'svelte', 'html', 'css', 'rust', 'go' })
-- vim.api.nvim_create_autocmd('FileType', {
--   callback = function(event)
--     -- A Svelte file of more than 1000 lines makes each key wait while a tag is not finished.
--     if event.match == 'svelte' and vim.api.nvim_buf_line_count(event.buf) > 1000 then
--       return
--     end
--     -- Without a parser for the file type, Neovim's own colours stay.
--     if pcall(vim.treesitter.start, event.buf) then
--       -- Neovim's own indent goes wrong for these when the finer colours are on.
--       if vim.list_contains({ 'typescript', 'typescriptreact', 'javascript', 'svelte', 'html', 'css' }, event.match) then
--         vim.bo[event.buf].indentexpr = "v:lua.require'nvim-treesitter'.indentexpr()"
--       end
--     end
--   end,
-- })
--
-- For the files of a folder, this is oil.nvim, with mini.icons for its icons. Its first start needs the
-- network and git. Space e opens the folder of the file, and Space E the working folder. There, Enter opens,
-- `-` goes up, and `g?` shows all keys. A folder is text: change a name, add or delete a line, and `:w` does
-- it to the files, after a question that `y` or `n` answers. What you delete goes to the system's trash.
--
-- vim.g.mapleader = ' '
-- if not pcall(vim.pack.add, { 'https://github.com/nvim-mini/mini.icons', 'https://github.com/stevearc/oil.nvim' }, { confirm = false }) then
--   vim.notify('oil.nvim could not be installed. The next start tries again.', vim.log.levels.WARN)
-- else
--   require('mini.icons').setup()
--   local oil = require('oil')
--   oil.setup({
--     delete_to_trash = true,
--     view_options = {
--       show_hidden = true,
--       is_always_hidden = function(name)
--         return name == '.DS_Store'
--       end,
--     },
--   })
--   vim.keymap.set('n', '<leader>e', oil.open, { desc = 'The folder of this file' })
--   vim.keymap.set('n', '<leader>E', function()
--     oil.open(vim.uv.cwd())
--   end, { desc = 'The working folder' })
-- end
]=]
if vim.fn.filereadable(config .. '/init.vim') == 0 then
  -- Without it, the editor works all the same: an error here would end this Neovim.
  pcall(vim.fn.mkdir, config, 'p')
  -- `x`: never over a file that exists, also when two start at the same time.
  local file = vim.uv.fs_open(config .. '/init.lua', 'wx', 420)
  if file then
    vim.uv.fs_write(file, start)
    vim.uv.fs_close(file)
  end
end

-- Text that was not saved can be in a swap file of the Neovim of the terminal, which was also Kea's
-- before 25 December 2026. With its folder as the second one, `:recover` finds it (`other_swap` in
-- `editor.lua` tells about it). Kea's own must exist, or Neovim would write new ones into the second.
local swap = vim.fn.stdpath('state') .. '/swap'
local terminal = vim.fs.normalize(vim.fn.stdpath('state') .. '/../../nvim/swap')
pcall(vim.fn.mkdir, swap, 'p')
if vim.fn.isdirectory(terminal) == 1 then
  vim.opt.directory:append((terminal:gsub('[\\, ]', '\\%0')) .. '//')
end

-- Neovim 0.13 looks at the files on the disk itself, and reads one also in the middle of a question. `editor.lua` does it.
vim.g.loaded_autoread = 1

vim.o.number = true
vim.o.cursorline = true
vim.o.signcolumn = 'yes'
vim.o.scrolloff = 8
vim.o.linebreak = true
vim.o.breakindent = true

-- Only a fallback: the file type and an `.editorconfig` set their own for a file, after this.
vim.o.expandtab = true
vim.o.shiftwidth = 2
vim.o.tabstop = 2
vim.o.undofile = true

vim.o.ignorecase = true
vim.o.smartcase = true

-- The menu opens as one types: first what the language server knows (`o`), then words of open files.
vim.o.autocomplete = true
vim.o.complete = 'o,.,w,b'
vim.o.completeopt = 'menuone,noselect,popup,fuzzy'
vim.api.nvim_create_autocmd('LspAttach', {
  group = vim.api.nvim_create_augroup('kea_setup', {}),
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if client and client:supports_method('textDocument/completion') then
      vim.lsp.completion.enable(true, client.id, event.buf)
    end
  end,
})

-- The command line. What fits shows as one types, and nothing is inserted before a key chooses it: Tab, Shift+Tab, or
-- an arrow into the list. Else the arrows go through the commands of before. `editor.lua` has these functions.
vim.o.wildmode = 'noselect:lastused,full'
for key, step in pairs({ ['<Down>'] = 1, ['<Up>'] = -1 }) do
  vim.keymap.set('c', key, function()
    return kea_editor.arrow(step)
  end, { expr = true, desc = 'In the list, or a command of before' })
end
for _, key in ipairs({ '<Left>', '<Right>' }) do
  vim.keymap.set('c', key, function()
    return kea_editor.side(key)
  end, { expr = true, desc = 'In the text, also with a list' })
end
-- Kea lists the commands of before itself, in place of Neovim's window for them (`:help cmdline-window`).
vim.o.cedit = ''
vim.keymap.set('c', '<C-f>', '<Cmd>lua kea_editor.history()<CR>', { desc = 'The commands of before' })
local function list_history()
  for _, kind in ipairs({ ':', '/', '?' }) do
    vim.keymap.set('n', 'q' .. kind, kind .. '<Cmd>lua kea_editor.history()<CR>', { desc = 'The commands of before' })
  end
end
list_history()
-- `q` alone ends a recording, and must not wait for a second key then.
local group = vim.api.nvim_create_augroup('kea_setup_command', {})
vim.api.nvim_create_autocmd('RecordingEnter', {
  group = group,
  callback = function()
    for _, kind in ipairs({ ':', '/', '?' }) do
      pcall(vim.keymap.del, 'n', 'q' .. kind)
    end
  end,
})
vim.api.nvim_create_autocmd('RecordingLeave', { group = group, callback = vim.schedule_wrap(list_history) })
-- They close the pane, and Kea asks when text is not saved.
vim.keymap.set('n', 'ZZ', '<Cmd>lua kea_editor.quit("x")<CR>', { desc = 'Save, and close the pane' })
vim.keymap.set('n', 'ZQ', '<Cmd>lua kea_editor.quit("q!")<CR>', { desc = 'Close the pane without saving' })

-- Neovim starts one only when its program is on the PATH, and says nothing when it is not. The names are
-- those of nvim-lspconfig, and so are the commands, file types, and places. A list in a list: equal rank.
local locks = { 'package-lock.json', 'yarn.lock', 'pnpm-lock.yaml', 'bun.lockb', 'bun.lock' }
for name, server in pairs({
  rust_analyzer = {
    cmd = { 'rust-analyzer' },
    filetypes = { 'rust' },
    -- The lock file is in the folder of the whole workspace, and each crate has a `Cargo.toml`.
    root_markers = { 'Cargo.lock', 'Cargo.toml', 'rust-project.json', '.git' },
  },
  vtsls = {
    cmd = { 'vtsls', '--stdio' },
    filetypes = { 'javascript', 'javascriptreact', 'typescript', 'typescriptreact' },
    root_markers = { locks, '.git' },
  },
  svelte = {
    cmd = { 'svelteserver', '--stdio' },
    filetypes = { 'svelte' },
    root_markers = { locks, '.git' },
  },
  gopls = {
    cmd = { 'gopls' },
    filetypes = { 'go', 'gomod', 'gowork', 'gotmpl' },
    root_markers = { 'go.work', 'go.mod', '.git' },
  },
  intelephense = {
    cmd = { 'intelephense', '--stdio' },
    filetypes = { 'php' },
    root_markers = { '.git', 'composer.json' },
    settings = { intelephense = { telemetry = { enabled = false } } },
  },
  lua_ls = {
    cmd = { 'lua-language-server' },
    filetypes = { 'lua' },
    root_markers = {
      { '.emmyrc.json', '.luarc.json', '.luarc.jsonc' },
      { '.luacheckrc', '.stylua.toml', 'stylua.toml', 'selene.toml', 'selene.yml' },
      '.git',
    },
  },
}) do
  vim.lsp.config(name, server)
  -- Nobody made a project of the folders outside of one, so nobody trusts the code there.
  vim.lsp.enable(name, vim.g.kea_in_project)
end
