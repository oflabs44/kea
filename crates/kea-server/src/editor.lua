-- What the server puts into Neovim, called as `kea_editor.<name>(...)`. `...` is its channel.
--
-- A server that starts later runs this file again in the same Neovim, also a newer version of it.
-- What must outlive that is in `kea_kept` and in the windows, and keeps its meaning in every version:
-- - `w:kea_pane`: the pane that a window belongs to.
-- - `w:kea_turn`: when the window was entered last, as a number that grows.
-- - `w:kea_swap`: the swap file that was there when its file opened.
-- - `w:kea_file`: the name by which its file was opened, its buffer, and the name of that buffer.
-- - `kea_kept.turn`: the last such number. `kea_kept.pane`: the pane that was entered last.
-- - `kea_kept.copied`: what was copied last, by register: its lines and its type.
-- - `kea_kept.paused`: what somebody was in the middle of in each pane that lost the keys to another one.
-- - `kea_kept.sizes`: the columns and rows of each pane, which Neovim's own layout does not change.
--
-- A pane shows one window: of those that belong to it, the one that was entered last. A window that
-- Neovim opens by itself (`:split`, `:help`) belongs to the pane that it came from. So it covers that
-- pane, and when it closes, the window before it is there again.
local channel = ...
local api = vim.api

_G.kea_kept = _G.kea_kept or { turn = 0 }
local kept = _G.kea_kept
kept.sizes = kept.sizes or {}
kept.copied = kept.copied or {}
kept.paused = kept.paused or {}
local M = {}
_G.kea_editor = M

-- Runs `f`, and raises its error as the message alone. From Kea v1 (`src/editor.lua`).
local function plainly(f, ...)
  local ok, result = pcall(f, ...)
  if not ok then
    local message = tostring(result):gsub('^Vim%(%a+%):', ''):gsub('^[^:]*:%d+: ', '')
    message = message:gsub('^Vim%(%a+%):', '')
    error(message, 0)
  end
  return result
end

-- A window of the layout, and not one that floats over it.
local function is_real(win)
  return api.nvim_win_is_valid(win) and api.nvim_win_get_config(win).relative == ''
end

local function pane_of(win)
  return vim.w[win].kea_pane
end

-- Whether a buffer has text that would be lost. Adapted from Kea v1 (`src/editor.lua`).
local function is_unsaved(buf)
  local kind = vim.bo[buf].buftype
  return vim.bo[buf].modified and (kind == '' or kind == 'acwrite')
end

-- The window that each pane shows.
local function shown()
  local found = {}
  for _, win in ipairs(api.nvim_list_wins()) do
    local pane = is_real(win) and pane_of(win)
    if pane and (not found[pane] or (vim.w[win].kea_turn or 0) > (vim.w[found[pane]].kea_turn or 0)) then
      found[pane] = win
    end
  end
  return found
end

local function enter(win, pane)
  kept.turn = kept.turn + 1
  vim.w[win].kea_turn = kept.turn
  if pane then
    vim.w[win].kea_pane = pane
  end
end

-- The name of the file in a window, as somebody gave it. Neovim follows the links to a folder, and gives a
-- file that it has already the name from before.
local function name_of(win)
  local buf = api.nvim_win_get_buf(win)
  -- `acwrite`: a plugin saves it, such as a folder in oil.nvim.
  local is_file = vim.list_contains({ '', 'acwrite' }, vim.bo[buf].buftype)
  local name = is_file and api.nvim_buf_get_name(buf) or ''
  local given = vim.w[win].kea_file
  return given and given.buf == buf and given.name == name and given.file or name
end

-- What the server heard last of each pane: whether its file has text that is not saved.
local told = {}

-- Tells the server which pane shows which window, always all of them: so a lost message does no harm.
local function tell()
  local panes = {}
  for pane, win in pairs(shown()) do
    -- `winwidth()` gives the size of the grid, and `nvim_win_get_width()` the one of the layout.
    local size = kept.sizes[pane] or { vim.fn.winwidth(win), vim.fn.winheight(win) }
    told[pane] = is_unsaved(api.nvim_win_get_buf(win))
    table.insert(panes, { pane, win, name_of(win), size[1], size[2], told[pane] })
  end
  -- Between two servers nobody listens.
  pcall(vim.rpcnotify, channel, 'kea_panes', panes, kept.pane or 0, vim.fn.reg_recording())
