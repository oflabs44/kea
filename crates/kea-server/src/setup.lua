-- Kea's own defaults for the editor. The server gives this to each Neovim that it starts, as `--cmd`, so it
-- runs before the person's `init.lua`, and what that file says wins. `docs/editor-setup.md` lists it all.

-- Text that was not saved can be in a swap file of the Neovim of the terminal, which was also Kea's
-- before 25 December 2026. With its folder as the second one, `:recover` finds it (`other_swap` in
-- `editor.lua` tells about it). Kea's own must exist, or Neovim would write new ones into the second.
local swap = vim.fn.stdpath('state') .. '/swap'
local terminal = vim.fs.normalize(vim.fn.stdpath('state') .. '/../../nvim/swap')
pcall(vim.fn.mkdir, swap, 'p')
if vim.fn.isdirectory(terminal) == 1 then
  vim.opt.directory:append((terminal:gsub('[\\, ]', '\\%0')) .. '//')
end

-- Neovim 0.12 writes its first history file in place, and another one that starts meanwhile reads half of it and says
-- E576. When there is a file, also an empty one, the new one takes its place in one step.
local history = vim.fn.stdpath('state') .. '/shada'
pcall(vim.fn.mkdir, history, 'p', 448)
local file = vim.uv.fs_open(history .. '/main.shada', 'a', 384)
if file then
  vim.uv.fs_close(file)
end

-- Neovim 0.13 looks at the files on the disk itself, and reads one also in the middle of a question. `editor.lua` does it.
vim.g.loaded_autoread = 1

vim.o.number = true
vim.o.cursorline = true
vim.o.signcolumn = 'yes'
vim.o.scrolloff = 8
vim.o.linebreak = true
vim.o.breakindent = true
-- Each further row of a long line begins with a hook, before its indent.
vim.o.showbreak = '↪ '
vim.o.breakindentopt = 'sbr'
-- After a space or a comma, and never inside `->`.
vim.o.breakat = ' \t,;'
-- Help is a page to read. Before your `init.lua`, so a `FileType` command of yours wins.
vim.api.nvim_create_autocmd('FileType', {
  group = vim.api.nvim_create_augroup('kea_setup_help', {}),
  pattern = 'help',
  command = 'setlocal nonumber norelativenumber nocursorline signcolumn=no',
})

-- The list of a folder, as oil.nvim makes it, has the look of a list of Kea.
vim.api.nvim_create_autocmd('FileType', {
  group = vim.api.nvim_create_augroup('kea_setup_files', {}),
  pattern = 'oil',
  command = 'setlocal nonumber norelativenumber signcolumn=no',
})

-- Only a fallback: the file type and an `.editorconfig` set their own for a file, after this.
vim.o.expandtab = true
vim.o.shiftwidth = 2
vim.o.tabstop = 2
vim.o.undofile = true

vim.o.ignorecase = true
vim.o.smartcase = true

-- The menu opens as one types: with what the language server knows (`o`), and then with words of open files.
vim.o.autocomplete = true
vim.o.complete = 'o,.,w,b'
-- Without `popup`: Kea shows what is known about the chosen row.
-- `nosort`: Neovim would put short names first, and Kea puts them in the order of the language server.
vim.o.completeopt = 'menuone,noselect,fuzzy,nosort'
vim.o.pumheight = 10

-- Neovim needs long for many rows, and it gets them again with each letter. Nobody reads more than these.
local MOST = 100
-- The last list of a language server: where its word begins (`from`, in bytes), all its `rows` in the order of the
-- server, and for which `text` the best of them are in the menu.
local offers

-- What is typed of a word that begins there. Some servers count the `.` before it.
local function typed_since(from)
  local before = vim.api.nvim_get_current_line():sub(1, vim.api.nvim_win_get_cursor(0)[2])
  return before:sub(from + 1):lower(), vim.fn.matchstr(before, '\\k*$'):lower()
end

local function has_letters(word, letters)
  local at = 0
  for _, letter in ipairs(letters) do
    at = word:find(letter, at + 1, true)
    if not at then
      return false
    end
  end
  return true
end

