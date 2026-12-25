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