end

local waits = false
local function tell_soon()
  if waits then
    return
  end
  waits = true
  vim.schedule(function()
    waits = false
    for _, win in ipairs(api.nvim_list_wins()) do
      if is_real(win) and not pane_of(win) and kept.pane then
        vim.w[win].kea_pane = kept.pane
      end
    end
    tell()
  end)
end

local group = api.nvim_create_augroup('kea_editor', { clear = true })
api.nvim_create_autocmd('WinEnter', {
  group = group,
  callback = function()
    local win = api.nvim_get_current_win()
    if is_real(win) then
      enter(win, pane_of(win) or kept.pane)
      kept.pane = pane_of(win)
    end
    tell_soon()
  end,
})
api.nvim_create_autocmd({ 'WinNew', 'WinClosed', 'BufWinEnter', 'BufFilePost', 'RecordingEnter', 'RecordingLeave' }, {
  group = group,
  callback = tell_soon,
})
-- It comes only when a file gets its first change, or has none any more, and not at each key.
local function tell_unsaved()
  for pane, win in pairs(shown()) do
    if is_unsaved(api.nvim_win_get_buf(win)) ~= told[pane] then
      return tell_soon()
    end
  end
end
api.nvim_create_autocmd('OptionSet', { group = group, pattern = 'modified', callback = tell_unsaved })
if vim.fn.exists('##BufModifiedSet') == 1 then
  -- Neovim 0.12. It says nothing of a buffer that is not the current one, so this also looks when it is idle.
  api.nvim_create_autocmd({ 'BufModifiedSet', 'BufWritePost', 'SafeState' }, { group = group, callback = tell_unsaved })
end

-- What Kea draws itself, Neovim must not write as text. An option that an autocommand sets has no `OptionSet`.
-- - `winbar`: a pane has a title of Kea's own. It would also take one of the rows that the server counts on.
-- - `foldtext`: without it, a closed fold is its first line in its own colours, and Kea adds how many lines it has.
-- - `fillchars`: no dots after a fold, and no dashes in the rows that a diff leaves free.
local function no_text()
  for _, name in ipairs({ 'winbar', 'foldtext' }) do
    if vim.go[name] ~= '' then
      vim.go[name] = ''
    end
  end
  local fills = { fold = ' ', diff = ' ' }
  if not (vim.go.fillchars:find('fold: ') and vim.go.fillchars:find('diff: ')) then
    vim.opt_global.fillchars:append(fills)
  end
  for _, win in ipairs(api.nvim_list_wins()) do
    if is_real(win) then
      for _, name in ipairs({ 'winbar', 'foldtext' }) do
        if vim.wo[win][name] ~= '' then
          vim.wo[win][0][name] = ''
        end
      end
      local own = vim.wo[win].fillchars
      if not (own:find('fold: ') and own:find('diff: ')) then
        api.nvim_win_call(win, function()
          vim.opt_local.fillchars:append(fills)
        end)
      end
    end
  end
end
api.nvim_create_autocmd('OptionSet', {
  group = group,
  pattern = { 'winbar', 'foldtext', 'fillchars' },
  callback = no_text,
})
api.nvim_create_autocmd('SafeState', { group = group, callback = no_text })

-- Says how many lines each closed fold of a window has, from top to bottom, before Neovim sends its rows.
local told_folds = {}
api.nvim_set_decoration_provider(api.nvim_create_namespace('kea_folds'), {
  on_win = function(_, win, buf, top)
    local folds = {}
    api.nvim_win_call(win, function()
      local line, last = top + 1, api.nvim_buf_line_count(buf)
      -- Each fold has a row, and each other line one or more.
      for _ = 1, vim.fn.winheight(0) do
        if line > last then
          break
        end
        local ends = vim.fn.foldclosedend(line)
        if ends > 0 then
          table.insert(folds, ends - line + 1)
        end
        line = math.max(ends, line) + 1
      end
    end)
    if not vim.deep_equal(folds, told_folds[win] or {}) then
      told_folds[win] = folds
      pcall(vim.rpcnotify, channel, 'kea_folds', win, folds)
    end
    return false
  end,
})