-- The best match first, one that nobody should use any more below the others, and then the order of the server. A server
-- that gave its whole list is not asked again for the next letter, so the rows get their new order here.
local function rank()
  if not offers or vim.fn.complete_info({ 'selected' }).selected >= 0 then
    return
  end
  local text, typed = typed_since(offers.from)
  if text == offers.text then
    return
  end
  offers.text = text
  if not offers.rows and vim.fn.pumvisible() == 0 then
    return
  elseif not offers.rows then
    offers.rows = vim.fn.complete_info({ 'items' }).items
    for _, row in ipairs(offers.rows) do
      row.lower, row.name = row.word:lower(), row.abbr:lower()
    end
  end
  local letters = vim.fn.split(text, '\\zs')
  -- The name itself, its begin, inside it, letters apart, and the words of files.
  local groups = { {}, {}, {}, {}, {} }
  for _, row in ipairs(offers.rows) do
    if has_letters(row.lower, letters) then
      local at = row.name:find(typed, 1, true)
      local group = type(row.user_data) ~= 'table' and 5 or row.name == typed and 1 or at == 1 and 2 or at and 3 or 4
      table.insert(groups[group], row)
    end
  end
  local best = vim.list_slice(vim.iter(groups):flatten():totable(), 1, MOST)
  -- This ends the menu before, which `CompleteDone` below must not take for the end of the list.
  local own = offers
  offers = nil
  vim.fn.complete(own.from + 1, best)
  offers = own
end
-- Not in the group `kea_menu`, which somebody can remove.
vim.api.nvim_create_autocmd({ 'TextChangedI', 'TextChangedP', 'InsertCharPre', 'InsertLeave', 'CompleteDone' }, {
  group = vim.api.nvim_create_augroup('kea_rank', {}),
  callback = function(event)
    if event.event:find('^TextChanged') then
      -- `TextChangedI`: none of the best ones fits any more, so Neovim closed the menu, but others can fit.
      rank()
    elseif event.event == 'CompleteDone' then
      -- Somebody took a row or closed the menu, or another list came. One that just came from a server has no rows yet.
      offers = offers and not offers.rows and offers or nil
    elseif vim.fn.pumvisible() == 0 then
      offers = nil
    end
  end,
})

-- A text of a row. Some servers send `null`.
local function text_of(item, ...)
  local text = vim.tbl_get(item, ...)
  return type(text) == 'string' and text or ''
end

