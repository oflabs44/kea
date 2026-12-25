-- What the server puts into Neovim, called as `kea_editor.<name>(...)`. `...` is its channel.
--
-- A server that starts later runs this file again in the same Neovim, also a newer version of it.
-- What must outlive that is in `kea_kept` and in the windows, and keeps its meaning in every version:
-- - `w:kea_pane`: the pane that a window belongs to.
-- - `w:kea_turn`: when the window was entered last, as a number that grows.
-- - `w:kea_swap`: the swap file that was there when its file opened.
-- - `w:kea_file`: the name by which its file was opened, its buffer, and the name of that buffer.
-- - `kea_kept.turn`: the last such number. `kea_kept.pane`: the pane that was entered last.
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
  local name = vim.bo[buf].buftype == '' and api.nvim_buf_get_name(buf) or ''
  local given = vim.w[win].kea_file
  return given and given.buf == buf and given.name == name and given.file or name
end

-- Tells the server which pane shows which window, always all of them: so a lost message does no harm.
local function tell()
  local panes = {}
  for pane, win in pairs(shown()) do
    -- `winwidth()` gives the size of the grid, and `nvim_win_get_width()` the one of the layout.
    local size = kept.sizes[pane] or { vim.fn.winwidth(win), vim.fn.winheight(win) }
    table.insert(panes, { pane, win, name_of(win), size[1], size[2] })
  end
  -- Between two servers nobody listens.
  pcall(vim.rpcnotify, channel, 'kea_panes', panes, kept.pane or 0)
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
api.nvim_create_autocmd({ 'WinNew', 'WinClosed', 'BufWinEnter', 'BufFilePost' }, {
  group = group,
  callback = tell_soon,
})

-- Whether a buffer has text that would be lost. Adapted from Kea v1 (`src/editor.lua`).
local function is_unsaved(buf)
  local kind = vim.bo[buf].buftype
  return vim.bo[buf].modified and (kind == '' or kind == 'acwrite')
end

function M.has_unsaved()
  return vim.iter(api.nvim_list_bufs()):any(is_unsaved)
end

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
  api.nvim_del_autocmd(asks)
  if not ok then
    -- The last window cannot go, and the server ends this Neovim then.
    pcall(api.nvim_win_close, win, false)
    error(err, 0)
  end
  tell()
  return vim.w[win].kea_swap or vim.NIL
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

-- The first list says that all of this is there. It comes only after the setup of the person.
if vim.v.vim_did_enter == 1 then
  tell()
else
  api.nvim_create_autocmd('VimEnter', { group = group, once = true, callback = vim.schedule_wrap(tell) })
end