-- Neovim names a highlight by the end of its chain of links, so a doc comment and a brace of Lua are both
-- `Special`. These groups mean something else for Kea than the one that they link to (`look.rs` of the app). Each
-- gets a copy of what it resolves to: it looks the same in Neovim, and arrives by its own name. From Kea v1
-- (`src/chrome.lua`).
local own_names = vim.split(
  'Question Macro StorageClass Character SpecialComment SpecialKey Tag @attribute @character @constructor @constructor.lua '
    .. '@function.builtin @type.builtin @module.builtin @variable.builtin @punctuation.special @string.special.url '
    .. '@tag @tag.builtin @tag.delimiter @markup @markup.quote @markup.raw @markup.link '
    .. 'DiagnosticSignError DiagnosticSignWarn DiagnosticSignInfo DiagnosticSignHint '
    .. 'LspReferenceText LspReferenceRead LspReferenceWrite LspReferenceTarget LspSignatureActiveParameter '
    .. 'LspInlayHint LspCodeLens LspCodeLensSeparator SnippetTabstop SnippetTabstopActive',
  ' '
)
local function keep_names()
  for _, name in ipairs(own_names) do
    local own = api.nvim_get_hl(0, { name = name })
    if own.link or next(own) == nil then
      local resolved = api.nvim_get_hl(0, { name = name, link = false })
      -- One without a look would not arrive at all.
      if next(resolved) ~= nil then
        api.nvim_set_hl(0, name, resolved)
      end
    end
  end
end
-- A colour scheme begins with `:hi clear`, which brings the links back.
api.nvim_create_autocmd('ColorScheme', { group = group, callback = keep_names })

function M.has_unsaved()
  return vim.iter(api.nvim_list_bufs()):any(is_unsaved)
end

-- A file opens for `kea edit`, which is no input of a person.
local opens = false

-- A swap file of the current file in the other folders for them (`setup.lua`). Neovim itself looks only in
-- the one where it makes its own.
local function other_swap()
  -- Neovim names it by the real file, not by a link to it.
  local file = api.nvim_buf_get_name(0)
  local name = (vim.uv.fs_realpath(file) or file):gsub('/', '%%')
  for _, folder in ipairs(vim.list_slice(vim.opt.directory:get(), 2)) do
    -- A second Neovim with the file made the `.swo`, and it can be the only one that is left.
    for _, ending in ipairs({ '.swp', '.swo' }) do
      local swap = vim.fs.joinpath(folder, name .. ending)
      -- Its own can be there, when Neovim cannot write into the first folder.
      if vim.uv.fs_stat(swap) and swap ~= vim.fn.swapname('%') then
        return swap
      end
    end
  end
end

-- Shows `file` in a new window for `pane`. Gives the swap file of another Neovim, when there is one: it
-- runs, or ended before it saved. Neovim would ask what to do at a prompt, which holds up everything.
function M.open(pane, file, line, own_folder)
  local there = shown()[pane]
  if there then
    return vim.w[there].kea_swap or vim.NIL
  end
  local win = api.nvim_get_current_win()
  if kept.pane or not is_real(win) then
    win = plainly(api.nvim_open_win, 0, false, { split = 'below', win = -1 })
  else
    kept.pane = pane
  end
  enter(win, pane)
  local asks = api.nvim_create_autocmd('SwapExists', {
    group = group,
    callback = function()
      vim.v.swapchoice = 'e'
      vim.w[win].kea_swap = vim.v.swapname
    end,
  })
  opens = true
  local ok, err = pcall(api.nvim_win_call, win, function()
    if own_folder then
      vim.cmd.lcd(vim.fn.fnameescape(vim.fs.dirname(file)))
    end
    -- To read it again would lose that text, so Neovim refuses it.
    local buf = vim.fn.bufexists(file) == 1 and vim.fn.bufadd(file)
    if buf and is_unsaved(buf) then
      api.nvim_win_set_buf(0, buf)
    else
      plainly(vim.cmd.edit, vim.fn.fnameescape(file))
      vim.w[win].kea_swap = vim.w[win].kea_swap or other_swap()
    end
    buf = api.nvim_get_current_buf()
    vim.w[win].kea_file = { file = file, buf = buf, name = api.nvim_buf_get_name(buf) }
    if line ~= vim.NIL then
      api.nvim_win_set_cursor(0, { math.min(line, api.nvim_buf_line_count(0)), 0 })
      vim.cmd('normal! zz')
    end
  end)
  opens = false
  api.nvim_del_autocmd(asks)
  if not ok then
    -- The last window cannot go, and the server ends this Neovim then.
    pcall(api.nvim_win_close, win, false)
    error(err, 0)
  end
  tell()
  return vim.w[win].kea_swap or vim.NIL