local function row_of(item, encoding)
  if not offers or offers.rows then
    offers = { from = vim.api.nvim_win_get_cursor(0)[2] - #select(2, typed_since(0)) }
    -- When all rows are in the menu, and not first at the next letter.
    vim.schedule(rank)
  end
  local range = item.textEdit and (item.textEdit.range or item.textEdit.insert)
  if range and range.start.line == vim.api.nvim_win_get_cursor(0)[1] - 1 then
    local line = vim.api.nvim_get_current_line()
    offers.from = math.min(offers.from, vim.str_byteindex(line, encoding, range.start.character, false))
  end
  local is_old = item.deprecated == true or vim.list_contains(item.tags or {}, 1)
  local from = vim.trim(text_of(item, 'labelDetails', 'detail') .. ' ' .. text_of(item, 'labelDetails', 'description'))
  local sort = text_of(item, 'sortText')
  return {
    -- Neovim puts a part of the type behind the name.
    abbr = item.label,
    -- It does not tell a window what is struck through, so a sign at the end does (`menu.rs`).
    kind = (vim.lsp.protocol.CompletionItemKind[item.kind] or '') .. (is_old and '\u{336}' or ''),
    menu = from ~= '' and from or text_of(item, 'detail'),
    -- It can be long, and Kea asks for it when somebody chooses the row.
    info = '',
    order = ('%d%s\0%s'):format(is_old and 1 or 0, sort ~= '' and sort or item.label, item.label),
  }
end

-- The words of files come last, and there Neovim leaves out those that the server has too.
local function is_before(a, b)
  return (a.order or '9' .. a.word) < (b.order or '9' .. b.word)
end

vim.api.nvim_create_autocmd('LspAttach', {
  group = vim.api.nvim_create_augroup('kea_setup', {}),
  -- Later, because Neovim takes the first one who calls `enable`, and that can be an `LspAttach` of the person.
  callback = vim.schedule_wrap(function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if not client or not vim.lsp.buf_is_attached(event.buf, client.id) or not client:supports_method('textDocument/completion') then
      return
    end
    -- With `autotrigger`, Neovim asks again after each letter when the server did not give all. But the signs of the
    -- server would also open the menu, such as a space, and those are for `opens` below. So Neovim sees none here.
    local provider = client.server_capabilities.completionProvider
    local signs = provider.triggerCharacters
    provider.triggerCharacters = {}
    vim.lsp.completion.enable(true, client.id, event.buf, {
      autotrigger = true,
      convert = function(item)
        return row_of(item, client.offset_encoding)
      end,
      cmp = is_before,
    })
    provider.triggerCharacters = signs
  end),
})

-- Neovim would open the menu after every character, also after `(`, `,`, and a space. Kea lets it come with a letter of a
-- word, and after a sign that a language server names where a list means something. Never in a comment.
local function opens(char)
  local row, col = unpack(vim.api.nvim_win_get_cursor(0))
  local line = vim.api.nvim_get_current_line()
  local before = line:sub(1, col)
  local names = {}
  if col > 0 and vim.treesitter.highlighter.active[vim.api.nvim_get_current_buf()] then
    -- It is not up to date yet with the last letter.
    vim.treesitter.get_parser():parse({ row - 1, row })
    -- Neovim 0.14 has a new name for it, and says so to the person.
    local new = vim.treesitter.get_captures
    local captures = new and new(0, { row - 1, col - 1 }) or vim.treesitter.get_captures_at_pos(0, row - 1, col - 1)
    for _, capture in ipairs(captures) do
      names[capture.capture:match('^%a+')] = true
    end
  elseif col > 0 then
    names[vim.fn.synIDattr(vim.fn.synIDtrans(vim.fn.synID(row, col, 1)), 'name'):lower()] = true
  end
  if names.comment then
    return false
  elseif vim.fn.match(char, '\\k') == 0 then
    return not names.string and vim.fn.matchstr(before .. char, '\\k*$'):find('[%a\128-\255]') ~= nil
  end
  local names_file = vim.fn.match(line, [[\v<(import|export|from|require|include|use)>]]) >= 0
  local fits = char == '.' and not before:find('%f[%w]%d+$')
    or char == ':' and before:find(':$')
    or char == '>' and before:find('%-$')
    or char == '/' and names.string
    or char:find('["\'`]') and names_file and not names.string
  return fits and vim.iter(vim.lsp.get_clients({ bufnr = 0, method = 'textDocument/completion' })):any(function(client)
    return vim.list_contains(client.server_capabilities.completionProvider.triggerCharacters or {}, char)
  end) or false
end

-- The option of the buffer, only in Insert mode, and not when the person set it. Without this group, the menu comes as
-- Neovim has it.
local is_ours = false
vim.api.nvim_create_autocmd({ 'InsertEnter', 'InsertCharPre', 'InsertLeave' }, {
  group = vim.api.nvim_create_augroup('kea_menu', {}),
  callback = function(event)
    if event.event == 'InsertEnter' then
      is_ours = vim.go.autocomplete and vim.bo.autocomplete == nil
    end
    if is_ours and event.event == 'InsertLeave' then
      vim.bo.autocomplete = nil
    elseif is_ours then
      vim.bo.autocomplete = event.event == 'InsertCharPre' and opens(vim.v.char)
    end
  end,
})

-- Kea draws these itself, see `kea_draws` in `editor.lua`. They are in place before your `init.lua`, so a mapping of yours
-- that takes one gets Kea's, and what you or a plugin puts there instead stays.
_G.kea_draws = {}
for name, owner in pairs({
  hover = vim.lsp.buf,
  signature_help = vim.lsp.buf,
  open_float = vim.diagnostic,
  apply_workspace_edit = vim.lsp.util,
}) do
  local neovims = owner[name]
  owner[name] = function(...)
    local own = kea_draws[name]
    if not own or own(...) == false then
      return neovims(...)
    end
  end
end

-- The arguments of a function show as one types them, also in a snippet (`ModeChanged`). Without this group, they show
-- only by `Ctrl+S`.
vim.api.nvim_create_autocmd({ 'InsertEnter', 'ModeChanged', 'CursorMovedI', 'TextChangedI', 'TextChangedP', 'LspAttach' }, {
  group = vim.api.nvim_create_augroup('kea_signature', {}),
  callback = function(event)
    if kea_editor then
      kea_editor.typed(event.event)
    end
  end,
})

-- What can follow a half-typed command shows after a moment. Neovim answers nothing then, so Kea gets the mappings before:
-- when they can have changed, and at the latest when the cursor rests. Without this group, there are no hints.
vim.api.nvim_create_autocmd({ 'BufEnter', 'FileType', 'LspAttach', 'CmdlineLeave', 'User', 'CursorHold' }, {
  group = vim.api.nvim_create_augroup('kea_hints', {}),
  callback = function()
    if kea_editor then
      kea_editor.hint_soon()
    end
  end,
})

-- The worst one of a line has the sign, and its line under the word is on top. `]d` and `[d` say what is wrong there.
-- Behind the code stand the first words of an error or a warning, and before them how many more the line has. Kea draws
-- them (`words.rs` of the app).
vim.diagnostic.config({
  severity_sort = true,
  virtual_text = {
    severity = { min = vim.diagnostic.severity.WARN },
    spacing = 2,
    prefix = function(_, nth, count)
      return nth == count and count > 1 and ('+%d'):format(count - 1) or ''
    end,
    format = function(one)
      return vim.trim(one.message):match('[^\r\n]*')
    end,
  },
  jump = {
    on_jump = function()
      vim.diagnostic.open_float({ scope = 'cursor' })
    end,
  },
})

-- Many at the same place get one line under it. Neovim tells Kea of what each highlight is made, so 3,000 lines on top of
-- each other are 225 MB, and no key goes through meanwhile.
local lines = vim.diagnostic.handlers.underline
local show = lines.show
lines.show = function(namespace, buf, found, options)
  local seen = {}
  found = vim.tbl_filter(function(one)
    local place = ('%s %s %s %s %s'):format(one.lnum, one.col, one.end_lnum, one.end_col, one.severity)
    for tag in pairs(one._tags or {}) do
      place = place .. ' ' .. tag
    end
    local is_new = not seen[place]
    seen[place] = true
    return is_new
  end, found)
  return show(namespace, buf, found, options)
end

-- With each answer of a language server in Insert mode, Neovim takes away what it shows, and brings the new ones only
-- after Insert. The old ones stay until then, so that nothing flickers.
local kept = {}
for _, name in ipairs({ 'signs', 'underline', 'virtual_text' }) do
  local handler = vim.diagnostic.handlers[name]
  local hide = handler.hide
  handler.hide = function(namespace, buf)
    if vim.api.nvim_get_mode().mode:sub(1, 1) ~= 'i' or vim.diagnostic.config().update_in_insert then
      return hide(namespace, buf)
    end
    kept[name .. namespace .. ' ' .. buf] = function()
      hide(namespace, buf)
    end
  end
end
vim.api.nvim_create_autocmd('InsertLeave', {
  group = vim.api.nvim_create_augroup('kea_setup_diagnostics', {}),
  callback = function()
    local now = kept
    kept = {}
    for _, hide in pairs(now) do
      hide()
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
for _, kind in ipairs({ ':', '/', '?' }) do
  vim.keymap.set('n', 'q' .. kind, kind .. '<Cmd>lua kea_editor.history()<CR>', { desc = 'The commands of before' })
end
-- `q` alone ends a recording, and must not wait for a second key then. A mapping that the person changed or removed
-- stays as it is.
local group = vim.api.nvim_create_augroup('kea_setup_command', {})
local ours = {}
vim.api.nvim_create_autocmd('RecordingEnter', {
  group = group,
  callback = function()
    for _, kind in ipairs({ ':', '/', '?' }) do
      local now = vim.fn.maparg('q' .. kind, 'n', false, true)
      if now.buffer == 0 and (now.rhs or ''):find('kea_editor.history()', 1, true) then
        table.insert(ours, now)
        vim.keymap.del('n', 'q' .. kind)
      end
    end
  end,
})
vim.api.nvim_create_autocmd('RecordingLeave', {
  group = group,
  callback = vim.schedule_wrap(function()
    for _, before in ipairs(ours) do
      vim.fn.mapset('n', false, before)
    end
    ours = {}
  end),
})
-- The panes and tabs of Kea. `:Kea` does what the command after it does when somebody types it, for your own mappings.
vim.api.nvim_create_user_command('Kea', function(cmd)
  kea_editor.run(cmd.args)
end, { nargs = '+', complete = 'command', desc = 'A command for the panes and tabs of Kea' })
local function window(keys, does)
  vim.keymap.set({ 'n', 'x' }, '<C-w>' .. keys, function(count)
    kea_editor.window(does, count or vim.v.count)
  end, { desc = 'Panes of Kea' })
end
for key in ('hjklwtbpsvnqcoxr'):gmatch('.') do
  window(key, key)
  window('<C-' .. key .. '>', key)
end
for key in ('WSRHJKLT=+->_^'):gmatch('.') do
  window(key, key)
end
for keys, key in pairs({ ['<lt>'] = '<', ['<Bar>'] = '|', ['<Left>'] = 'h', ['<Down>'] = 'j', ['<Up>'] = 'k', ['<Right>'] = 'l' }) do
  window(keys, key)
end
for keys, does in pairs({ gt = 'next', gT = 'previous', ['<C-PageDown>'] = 'next', ['<C-PageUp>'] = 'previous' }) do
  vim.keymap.set('n', keys, function()
    kea_editor.run((vim.v.count > 0 and vim.v.count or '') .. 'tab' .. does)
  end, { desc = does == 'next' and 'Next tab' or 'Previous tab' })
end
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

-- A loop without an end in the person's file would lock them out of every editor. So it becomes an error, which has the
-- file and the line, and the editor goes on. Only time that Lua itself works counts, and not a download or a question.
-- The compiler is off until then, because it never looks at the hook.
local LONGEST = 5
local from = os.clock()
jit.off()
debug.sethook(function()
  if os.clock() - from > LONGEST then
    from = os.clock()
    error(('this ran for %d seconds, so Kea stopped it'):format(LONGEST), 2)
  end
end, '', 1000000)
-- `editor.lua` calls it too, because a setup can keep the event away, such as with `eventignore`.
function _G.kea_setup_ran()
  debug.sethook()
  jit.on()
  _G.kea_setup_ran = nil
end
vim.api.nvim_create_autocmd('VimEnter', {
  group = group,
  once = true,
  callback = _G.kea_setup_ran,
})