end

-- Draws the window of `pane`, also in a tab page that is not the current one. Neovim sends the lines
-- before it sends this answer. The cursor is from 0.
function M.draw(pane)
  local win = shown()[pane]
  if not win then
    error('the pane has no window', 0)
  end
  local at = api.nvim_win_call(win, function()
    vim.cmd('redraw!')
    return { vim.fn.winline() - 1, vim.fn.wincol() - 1 }
  end)
  vim.cmd('redraw')
  return { win, at[1], at[2] }
end

local function runs(buf)
  return vim.bo[buf].buftype == 'terminal' and vim.fn.jobwait({ vim.bo[buf].channel }, 0)[1] == -1
end

-- Closes the windows of `pane`, or does nothing and says why:
-- - `closed`: they are gone.
-- - `quits`: they were the last ones, and Neovim ends now.
-- - `unsaved`, `runs`: text would be lost, or a program in it would end.
-- Text in a buffer that no window shows stays in Neovim, so it only counts for the last pane.
function M.close(pane)
  local mine, others, bufs = {}, false, {}
  for _, win in ipairs(api.nvim_list_wins()) do
    if is_real(win) then
      if pane_of(win) == pane then
        table.insert(mine, win)
        table.insert(bufs, api.nvim_win_get_buf(win))
      else
        others = true
      end
    end
  end
  for _, buf in ipairs(others and bufs or api.nvim_list_bufs()) do
    if is_unsaved(buf) then
      return 'unsaved'
    elseif runs(buf) then
      return 'runs'
    end
  end
  if not others then
    vim.schedule(function()
      -- Without `!`, so Neovim itself refuses when there is something to lose after all.
      local confirm = vim.o.confirm
      vim.o.confirm = false
      pcall(vim.cmd, 'qall')
      vim.o.confirm = confirm
    end)
    return 'quits'
  end
  for _, win in ipairs(mine) do
    plainly(api.nvim_win_close, win, false)
  end
  tell()
  return 'closed'
end

function M.keep_size(win, cols, rows)
  kept.sizes[pane_of(win) or 0] = { cols, rows }
end

-- The server knows this error (`nvim.rs`).
local function waits_unless(free)
  if not free then
    error('kea_waits', 0)
  end
end

-- Neovim does not draw its windows in a half-typed command, or while a script waits for a key
-- (`getchar()`, the `S` of `state()`). An open completion menu (`a`) also has the `S`, and it draws then.
function M.can_draw()
  local state = vim.fn.state('Sa')
  waits_unless(vim.fn.mode():sub(1, 1) ~= 'c' and (state == '' or state:find('a') ~= nil))
end

-- Whether the last key still runs. Neovim runs what is scheduled when it waits for the next one.
local key_runs = false

-- Whether it ran all that somebody typed. For `state()`, a terminal of its own is never idle, and neither is
-- Insert mode with an open completion menu (`a`), which opens by itself as one types.
function M.is_idle()
  return vim.fn.state('S') == '' or vim.fn.mode() == 't' or (vim.fn.state('a') ~= '' and not key_runs)
end

-- Places in the text that stay right when somebody else changes it meanwhile.
local places = api.nvim_create_namespace('kea_paused')
local function mark(id, line, col)
  local row = math.min(line, api.nvim_buf_line_count(0)) - 1
  local text = api.nvim_buf_get_lines(0, row, row + 1, true)[1]
  api.nvim_buf_set_extmark(0, places, row, math.min(col, #text), { id = id })
end
local function go_to(id)
  local at = api.nvim_buf_get_extmark_by_id(0, places, id, {})
  api.nvim_buf_del_extmark(0, places, id)
  if not at[1] then
    return false
  end
  api.nvim_win_set_cursor(0, { at[1] + 1, at[2] })
  return at[2] >= #api.nvim_get_current_line()
end

-- The keys go to `pane`, and the server ends the mode here. This keeps what `resume` needs to go on with it, or
-- the next text of the person would run as commands. Gives false when it cannot go on later: in the middle of a
-- command (after `d`), a question, the window with the last commands (`q:`), or a float, which often closes when
-- the keys leave it.
function M.pause(pane)
  -- Neovim itself can have gone to the window of `pane`, which still has to go on with what it was doing.
  if not kept.pane or kept.pane == pane and kept.paused[pane] then
    return true
  end
  kept.paused[kept.pane] = nil
  local mode, line = vim.fn.mode(1), vim.fn.getcmdtype()
  local kind = mode:sub(1, 1)
  local one = mode:match('^ni') ~= nil
  if mode == 'r' or mode == 'rm' then
    -- A message that waits for any key. It is no command.
    return true
  elseif not is_real(api.nvim_get_current_win()) then
    return false
  elseif mode:match('^no') or mode == 'r?' or vim.fn.getcmdwintype() ~= '' then
    return false
  elseif kind == 'c' and not (line == ':' or line == '/' or line == '?') then
    return false
  elseif not one and not M.is_idle() then
    return false
  elseif kind == 'n' and not one then
    return true
  end
  local was = { win = api.nvim_get_current_win(), buf = api.nvim_get_current_buf(), mode = mode }
  if kind == 'c' then
    was.kind, was.line, was.at = line, vim.fn.getcmdline(), vim.fn.getcmdpos()
  else
    mark(2 * kept.pane, vim.fn.line('.'), vim.fn.col('.') - 1)
    if ('vV\22sS\19'):find(kind, 1, true) then
      local other = vim.fn.getpos('v')
      mark(2 * kept.pane + 1, other[2], other[3] - 1)
    end
  end
  kept.paused[kept.pane] = was
  return true
end

local typed_before
function M.type_before()
  vim.fn.setcmdline(typed_before.line, typed_before.at)
end

local function resume(pane)
  local was = kept.paused[pane]
  kept.paused[pane] = nil
  if not was or was.win ~= api.nvim_get_current_win() or was.buf ~= api.nvim_get_current_buf() then
    return
  end
  local kind = was.mode:sub(1, 1)
  if kind == 'c' then
    typed_before = was
    local rest = api.nvim_replace_termcodes('<Cmd>lua kea_editor.type_before()<CR>', true, false, true)
    api.nvim_feedkeys(was.kind .. rest, 'n', false)
  elseif kind == 't' then
    vim.cmd.startinsert()
  elseif kind == 'i' or kind == 'R' or kind == 'n' then
    local starts = { i = 'startinsert', R = 'startreplace', V = 'startgreplace' }
    local how = kind == 'n' and was.mode:sub(3, 3):gsub('I', 'i') or was.mode:match('^Rv') and 'V' or kind
    vim.cmd({ cmd = starts[how], bang = go_to(2 * pane) })
    if kind == 'n' then
      -- One command, and then the mode goes on.
      api.nvim_feedkeys('\15', 'n', false)
    end
  else
    go_to(2 * pane + 1)
    local selects = { s = 'v', S = 'V', ['\19'] = '\22' }
    vim.cmd.normal({ selects[kind] or kind, bang = true })
    go_to(2 * pane)
    if selects[kind] then
      vim.cmd.normal({ '\7', bang = true })
    end
  end
end

function M.focus(pane)
  local win = shown()[pane]
  if not win then
    error('the pane has no window', 0)
  end
  api.nvim_set_current_win(win)
  -- It can have been the current one already, when the window of another pane closed. Then nothing
  -- else tells the server, and it would end the mode before each key.
  if kept.pane ~= pane then
    kept.pane = pane
    tell()
  end
  resume(pane)
end

-- Makes the tab page of `win` current for a moment, with no autocommand, and goes back. The server
-- also leaves when something between the two failed.
local back, before
function M.visit(win)
  -- From the window with the last commands (`q:`), Neovim goes to no other one.
  waits_unless(vim.fn.getcmdwintype() == '')
  local page = api.nvim_win_get_tabpage(win)
  back = { ignored = vim.o.eventignore, page = api.nvim_get_current_tabpage() }
  vim.o.eventignore = 'all'
  plainly(api.nvim_set_current_tabpage, page)
end
function M.leave()
  local was, small = back, before
  back, before = nil, nil
  if small then
    pcall(api.nvim_set_option_value, 'statuscolumn', small.column, { win = small.win, scope = 'local' })
    pcall(api.nvim_win_call, small.win, function()
      vim.fn.winrestview(small.view)
    end)
  end
  if was then
    pcall(vim.cmd, 'redraw')
    pcall(api.nvim_set_current_tabpage, was.page)
    vim.o.eventignore = was.ignored
  end
end

-- Neovim sends a new client only what changes, so a server that starts later has empty rows. Attaching
-- in another way than with `ext_multigrid` would send all, and can end Neovim
-- (`docs/decisions/3-editor-layout.md`, point 7). So this makes it say again where the windows of each
-- tab page are, and then each window is made as small as one cell, and large again (`shrink`, `grow`).
function M.place_again()
  M.can_draw()
  waits_unless(vim.fn.getcmdwintype() == '')
  local ignored, here = vim.o.eventignore, api.nvim_get_current_tabpage()
  vim.o.eventignore = 'all'
  local ok, err = pcall(function()
    for _, page in ipairs(api.nvim_list_tabpages()) do
      api.nvim_set_current_tabpage(page)
      vim.cmd('tab split')
      vim.cmd('tabclose')
      api.nvim_set_current_tabpage(page)
      vim.cmd('redraw')
    end
  end)
  pcall(api.nvim_set_current_tabpage, here)
  vim.o.eventignore = ignored
  if not ok then
    error(err, 0)
  end
end

-- What a grid gets back is new for Neovim, so it sends it. The one cell that stays gets another text
-- meanwhile. A small window scrolls, so `leave` gives it its view back. The server does all of it in one
-- step.
function M.shrink(win)
  local view = api.nvim_win_call(win, vim.fn.winsaveview)
  before = { win = win, view = view, column = vim.wo[win].statuscolumn }
  api.nvim_set_option_value('statuscolumn', '\u{E000}', { win = win, scope = 'local' })
end
function M.grow(win)
  vim.cmd('redraw')
  api.nvim_set_option_value('statuscolumn', before.column, { win = win, scope = 'local' })
end

-- The clipboard is the one of the person at the window, on whatever machine that is. The server gives a copy
-- to the client that typed last, and asks it for a paste.
--
-- Only while a typed key runs. What runs by itself (a timer, a job, a file that opens) can be the work of an
-- agent, so it has the clipboard of this Neovim alone.
local key_mode = ''
vim.on_key(function(_, typed)
  key_mode = vim.fn.mode(1)
  -- A message goes with the next key. Neovim would leave it there, and says nothing when the same one comes again.
  -- Only when there is one, and at once: Neovim would do it after the key, and then also take away the keys of a
  -- command that is not whole (`2d`), which the footer shows.
  if typed and typed ~= '' and not key_mode:find('^[crt!]') and vim.fn.state() == '' then
    if vim.fn.screenstring(vim.o.lines - vim.o.cmdheight + 1, 1):find('%S') then
      api.nvim_echo({ { '' } }, false, {})
      vim.cmd.redraw()
    end
  end
  if not key_runs then
    key_runs = true
    vim.schedule(function()
      key_runs = false
    end)
  end
end, api.nvim_create_namespace('kea_keys'))
local function is_typed()
  if opens or M.is_idle() then
    return false
  end
  -- After `d`, or after Ctrl+O in Insert mode, Neovim waits for the rest and is not idle either. Then the last key
  -- came in the mode before.
  local mode = vim.fn.mode(1)
  if mode:match('^no') then
    return key_mode:match('^no') ~= nil
  elseif mode:match('^ni') then
    return not key_mode:match('^[iR]')
  end
  return true
end
local function copy(register)
  return function(lines, kind)
    kept.copied[register] = { lines, kind }
    if not is_typed() then
      return
    end
    local text = table.concat(lines, '\n')
    -- In JSON, a control character is up to 6 bytes, and a frame has at most 4 MiB.
    local _, controls = text:gsub('%c', '')
    if #text > 1048576 or #text + 5 * controls > 3000000 then
      vim.notify('Kea: this text is too long for the clipboard. A paste in this editor has it.', vim.log.levels.WARN)
    else
      -- Between two servers nobody listens.
      pcall(vim.rpcnotify, channel, 'kea_copy', register, text)
    end
  end
end
local function paste(register)
  return function()
    local mine = kept.copied[register] or { {}, 'v' }
    if not is_typed() then
      return mine
    end
    local ok, text = pcall(vim.rpcrequest, channel, 'kea_paste', register)
    if not ok or text == vim.NIL or text == nil then
      -- No window typed this, but a command, such as one of an agent.
      return mine
    elseif text == false then
      vim.schedule(function()
        vim.notify('Kea: the window did not give its clipboard, so nothing was pasted.', vim.log.levels.WARN)
      end)
      return { {}, 'v' }
    elseif text == table.concat(mine[1], '\n') then
      -- It also knows whether this was a block.
      return mine
    end
    return vim.split(text, '\r?\n')
  end
end
-- Without a server (`0`), what is there stays.
if channel ~= 0 then
  vim.g.clipboard = {
    name = 'Kea',
    copy = { ['+'] = copy('+'), ['*'] = copy('*') },
    paste = { ['+'] = paste('+'), ['*'] = paste('*') },
  }
  -- The setup can have used another one already (`:help provider-reload`).
  vim.g.loaded_clipboard_provider = nil
  vim.cmd('runtime autoload/provider/clipboard.vim')
end

-- The window asks for rows ahead of the text and gives them back, and Neovim takes its cursor along with them. So the
-- cursor goes to where the rows that stay would have moved it: when the wheel rests, and before the next key.
local wheel = { [vim.keycode('<ScrollWheelDown>')] = true, [vim.keycode('<ScrollWheelUp>')] = true }
-- The cursor of each window, before the first event of the wheel. Neovim does not always say which one is under it.
local before = {}
local rests = assert(vim.uv.new_timer())

-- Whether Neovim leaves the cursor in this line of the window, with `scrolloff`.
local function can_stay(win, line, off)
  local info = vim.fn.getwininfo(win)[1]
  local top = info.winrow + info.winbar
  local first = vim.fn.screenpos(win, line, 1).row
  local last = vim.fn.screenpos(win, line, math.max(1, vim.fn.col({ line, '$' }, win) - 1)).row
  return (line == 1 or first >= top + off)
    and last > 0
    and (line == api.nvim_buf_line_count(info.bufnr) or last < top + info.height - off)
end

local function put_back()
  for win, was in pairs(before) do
    if api.nvim_win_is_valid(win) and api.nvim_win_get_buf(win) == was.buf then
      local now = api.nvim_win_get_cursor(win)[1]
      local off = math.min(vim.wo[win].scrolloff, math.floor((vim.fn.getwininfo(win)[1].height - 1) / 2))
      -- From its line to where Neovim took it: the first one that is in view.
      local line = math.max(vim.fn.line('w0', win), math.min(was.at[1], vim.fn.line('w$', win)))
      local step = now > line and 1 or -1
      while line ~= now and not can_stay(win, line, off) do
        line = line + step
      end
      if now ~= line and now ~= was.at[1] then
        api.nvim_win_set_cursor(win, { line, was.at[2] })
      end
    end
  end
end

vim.on_key(function(key)
  if not wheel[key] then
    if next(before) then
      rests:stop()
      put_back()
      before = {}
    end
    return
  end
  if not next(before) then
    for _, win in ipairs(api.nvim_tabpage_list_wins(0)) do
      if api.nvim_win_get_config(win).relative == '' then
        before[win] = { buf = api.nvim_win_get_buf(win), at = api.nvim_win_get_cursor(win) }
      end
    end
  end
  -- Over a slow link, the window gives the rows back later. So it is done again, until nothing came for a second.
  local count = 0
  rests:start(150, 150, vim.schedule_wrap(function()
    count = count + 1
    put_back()
    if count >= 7 then
      rests:stop()
      before = {}
    end
  end))
end, api.nvim_create_namespace('kea_wheel'))

-- The first list says that all of this is there. It comes only after the setup of the person.
local function begin()
  -- The footer has the mode and what is recorded.
  vim.o.showmode = false
  -- One row or column for each event of the wheel: the window asks for each one when the text needs it. With another
  -- number, or with a wrapped line that moves in one piece, it would not find the row where the hand left the text.
  local function by_rows()
    vim.o.mousescroll = 'ver:1,hor:1'
    for _, win in ipairs(api.nvim_list_wins()) do
      vim.wo[win].smoothscroll = true
    end
    vim.go.smoothscroll = true
  end
  by_rows()
  api.nvim_create_autocmd('OptionSet', { group = group, pattern = { 'mousescroll', 'smoothscroll' }, callback = by_rows })
  vim.opt.shortmess:append('q')
  keep_names()
  no_text()
  tell()
end
if vim.v.vim_did_enter == 1 then
  begin()
else
  api.nvim_create_autocmd('VimEnter', { group = group, once = true, callback = vim.schedule_wrap(begin) })
end
