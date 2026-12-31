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
-- - `kea_kept.watches`: what tells this Neovim that a file in a folder changed.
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

-- What Kea itself says: a title of a few words, and, where they help, a `text` of at most two short sentences and
-- `details`, such as the words of a program. The window draws the parts, and `:messages` has them as lines. A note with
-- the same `id` takes the place of the one before.
local GROUPS = { warning = 'WarningMsg', error = 'ErrorMsg' }
function M.note(says, id)
  local level, parts = says.level or 'info', { says.title }
  table.insert(parts, says.text)
  table.insert(parts, says.details)
  pcall(vim.rpcnotify, channel, 'kea_note', id or vim.NIL, level, says.title, says.text or '', says.details or '')
  api.nvim_echo({ { table.concat(parts, '\n'), GROUPS[level] } }, true, { id = id or 'kea_note' })
end
_G.kea_editor = M
-- Not in the middle of a setup that waits, such as for a download.
if vim.v.vim_did_enter == 1 and _G.kea_setup_ran then
  _G.kea_setup_ran()
end

-- Runs `f`, and raises its error as the message alone. From Kea v1 (`src/editor.lua`).
local function plainly(f, ...)
  local ok, result = pcall(f, ...)
  if not ok then
    local message = tostring(result):gsub('^Vim%(%a+%):', ''):gsub('^[^:]*:%d+: ', '')
    message = message:gsub('^nvim_exec2%(%), line %d+: ', ''):gsub('^Vim%(%a+%):', '')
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

M.is_unsaved = is_unsaved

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
M.shown = shown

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
  -- `acwrite`: a plugin saves it, such as a folder in oil.nvim. A page of the help has a pane of its own.
  local is_file = vim.list_contains({ '', 'acwrite', 'help' }, vim.bo[buf].buftype)
  local name = is_file and api.nvim_buf_get_name(buf) or ''
  local given = vim.w[win].kea_file
  -- The list of a folder is this folder.
  return given and given.buf == buf and given.name == name and given.file or (name:gsub('^oil://', ''))
end
M.name_of = name_of

-- Places in the text that stay right when somebody else changes it meanwhile: where `pause` left each pane.
local places = api.nvim_create_namespace('kea_paused')

-- What somebody is doing in a window, whether it has the keys or lost them to another pane: the mode, the place
-- of the cursor, and the other end of a selection, all as `getpos()` gives them.
local function doing(win)
  local buf = api.nvim_win_get_buf(win)
  if win == api.nvim_get_current_win() then
    return vim.fn.mode(1), vim.fn.getpos('.'), vim.fn.getpos('v')
  end
  local cursor = api.nvim_win_get_cursor(win)
  local at = { buf, cursor[1], cursor[2] + 1, 0 }
  local pane = pane_of(win)
  local was = pane and kept.paused[pane]
  if not was or was.win ~= win or was.buf ~= buf then
    return 'n', at, at
  end
  local function kept_at(id)
    local mark = api.nvim_buf_get_extmark_by_id(buf, places, id, {})
    return mark[1] and { buf, mark[1] + 1, mark[2] + 1, 0 } or at
  end
  return was.mode, kept_at(2 * pane), kept_at(2 * pane + 1)
end

-- A buffer that is read again loses its marks. These are the ones of `pause`, to put them back.
function M.paused_places(buf)
  return api.nvim_buf_get_extmarks(buf, places, 0, -1, {})
end
function M.put_places(buf, marks)
  for _, mark in ipairs(marks) do
    local row = math.min(mark[2], api.nvim_buf_line_count(buf) - 1)
    local text = api.nvim_buf_get_lines(buf, row, row + 1, true)[1]
    api.nvim_buf_set_extmark(buf, places, row, math.min(mark[3], #text), { id = mark[1] })
  end
end

-- A place as an agent gets it: line, column in characters, and column in bytes, all from 1.
local function spot(buf, line, byte)
  local text = api.nvim_buf_get_lines(buf, line - 1, line, false)[1] or ''
  byte = math.min(byte, #text + 1)
  return { line, vim.str_utfindex(text, 'utf-32', byte - 1, false) + 1, byte }
end

local selects = {
  v = 'chars', s = 'chars',
  V = 'lines', S = 'lines',
  ['\22'] = 'block', ['\19'] = 'block',
}

-- The selection of a window, or nil: its kind, its first and its last place, and both ends for `getregion()`.
local function selection(win)
  local mode, a, b = doing(win)
  local kind = selects[mode:sub(1, 1)]
  if not kind then
    return nil
  end
  if a[2] > b[2] or (a[2] == b[2] and a[3] > b[3]) then
    a, b = b, a
  end
  local buf = api.nvim_win_get_buf(win)
  a[1], b[1] = buf, buf
  local first, last = a[3], b[3]
  local last_line = b[2]
  if kind == 'lines' then
    first, last = 1, math.max(vim.fn.col({ b[2], '$' }, win) - 1, 1)
  elseif kind == 'chars' and vim.o.selection == 'exclusive' and (a[2] < b[2] or a[3] < b[3]) then
    -- The cursor is behind the last character, which can be the end of the line before.
    if last == 1 then
      last_line = last_line - 1
      last = #api.nvim_buf_get_lines(buf, last_line - 1, last_line, false)[1] + 1
    else
      local text = api.nvim_buf_get_lines(buf, last_line - 1, last_line, false)[1]
      last = last - 1 + vim.str_utf_start(text, last - 1)
    end
  end
  return { kind, spot(buf, a[2], first), spot(buf, last_line, last) }, a, b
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
    local _, at = doing(win)
    local buf = api.nvim_win_get_buf(win)
    local cursor, is_help = spot(buf, at[2], at[3]), vim.bo[buf].buftype == 'help'
    table.insert(
      panes,
      {
        pane, win, name_of(win), size[1], size[2], told[pane], (selection(win)) or vim.NIL, cursor, is_help,
        M.review_says and M.review_says(win) or vim.NIL,
      }
    )
  end
  -- Between two servers nobody listens.
  pcall(vim.rpcnotify, channel, 'kea_panes', panes, kept.pane or 0, vim.fn.reg_recording())
end

local help_moves, list_moves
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
    help_moves()
    list_moves()
    tell()
  end)
end
M.tell_soon = tell_soon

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

-- Tells it of the cursor and of a selection only when they rest, so that typing costs next to nothing.
local rests = vim.uv.new_timer()
local tell_at_rest = vim.schedule_wrap(tell)
local function moves()
  rests:start(250, 0, tell_at_rest)
end
api.nvim_create_autocmd({ 'CursorMoved', 'CursorMovedI' }, { group = group, callback = moves })
api.nvim_create_autocmd('ModeChanged', {
  group = group,
  pattern = { '*:[vV\22sS\19]*', '[vV\22sS\19]*:*' },
  callback = moves,
})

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
    .. 'DiagnosticVirtualTextError DiagnosticVirtualTextWarn DiagnosticVirtualTextInfo DiagnosticVirtualTextHint '
    .. 'DiagnosticSignError DiagnosticSignWarn DiagnosticSignInfo DiagnosticSignHint '
    .. 'LspReferenceText LspReferenceRead LspReferenceWrite LspReferenceTarget LspSignatureActiveParameter '
    .. 'LspInlayHint LspCodeLens LspCodeLensSeparator SnippetTabstop SnippetTabstopActive OilDir',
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
M.keep_names = keep_names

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

-- Puts the cursor of the current window on a character of a line, both from 1, and that line in the middle. The file
-- can be shorter by now.
local function go_to_place(line, column)
  line = math.min(line, api.nvim_buf_line_count(0))
  -- A zero byte, as in an image, is no text for Vim's functions.
  local text = api.nvim_buf_get_lines(0, line - 1, line, true)[1]:gsub('%z', '\1')
  api.nvim_win_set_cursor(0, { line, math.max(vim.fn.byteidx(text, column - 1), 0) })
  vim.cmd('normal! zvzz')
end

-- For `:edit`: a plain path from the working folder, as somebody types it, so that `%` and `Ctrl+G` say it so. Another
-- one, such as the folder itself or `a://b`, would mean something else.
local function short(file)
  local path = vim.fn.fnamemodify(file, ':.')
  return vim.fn.fnameescape(path:find('^[%w._][^:]*$') and path or file)
end

-- `:edit`, where an error in an autocommand of the setup, or in Neovim's own memory of other files, is said and the
-- file opens all the same, as when somebody types it. Without `emsg_silent`, the first one would stop it in the middle.
local function edit(file)
  vim.v.errmsg = ''
  plainly(vim.cmd.edit, { args = { short(file) }, mods = { silent = false, emsg_silent = true } })
  local why = vim.v.errmsg
  -- Without an error, a plugin took it over, such as oil.nvim a folder.
  if why ~= '' and api.nvim_get_current_buf() ~= vim.fn.bufadd(file) then
    error(why, 0)
  end
  if why ~= '' then
    api.nvim_echo({ { why, 'ErrorMsg' } }, true, {})
  end
end

-- What new windows show, by the number that goes to the server and comes back with `M.open`: a buffer and its view,
-- and a command that runs there.
local gives, given = {}, 0
local function give(what)
  given = given + 1
  gives[given] = what
  return given
end

-- Shows `file` in a new window for `pane`, or what `number` stands for. Gives the swap file of another Neovim, when
-- there is one: it runs, or ended before it saved. Neovim would ask what to do at a prompt, which holds up everything.
function M.open(pane, file, line, own_folder, column, number)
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
  local what = gives[number] or {}
  gives[number or 0] = nil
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
    -- To read one again that is open would lose what is not saved, and say errors that its file type keeps quiet.
    local buf = file ~= '' and vim.fn.bufexists(file) == 1 and vim.fn.bufadd(file)
    if what.buf and api.nvim_buf_is_valid(what.buf) then
      api.nvim_win_set_buf(0, what.buf)
      -- Its options are those of the window where Neovim showed it first.
      if vim.bo.buftype == 'help' then
        api.nvim_exec_autocmds('FileType', { pattern = 'help', modeline = false })
      end
      if what.view then
        vim.fn.winrestview(what.view)
      end
    elseif file == '' then
      vim.cmd.enew()
    elseif buf and (is_unsaved(buf) or api.nvim_buf_is_loaded(buf)) then
      api.nvim_win_set_buf(0, buf)
    else
      edit(file)
      vim.w[win].kea_swap = vim.w[win].kea_swap or other_swap()
      -- After a restart, a page of the help is one again.
      if vim.startswith(file, vim.env.VIMRUNTIME .. '/doc/') then
        vim.bo.buftype, vim.bo.modifiable = 'help', false
      end
    end
    buf = api.nvim_get_current_buf()
    vim.w[win].kea_file = { file = file, buf = buf, name = api.nvim_buf_get_name(buf) }
    if line ~= vim.NIL then
      go_to_place(line, column)
    end
    if what.runs then
      plainly(vim.cmd, what.runs)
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
  M.page_opened(win, line ~= vim.NIL)
  return vim.w[win].kea_swap or vim.NIL
end

-- Shows `file` in the current window, as `:edit` does. Nothing asks first, because the text from before stays open.
function M.turn_to(file, line, column)
  -- So that Ctrl+O leads back, also in the same file.
  vim.cmd("normal! m'")
  local win = api.nvim_get_current_win()
  local is_new = name_of(win) ~= file
  if is_new then
    -- A link can lead to a text that is open and not saved. To read it again would lose that, so Neovim refuses it.
    local buf = vim.fn.bufexists(file) == 1 and vim.fn.bufadd(file)
    if buf and is_unsaved(buf) then
      api.nvim_win_set_buf(win, buf)
    else
      -- Never as one string: the second line of a file name would run as a command.
      plainly(vim.cmd.edit, { args = { short(file) }, mods = { hide = true } })
    end
    buf = api.nvim_get_current_buf()
    vim.w[win].kea_file = { file = file, buf = buf, name = api.nvim_buf_get_name(buf) }
  end
  if line ~= vim.NIL then
    go_to_place(line, column)
  end
  tell()
  if is_new then
    M.page_opened(win, line ~= vim.NIL)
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

-- The buffers with text that would be lost when these panes close. What another window still shows is not lost, and
-- what no window shows stays in Neovim, so that only counts for the last panes.
local function lost(panes)
  local mine, others = {}, {}
  for _, win in ipairs(api.nvim_list_wins()) do
    if is_real(win) then
      local bufs = vim.list_contains(panes, pane_of(win)) and mine or others
      bufs[api.nvim_win_get_buf(win)] = true
    end
  end
  return vim.tbl_filter(function(buf)
    return is_unsaved(buf) and not others[buf] and (mine[buf] or not next(others))
  end, api.nvim_list_bufs())
end

-- The name of its file. Empty: it has none, and `fnamemodify` would give the folder.
local function file_of(buf, how)
  local name = api.nvim_buf_get_name(buf)
  return name ~= '' and vim.fn.fnamemodify(name, how) or ''
end

-- These buffers, each with the name of its file, as short as it can be.
function M.unsaved(panes)
  return vim.tbl_map(function(buf)
    return { buf, file_of(buf, ':~:.') }
  end, lost(panes))
end

-- Writes the text of these buffers.
function M.save(bufs)
  for _, buf in ipairs(bufs) do
    local wrote = api.nvim_buf_call(buf, function()
      return { pcall(plainly, vim.cmd, 'silent write') }
    end)
    if not wrote[1] then
      -- Not in there, where the message gets the place in this code.
      error(wrote[2], 0)
    end
  end
end

-- Kea itself closes windows, and has asked about their text.
local closes = false

-- Closes the windows of `pane`, or does nothing and says why:
-- - `closed`: they are gone.
-- - `quits`: they were the last ones, and Neovim ends now.
-- - `unsaved`, `runs`: text would be lost, or a program in it would end.
-- `unsaved`: `save` writes such text before, `drop` lets it go, and `keep` closes nothing then.
-- `about`: the text that this is for, and with more than that, nothing closes: the buffers that a question named,
-- `shown` for what the pane shows, or `all`.
function M.close(pane, unsaved, about)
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
    if runs(buf) then
      return 'runs'
    end
  end
  if unsaved ~= 'keep' and about ~= 'all' then
    local named = about == 'shown' and bufs or about
    local more = vim.tbl_filter(function(buf)
      return not vim.list_contains(named, buf)
    end, lost({ pane }))
    if #more > 0 then
      return vim.tbl_map(function(buf)
        return file_of(buf, ':~')
      end, more)
    end
  end
  if unsaved == 'save' then
    M.save(lost({ pane }))
  end
  local drops = lost({ pane })
  if #drops > 0 and unsaved ~= 'drop' then
    return 'unsaved'
  end
  if not others then
    vim.schedule(function()
      for _, buf in ipairs(drops) do
        vim.bo[buf].modified = false
      end
      -- Without `!`, so Neovim itself refuses when there is something to lose after all.
      local confirm = vim.o.confirm
      vim.o.confirm = false
      closes = true
      pcall(vim.cmd, 'qall')
      -- It is still here, so nothing is dropped.
      closes = false
      vim.o.confirm = confirm
      for _, buf in ipairs(drops) do
        if api.nvim_buf_is_valid(buf) then
          vim.bo[buf].modified = true
        end
      end
    end)
    return 'quits'
  end
  closes = true
  local ok, why = pcall(function()
    for _, win in ipairs(mine) do
      -- `true` only hides text that is not saved, or that another window shows.
      plainly(api.nvim_win_close, win, true)
    end
  end)
  closes = false
  if not ok then
    error(why, 0)
  end
  for _, buf in ipairs(drops) do
    -- Else the file would open again with the text that somebody dropped.
    plainly(api.nvim_buf_delete, buf, { force = true })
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
-- Insert mode with an open completion menu (`a`), or a command with an open list. Both open by themselves as one types.
function M.is_idle()
  local has_list = vim.fn.state('a') ~= '' or vim.fn.wildmenumode() == 1
  return vim.fn.state('S') == '' or vim.fn.mode() == 't' or (has_list and not key_runs)
end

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

-- How often. The server presses keys of its own before it, and a person does not wait for those.
local focused = 0
function M.focus(pane)
  focused = focused + 1
  local win = shown()[pane]
  if not win then
    error('the pane has no window', 0)
  end
  api.nvim_set_current_win(win)
  -- At once: what `WinEnter` tells later waits behind the next key. When that begins a command, such as `Ctrl+W`, the
  -- server would not know that the pane has the keys, and end the command with the key after it.
  kept.pane = pane
  tell()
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

-- ---- What agents read ----
--
-- Nothing here moves, draws, or changes anything: somebody can be in the middle of whatever they do.

-- What a window or a buffer has: a file, or what it is instead, with Neovim's name for it.
local function holds(buf, file)
  local kind = vim.bo[buf].buftype
  if kind == '' then
    return file ~= '' and 'file' or 'unnamed', file
  end
  return (kind == 'help' or kind == 'terminal') and kind or 'other', api.nvim_buf_get_name(buf)
end

-- A zero byte is a line end in the text that Neovim gives.
local function joined(lines)
  for i, line in ipairs(lines) do
    lines[i] = line:gsub('\n', '\0')
  end
  return table.concat(lines, '\n')
end

-- The first bytes of a text, and never a part of a character.
local function cut(text, most)
  if #text <= most then
    return text, false
  end
  return text:sub(1, most + vim.str_utf_start(text, most + 1)), true
end

-- The last line, up to `last`, with which the text from `first` on has at most `most` bytes. At least `first`.
local function last_that_fits(buf, first, last, most)
  local begin = api.nvim_buf_get_offset(buf, first - 1)
  local low, high = first, last
  while low < high do
    local mid = math.ceil((low + high) / 2)
    if api.nvim_buf_get_offset(buf, mid) - begin <= most then
      low = mid
    else
      high = mid - 1
    end
  end
  return low
end

-- The lines of a block between two corners, until they have more than `most` bytes. `getregion()` can do it too, but
-- with `linebreak` it makes Neovim draw the window again. A tab or a wide letter that is only partly in it gives
-- spaces, as there.
local function block(win, a, b, most)
  local buf = a[1]
  local stops = vim.tbl_map(tonumber, vim.split(vim.bo[buf].vartabstop, ',', { trimempty = true }))
  if #stops == 0 then
    stops = { vim.bo[buf].tabstop }
  end
  -- The cells of a tab. The last width goes on for all tabs after it.
  local function tab(at)
    for i = 1, #stops - 1 do
      if at < stops[i] then
        return stops[i] - at
      end
      at = at - stops[i]
    end
    return stops[#stops] - at % stops[#stops]
  end
  -- Goes through the characters of a line, each with the marks on it: where it begins, its first cell, and the one
  -- after it. It stops when `see` says so, because a line can be very long, and the person waits meanwhile. Gives the
  -- cells of all.
  local function walk(line, see)
    local text = api.nvim_buf_get_lines(buf, line - 1, line, false)[1]
    local at, from = 0, 1
    while from <= #text do
      local chars = { text:match('^[ -~]', from) }
      if #chars == 0 or (text:byte(from + 1) or 0) > 127 then
        -- A zero byte is no text for Vim's functions, and another control character has as many cells.
        local part = text:sub(from, from + 255):gsub('%z', '\1')
        chars = vim.fn.split(part, '\\zs')
        -- The part can end in the middle of the last one.
        if from + #part <= #text and #chars > 1 then
          table.remove(chars)
        end
      end
      for _, char in ipairs(chars) do
        local ends = at + (char == '\t' and tab(at) or char:match('^[ -~]$') and 1 or api.nvim_strwidth(char))
        if see(text:sub(from, from + #char - 1), from, at, ends) then
          return at
        end
        at, from = ends, from + #char
      end
    end
    return at
  end
  local function corner(at)
    local left, right
    local all = walk(at[2], function(char, from, begins, ends)
      if at[3] < from + #char then
        left, right = begins, ends
        return true
      end
    end)
    -- With `virtualedit`, the cursor can be where no character begins.
    if not left or at[4] > 0 then
      left = (left or all) + at[4]
      right = left + 1
    end
    return left, right
  end
  local left, right = corner(a)
  local other_left, other_right = corner(b)
  if vim.o.selection == 'exclusive' and right <= other_left then
    other_right = other_left
  end
  left, right = math.min(left, other_left), math.max(right, other_right)
  -- After `$`, each line goes to its end.
  if win == api.nvim_get_current_win() and vim.fn.winsaveview().curswant == vim.v.maxcol then
    right = math.huge
  end
  local lines, size = {}, 0
  for line = a[2], b[2] do
    local parts = {}
    walk(line, function(char, _, begins, ends)
      if begins >= right or size > most then
        return true
      elseif left <= begins and ends <= right then
        table.insert(parts, char)
        size = size + #char
      elseif left < ends then
        local spaces = math.min(right, ends) - math.max(left, begins)
        table.insert(parts, (' '):rep(spaces))
        size = size + spaces
      end
    end)
    table.insert(lines, table.concat(parts))
    size = size + 1
    if size > most + 1 then
      break
    end
  end
  return lines
end

local function selected_text(win, most)
  local found, a, b = selection(win)
  if not found then
    return vim.NIL
  end
  if found[1] == 'block' then
    local text, is_cut = cut(joined(block(win, a, b, most)), most)
    return { found[1], found[2], found[3], text, is_cut }
  end
  -- Neovim copies all of it before this can cut it, so it gets only the lines that can have a place.
  local fits = last_that_fits(a[1], a[2], b[2], most)
  local is_cut = fits < b[2]
  if is_cut then
    b = { b[1], fits, #api.nvim_buf_get_lines(b[1], fits - 1, fits, false)[1] + 1, 0 }
  end
  local kind = found[1] == 'lines' and 'V' or 'v'
  local text, is_long = cut(joined(vim.fn.getregion(a, b, { type = kind })), most)
  return { found[1], found[2], found[3], text, is_cut or is_long }
end

-- What the person sees in `pane`.
function M.see(pane, most)
  local win = shown()[pane]
  if not win then
    error('the pane has no window', 0)
  end
  local buf = api.nvim_win_get_buf(win)
  local kind, name = holds(buf, name_of(win))
  local mode, at = doing(win)
  local count = api.nvim_buf_line_count(buf)
  local view = vim.fn.getwininfo(win)[1]
  return {
    kind,
    name,
    is_unsaved(buf),
    mode,
    spot(buf, at[2], at[3]),
    count,
    math.min(view.topline, count),
    math.max(math.min(view.botline, count), 1),
    selected_text(win, most),
  }
end

-- The lines `first` to `last` of a pane, or else of a file by one of its names. nil: it is not loaded here.
function M.read(pane, names, first, last, most)
  local buf, name
  if pane ~= vim.NIL then
    local win = shown()[pane]
    if not win then
      error('the pane has no window', 0)
    end
    buf, name = api.nvim_win_get_buf(win), name_of(win)
  else
    for _, loaded in ipairs(api.nvim_list_bufs()) do
      if api.nvim_buf_is_loaded(loaded) and vim.bo[loaded].buftype == '' then
        local file = api.nvim_buf_get_name(loaded)
        if file ~= '' and (vim.list_contains(names, file) or vim.list_contains(names, vim.uv.fs_realpath(file))) then
          buf, name = loaded, names[1]
          break
        end
      end
    end
    if not buf then
      return vim.NIL
    end
  end
  local kind, called = holds(buf, name)
  local count = api.nvim_buf_line_count(buf)
  local ends = last ~= vim.NIL and math.min(last, count) or count
  local text, is_long = '', false
  local fits = ends
  if first <= ends then
    fits = last_that_fits(buf, first, ends, most)
    text, is_long = cut(joined(api.nvim_buf_get_lines(buf, first - 1, fits, false)), most)
  end
  return { kind, called, is_unsaved(buf), count, fits, text, is_long or fits < ends }
end

-- The colours of `count` lines after the first `first` ones of a text that no buffer has, for a preview: the
-- highlights, and the marks in the order in which they cover each other. nil: there are none for it, or it takes too
-- long. Nothing of this can be seen in Neovim. With a parser, as `vim.treesitter.highlighter`, which needs a buffer.

-- For the parser, and again for the query, in nanoseconds.
local BUDGET = 25e6
-- In bytes, and in nanoseconds. Code needs about 1 ms for one.
local PIECE, SLOW_PIECE = 4096, 15e6
-- Code has about 1000 in a preview. Deep nesting has one for each line of each level, and the answer must stay small.
local MOST_MARKS = 20000
-- The languages that it had a text of. With the first one, it also loads the parsers of those inside of it.
local met = {}

-- The highlights that marks have so far, and what gives the place of one there. false: it has no look.
local function palette()
  local highlights, numbers = {}, {}
  return highlights, function(id)
    id = vim.fn.synIDtrans(id)
    if numbers[id] == nil then
      local look = api.nvim_get_hl(0, { id = id, link = false })
      numbers[id] = false
      if next(look) ~= nil then
        local own = { vim.fn.synIDattr(id, 'name'), look.bold == true, look.italic == true, look.underline == true }
        numbers[id] = #highlights
        highlights[#highlights + 1] = own
      end
    end
    return numbers[id]
  end
end

-- Without a parser, the editor has the colours of `syntax/<kind>.vim`, and so has the preview. They need a buffer,
-- which is gone again before anything else runs.

-- So many lines before the preview count, and the first one of the text, without which PHP is no PHP.
local BEFORE = 200
-- Neovim cannot stop inside a line, and nonsense takes eight times as long for twice the bytes. A longer line is empty.
local LONGEST_LINE = 400
-- For all lines, in nanoseconds: as much as a parser has with its pieces and its query.
local SYNTAX_BUDGET = 4 * BUDGET
local function syntax_colours(kind, detect, lines, first, count)
  if not vim.g.syntax_on then
    return nil
  end
  local from = math.max(first - BEFORE, 1)
  local before = first - from + 1
  local near = vim.list_extend({ lines[1] }, lines, from + 1, first + count)
  for at, line in ipairs(near) do
    near[at] = #line > LONGEST_LINE and '' or line
  end
  local highlights, number_of = palette()
  local marks = {}
  local function load()
    -- Such as which shell a script is for.
    if detect then
      detect(api.nvim_get_current_buf())
    end
    for one in vim.gsplit(kind, '.', { plain = true }) do
      -- As Neovim's `synload.vim`.
      vim.cmd(('silent! runtime! syntax/%s.{vim,lua} syntax/%s/*.{vim,lua}'):format(one, one))
    end
  end
  local function mark()
    -- Each line goes on from the one before it. With a gap, Neovim looks for a start itself, in one step without a limit.
    local ends = vim.uv.hrtime() + SYNTAX_BUDGET
    for at, line in ipairs(near) do
      if vim.uv.hrtime() > ends then
        error('it takes too long', 0)
      end
      local open
      for col = 1, at > before and #line or 1 do
        local id = vim.fn.synID(at, col, 1)
        local number = at > before and id ~= 0 and number_of(id)
        if open and open[4] == number then
          open[3] = col
        else
          open = number and { at - before - 1, col - 1, col, number } or nil
          marks[#marks + 1] = open
        end
      end
    end
  end
  -- Not `eventignore`: its own change is an event too. This is private to Neovim. Without it, the preview is plain.
  vim._with({ noautocmd = true }, function()
    local buf = api.nvim_create_buf(false, true)
    local ok, why = pcall(function()
      -- Before the text is there: some syntax files, such as the one of XPM, run commands that they make from it. Nobody
      -- opened this file, so it must not run anything.
      api.nvim_buf_call(buf, load)
      api.nvim_buf_set_lines(buf, 0, -1, false, near)
      api.nvim_buf_call(buf, mark)
    end)
    api.nvim_buf_delete(buf, { force = true })
    if not ok then
      error(why, 0)
    end
  end)
  return { highlights, marks }
end

-- `kind`: its file type. `detect`: see `vim.filetype.match()`.
local function colours_of(kind, detect, text, lines, first, count)
  local last = first + count
  local language = vim.treesitter.language.get_lang(kind)
  if not language or not vim.treesitter.language.add(language) then
    return syntax_colours(kind, detect, lines, first, count)
  end
  local budget = met[language] and BUDGET or 10 * BUDGET
  met[language] = true
  -- A text that is no code can be one long step for the parser, which looks at the clock only between two steps. That
  -- takes seconds, four times as long for twice the text. So each small piece must be quick first, with the languages
  -- inside of it. The second try is for a piece that made Neovim load a parser.
  local function is_quick(piece)
    local start = vim.uv.hrtime()
    vim.treesitter.get_string_parser(piece, language):parse(true)
    return vim.uv.hrtime() - start < SLOW_PIECE
  end
  local pieces_end = vim.uv.hrtime() + 2 * budget
  for at = 1, #text, PIECE do
    local piece = text:sub(at, at + PIECE - 1)
    if not is_quick(piece) and not is_quick(piece) or vim.uv.hrtime() > pieces_end then
      return nil
    end
  end
  local parser = vim.treesitter.get_string_parser(text, language)
  -- `parse()` has no limit, or goes on later when it reaches it. This one ends with its coroutine.
  local _, is_done = coroutine.wrap(parser._parse)(parser, { first, 0, last, 0 }, { timeout = budget })
  if not is_done then
    return nil
  end
  local highlights, number_of = palette()
  local found = {}
  -- Neovim reads a query once, and that takes long, so it does not count.
  parser:for_each_tree(function(_, of)
    vim.treesitter.query.get(of:lang(), 'highlights')
  end)
  local ends = vim.uv.hrtime() + BUDGET
  parser:for_each_tree(function(tree, of)
    local query = vim.treesitter.query.get(of:lang(), 'highlights')
    if not query then
      return
    end
    for id, node, data in query:iter_captures(tree:root(), text, first, last) do
      if vim.uv.hrtime() > ends then
        error('it takes too long', 0)
      end
      local capture = query.captures[id]
      local group = '@' .. capture .. '.' .. of:lang()
      local number = capture:sub(1, 1) ~= '_' and number_of(api.nvim_get_hl_id_by_name(group))
      if number then
        local own = data[id]
        local range = vim.treesitter.get_range(node, text, own)
        local priority = tonumber(data.priority or own and own.priority) or vim.hl.priorities.treesitter
        found[#found + 1] = { priority, #found, range[1], range[2], range[4], range[5], number }
      end
    end
  end)
  table.sort(found, function(a, b)
    return a[1] < b[1] or (a[1] == b[1] and a[2] < b[2])
  end)
  local marks = {}
  for _, one in ipairs(found) do
    local _, _, row, col, end_row, end_col, number = unpack(one)
    for line = math.max(row, first), math.min(end_row, last - 1) do
      local from, to = line == row and col or 0, line == end_row and end_col or #lines[line + 1]
      if from < to then
        if #marks == MOST_MARKS then
          return nil
        end
        marks[#marks + 1] = { line - first, from, to, number }
      end
    end
  end
  return { highlights, marks }
end

local function colours(name, text, first, count)
  local lines = vim.split(text, '\n', { plain = true })
  local kind, detect = vim.filetype.match({ filename = name, contents = lines })
  return kind and colours_of(kind, detect, text, lines, first, count)
end

function M.colours(...)
  local ok, found = pcall(colours, ...)
  return ok and found or vim.NIL
end

-- The clipboard is the one of the person at the window, on whatever machine that is. The server gives a copy
-- to the client that typed last, and asks it for a paste.
--
-- Only while a typed key runs. What runs by itself (a timer, a job, a file that opens) can be the work of an
-- agent, so it has the clipboard of this Neovim alone.
local key_mode = ''
vim.on_key(function()
  key_mode = vim.fn.mode(1)
  if not key_runs then
    key_runs = true
    vim.schedule(function()
      key_runs = false
    end)
  end
end, api.nvim_create_namespace('kea_keys'))
-- Says when a key ran, and what it left for later, such as `:help`. Kea's own keys before `M.focus` do not count.
local runs_since
vim.on_key(function()
  local since = focused
  if runs_since == since then
    return
  end
  runs_since = since
  vim.schedule(function()
    runs_since = nil
    vim.schedule(function()
      if since == focused then
        pcall(vim.rpcnotify, channel, 'kea_ran')
      end
    end)
  end)
end, api.nvim_create_namespace('kea_ran'))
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
      M.note({ title = 'This text is too long for the clipboard', text = 'A paste in this editor has it.', level = 'warning' })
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
        M.note({ title = 'Nothing was pasted', text = 'The window did not give its clipboard.', level = 'warning' })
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

  -- `gx`, and all else that opens a link: the browser of the person is on the machine where they sit.
  local open = vim.ui.open
  vim.ui.open = function(path, opts)
    if type(path) ~= 'string' or not path:match('^[Hh][Tt][Tt][Pp][Ss]?://') or not is_typed() then
      return open(path, opts)
    end
    pcall(vim.rpcnotify, channel, 'kea_link', path)
    -- There is no program here to wait for.
    return nil, nil
  end
end

-- ---- The command line ----
--
-- Kea draws it from the events of `ext_cmdline`, and Neovim does the rest. A mapping that types a whole command would
-- flash there. So the server shows a command line only after `kea_types`: what is scheduled runs when Neovim waits
-- for the next key, and by then such a command has run.

-- What a person pressed last, before any mapping.
local pressed = ''
vim.on_key(function(_, typed)
  if typed and typed ~= '' then
    pressed = typed
  end
end, api.nvim_create_namespace('kea_command'))
function M.pressed()
  return pressed
end
local function keys(names)
  local all = {}
  for _, name in ipairs(names) do
    all[vim.keycode(name)] = true
  end
  return all
end
local enters = keys({ '<CR>', '<NL>', '<kEnter>' })
-- They change the text, but nobody typed it.
local recalls = keys({ '<Up>', '<Down>', '<S-Up>', '<S-Down>', '<C-n>', '<C-p>', '<PageUp>', '<PageDown>' })

-- `closed` becomes `runs` when a command line opens, and `waits` when Neovim waits for a key in it. There, a slow
-- completion makes it `quiet`: the list comes only with Tab, until the command ends. `M.history` makes both `history`.
local line = 'closed'
-- In `history`: the text that somebody typed, the rows that have it, and which one took its place.
local recalled

-- In milliseconds. Such as `:e **/` in a large folder, which would hold up each key.
local SLOW = 100

-- Neovim says whether what it completes are files, so nobody has to guess it from the text. The window gives them signs.
local of_files = { file = true, dir = true, file_in_path = true, dir_in_path = true }
local offers_files = false
local function tell_files()
  local are_files = vim.fn.getcmdtype() == ':' and of_files[vim.fn.getcmdcompltype()] or false
  if are_files ~= offers_files then
    offers_files = are_files
    pcall(vim.rpcnotify, channel, 'kea_files', are_files)
  end
end

-- Neovim's own completion, as one types (`:help cmdline-autocompletion`). It inserts nothing before somebody
-- chooses. With another 'wildmode' it would.
local function complete()
  local typed = vim.fn.getcmdline()
  if line ~= 'waits' or vim.fn.getcmdtype() ~= ':' or typed == '' or recalls[pressed] then
    return
  end
  -- In the pattern of a `:s` there is nothing to offer, and to ask for it there would leave the matches of the live
  -- preview lit after `Esc`. Neovim says no type either for a command that a plugin completes in Lua.
  local own = typed:match("^[%d,.$%%'<>+-]*(%u%w*)")
  if vim.fn.getcmdcompltype() == '' and not (own and vim.fn.exists(':' .. own) == 2) then
    return
  end
  -- The programs of `:!` can be in many folders, and to read them takes too long for each key.
  if vim.startswith(vim.o.wildmode, 'noselect') and not typed:find('^[^%a]*!') then
    local began = vim.uv.hrtime()
    vim.fn.wildtrigger()
    -- It runs as a key does, and this after it.
    vim.schedule(function()
      if line == 'waits' and vim.uv.hrtime() - began > SLOW * 1e6 then
        line = 'quiet'
      end
    end)
  end
end

-- What is searched for, without what comes after it, such as `/e`.
local function pattern(typed, sign)
  local at = 1
  while at <= #typed do
    local c = typed:sub(at, at)
    if c == sign then
      return typed:sub(1, at - 1)
    end
    -- In brackets, the sign is one of the characters.
    at = c == '[' and typed:match('^%[%^?%]?[^%]]*%]()', at) or at + (c == '\\' and 2 or 1)
  end
  return typed
end
-- A large file must not hold up the keys: so many matches, and so many milliseconds. `searchcount()` looks at its own
-- limit only at a match, so without one it reads the whole file.
local MOST_MATCHES, COUNTS = 999, 10
-- How many there are, and whether there are more. Nothing when the time was too short to find one.
local function count(typed)
  local ends = vim.uv.hrtime() + COUNTS * 1e6
  local found, flags = 0, 'cW'
  vim.fn.cursor(1, 1)
  while found < MOST_MATCHES do
    -- 0 would be no limit.
    local left = math.max(1, math.ceil((ends - vim.uv.hrtime()) / 1e6))
    if vim.fn.search(typed, flags, 0, left) == 0 then
      if vim.uv.hrtime() < ends then
        return found, false
      end
      break
    end
    found, flags = found + 1, 'W'
  end
  if found > 0 then
    return found, true
  end
end
local counts = false
local function count_matches()
  if counts then
    return
  end
  counts = true
  -- When no other key waits.
  vim.schedule(function()
    counts = false
    local sign = vim.fn.getcmdtype()
    if sign ~= '/' and sign ~= '?' then
      return
    end
    local typed = pattern(vim.fn.getcmdline(), sign)
    local ok, found, has_more
    if typed ~= '' then
      local view = vim.fn.winsaveview()
      -- A half pattern can be a wrong one.
      ok, found, has_more = pcall(count, typed)
      vim.fn.winrestview(view)
    end
    pcall(vim.rpcnotify, channel, 'kea_matches', ok and found or vim.NIL, ok and has_more or false)
  end)
end

local function tell_history()
  pcall(vim.rpcnotify, channel, 'kea_history', recalled.rows, (recalled.at or 0) - 1)
end
-- The commands of before that have the typed text, the last one first.
local function find_history()
  local kind, typed = vim.fn.getcmdtype(), vim.fn.getcmdline()
  recalled = { typed = typed, rows = {} }
  for i = 1, vim.fn.histnr(kind) do
    local row = vim.fn.histget(kind, -i)
    if row ~= '' and row:lower():find(typed:lower(), 1, true) then
      table.insert(recalled.rows, row)
    end
    if #recalled.rows == 200 then
      break
    end
  end
  tell_history()
end
function M.history()
  if (':/?'):find(vim.fn.getcmdtype(), 1, true) then
    line = 'history'
    find_history()
  end
end
function M.recall(step)
  local at = math.max(0, math.min(#recalled.rows, (recalled.at or 0) + step))
  recalled.at = at > 0 and at or nil
  vim.fn.setcmdline(recalled.rows[at] or recalled.typed)
  tell_history()
end

-- What an arrow key does. In a list, it goes to what one sees above or below. Without one, or above its first row, it
-- goes through the commands of before, as in Neovim.
function M.arrow(step)
  local key = step > 0 and '<Down>' or '<Up>'
  if line == 'history' and vim.fn.getcmdtype() ~= '=' then
    return ('<Cmd>lua kea_editor.recall(%d)<CR>'):format(step)
  elseif vim.fn.getcmdtype() == ':' and vim.fn.wildmenumode() == 1 then
    if step > 0 then
      return '<C-n>'
    end
    return vim.fn.cmdcomplete_info().selected >= 0 and '<C-p>' or '<C-e>' .. key
  end
  return key
end
-- Left and right move in the text. Neovim would choose in the list, which is open as soon as somebody types.
function M.side(key)
  if vim.fn.getcmdtype() == ':' and vim.fn.wildmenumode() == 1 then
    return (vim.fn.cmdcomplete_info().selected >= 0 and '<C-y>' or '<C-e>') .. key
  end
  return key
end

local function type_soon()
  vim.schedule(function()
    if vim.fn.getcmdtype() == '' then
      return
    end
    if line == 'runs' then
      line = 'waits'
      -- Once more: the server drops what comes before Neovim's own event.
      offers_files = nil
      tell_files()
      complete()
    elseif line == 'history' then
      -- The server drops what comes before Neovim's own event.
      tell_history()
    end
    count_matches()
    pcall(vim.rpcnotify, channel, 'kea_types')
  end)
end

local function complain(why)
  api.nvim_echo({ { why, 'ErrorMsg' } }, true, {})
end
-- The rest of a macro would run before Kea is in the other pane, so it ends here, as with any error.
local function in_macro()
  local is_one = vim.fn.reg_executing() ~= ''
  if is_one then
    while vim.fn.getchar(0) ~= 0 do
    end
    complain('A macro cannot change the panes of Kea.')
  end
  return is_one
end
local function call(command, args)
  pcall(vim.rpcnotify, channel, 'kea_calls', vim.json.encode({ command, args }))
end

-- What a person means with these is the pane. `closes`: more than that, as in `Closes` (`nvim.rs`). `keeps`: `!` drops
-- no text, as in Neovim.
local quits = {
  quit = {}, wq = { writes = true }, xit = { writes = true }, exit = { writes = true },
  qall = { closes = 'editors' }, quitall = { closes = 'editors' },
  wqall = { closes = 'editors', writes = true }, xall = { closes = 'editors', writes = true },
  close = { keeps = true }, only = { closes = 'others', keeps = true }, tabclose = { closes = 'tab', keeps = true },
}

-- Whether Kea closes something here, and not Neovim: when it has to ask about text that is not saved, or closes more than
-- one pane. A window that covers the one of the pane, such as a list, is Neovim's.
local function closes_panes(cmd, win, pane)
  local how = quits[cmd.cmd]
  -- Neovim counts the windows of all panes, also in other tabs.
  if #(cmd.range or {}) > 0 then
    complain('Kea does not count panes. Go to the pane, and close it without a number.')
    return true
  end
  -- From a float, `:qa` would else end Neovim, with the panes of all tabs.
  pane = pane or how.closes and kept.pane
  if not pane or #cmd.args > 0 then
    return false
  end
  if not how.closes then
    local covers = vim.tbl_filter(function(other)
      return is_real(other) and pane_of(other) == pane
    end, api.nvim_list_wins())
    local loses = vim.tbl_filter(function(buf)
      return not (how.writes and buf == api.nvim_win_get_buf(win))
    end, lost({ pane }))
    -- Neovim never closes its last window with `:close`.
    if #covers > 1 or not how.keeps and (cmd.bang or #loses == 0) then
      return false
    end
  end
  vim.schedule(function()
    if how.writes then
      local wrote, why = pcall(plainly, vim.cmd, how.closes and 'silent wall' or 'silent update')
      if not wrote then
        return complain(why)
      end
    end
    pcall(vim.rpcnotify, channel, 'kea_quit', pane, how.closes or 'pane', cmd.bang and not how.keeps)
  end)
  return true
end

-- The side of a new pane, or nil for a new tab. The options and the words before the command say it, as in Neovim.
local function side_of(cmd, is_wide)
  local mods = cmd.mods
  if mods.tab >= 0 then
    return nil
  end
  local after = vim.o[is_wide and 'splitright' or 'splitbelow']
  if mods.split ~= '' then
    after = mods.split == 'belowright' or mods.split == 'botright'
  end
  return is_wide and (after and 'right' or 'left') or (after and 'down' or 'up')
end

-- What `pane.resize` gets for so many rows or columns more, or fewer.
local function resizes(pane, is_wide, by)
  local percent = math.min(math.abs(by) / (is_wide and vim.o.columns or vim.o.lines) * 100, 100)
  local words = is_wide and { 'wider', 'narrower' } or { 'taller', 'shorter' }
  call('pane.resize', { pane = pane, direction = words[by > 0 and 1 or 2], by = percent })
end

-- `:split` and its family. `how`: `wide` for a pane on the right or left, `new` for one without the text of this one.
local function splits(how)
  return function(cmd, win, pane)
    local arg = cmd.args[1] or ''
    if not pane or arg:find('^%+%+') then
      return false
    end
    local is_wide = how.wide or cmd.mods.vertical
    local side = not how.tab and side_of(cmd, is_wide) or nil
    local size = kept.sizes[pane]
    if side and size and size[is_wide and 1 or 2] < (is_wide and 20 or 6) then
      complain('There is no room for another pane here.')
      return true
    end
    local runs, file = arg:match('^%+(%S*)%s*(.*)$')
    file = vim.fn.expandcmd(file or arg):gsub('\\(.)', '%1')
    local what = { runs = runs and (runs == '' and '$' or runs) }
    if file:find('^%a[%w+.-]*://') then
      what.buf = vim.fn.bufadd(file)
    elseif file ~= '' then
      file = vim.fn.fnamemodify(file, ':p')
    elseif how.new then
      what.buf = api.nvim_create_buf(true, false)
    else
      what.buf, what.view, file = api.nvim_win_get_buf(win), vim.fn.winsaveview(), name_of(win)
    end
    -- Without a buffer, the file can belong to another Neovim.
    local number = (what.buf or what.runs) and give(what)
    pcall(vim.rpcnotify, channel, 'kea_opens', pane, side, file, number, vim.NIL)
    return true
  end
end

local no_exact = 'Kea cannot set an exact size. Make the pane bigger or smaller.'
local function goes_to_tab(to)
  return function(cmd, _, pane)
    local arg = cmd.args[1] or tostring((cmd.range or {})[1] or '')
    local sign, count = arg:match('^([+-]?)(%d*)$')
    if not pane or not sign and arg ~= '$' then
      return false
    end
    local how = to
    if arg == '$' then
      how = 'last'
    elseif to == 'next' and arg ~= '' then
      how = sign == '+' and 'next' or sign == '-' and 'previous' or 'first'
    end
    call('tab.focus', { from = pane, to = how, count = tonumber(count) })
    return true
  end
end

-- A page of the help goes from the window that Neovim made for it into a pane of its own. Neovim uses the window of
-- another page again: when that pane is in the same tab, it is the one.
local function help_goes(win, pane, side)
  local own, buf = pane_of(win), api.nvim_win_get_buf(win)
  local uses = own and own ~= pane and own or vim.NIL
  local number = give({ buf = buf, view = api.nvim_win_call(win, vim.fn.winsaveview) })
  if uses == vim.NIL then
    closes = true
    pcall(api.nvim_win_close, win, true)
    closes = false
  end
  pcall(vim.rpcnotify, channel, 'kea_opens', pane, side, api.nvim_buf_get_name(buf), number, uses)
end
-- The same for help that something else opened, such as a mapping.
function help_moves()
  local wins = vim.tbl_filter(is_real, api.nvim_list_wins())
  for _, win in ipairs(wins) do
    local covers = vim.iter(wins):any(function(other)
      return other ~= win and pane_of(other) == pane_of(win)
    end)
    if pane_of(win) and covers and vim.bo[api.nvim_win_get_buf(win)].buftype == 'help' then
      help_goes(win, pane_of(win), 'right')
    end
  end
end

-- The quickfix list, or the location list of a pane that showed that one last (`kept.locals`), as `getqflist` gives it.
kept.locals = kept.locals or {}
local function list_of(pane, what)
  local win = shown()[pane]
  return win and kept.locals[pane] and vim.fn.getloclist(win, what) or vim.fn.getqflist(what)
end
-- The window of a list never stays: the picker of Kea shows it. One place that a language server found opens at once.
function list_moves()
  for _, win in ipairs(api.nvim_list_wins()) do
    local kind, pane = vim.fn.win_gettype(win), pane_of(win)
    local covers = vim.iter(api.nvim_list_wins()):any(function(other)
      return other ~= win and is_real(other) and pane_of(other) == pane
    end)
    if pane and covers and (kind == 'quickfix' or kind == 'loclist') then
      kept.locals[pane] = kind == 'loclist'
      closes = true
      pcall(api.nvim_win_close, win, true)
      closes = false
      api.nvim_set_current_win(shown()[pane])
      local list = list_of(pane, { size = 0, context = 0 })
      local method = type(list.context) == 'table' and list.context.method
      if list.size == 1 and vim.startswith(method or '', 'textDocument/') then
        pcall(vim.cmd, kept.locals[pane] and 'lfirst' or 'cfirst')
      else
        pcall(vim.rpcnotify, channel, 'kea_list')
      end
    end
  end
end
-- Gives the rows, how many there are, and which one is the current one. A column is in characters when Neovim has the
-- text of the line, and else as the list has it.
function M.list(pane, most)
  local list, rows = list_of(pane, { items = 0, size = 0, idx = 0 }), {}
  for i = 1, math.min(#list.items, most) do
    local one = list.items[i]
    local has_file = one.valid == 1 and one.bufnr > 0
    local column = math.max(one.col, 1)
    if has_file and one.lnum > 0 and api.nvim_buf_is_loaded(one.bufnr) then
      column = spot(one.bufnr, one.lnum, column)[2]
    end
    rows[i] = { has_file and api.nvim_buf_get_name(one.bufnr) or '', one.lnum, column, (cut(one.text, 2000)), one.type }
  end
  return { rows, list.size, list.idx }
end
-- The person opened a row of the list of `pane`, and it shows in `to`. The list can be another one by now, and then its
-- row is not what they opened.
function M.at_row(pane, row, to)
  local win, from = shown()[to], shown()[pane]
  local one = list_of(pane, { items = 0, idx = row }).items[1]
  if not win or not one or api.nvim_win_get_buf(win) ~= one.bufnr then
    return
  end
  -- The last line, when that one is gone.
  if api.nvim_win_get_cursor(win)[1] ~= math.max(math.min(one.lnum, api.nvim_buf_line_count(one.bufnr)), 1) then
    return
  end
  if from and kept.locals[pane] then
    vim.fn.setloclist(from, {}, 'a', { idx = row })
  else
    vim.fn.setqflist({}, 'a', { idx = row })
  end
  -- Only now Neovim has the line in which the column counts.
  if one.lnum > 0 and one.col > 0 then
    pcall(api.nvim_win_set_cursor, win, { one.lnum, one.col - 1 })
  end
end

-- A key of `Ctrl+W`, and what it does with the pane. Those that are not here are Neovim's.
local sides = { h = 'left', j = 'down', k = 'up', l = 'right' }
local toward = { w = 'next', W = 'previous', t = 'first', b = 'last', p = 'before' }
local typed_for = {
  s = 'split', S = 'split', v = 'vsplit', n = 'new', ['^'] = 'split #', q = 'quit', c = 'close', o = 'only',
}
local sized = { ['+'] = { 1 }, ['-'] = { -1 }, ['>'] = { 1, true }, ['<'] = { -1, true } }
-- The next window of the same pane on a side, such as the file beside the tree of a plugin. Neovim's own answer can be
-- the window of another pane.
local function own_beside(win, key)
  local along = (key == 'h' or key == 'l') and 2 or 1
  local across, back = 3 - along, key == 'h' or key == 'k'
  local function edges(of)
    local at = api.nvim_win_get_position(of)
    return at, { at[1] + api.nvim_win_get_height(of), at[2] + api.nvim_win_get_width(of) }
  end
  local from, to = edges(win)
  local best, nearest
  for _, other in ipairs(api.nvim_list_wins()) do
    if other ~= win and is_real(other) and pane_of(other) == pane_of(win) then
      local start, stop = edges(other)
      local far = back and from[along] - start[along] or start[along] - from[along]
      if far > 0 and start[across] < to[across] and from[across] < stop[across] and far < (nearest or math.huge) then
        best, nearest = other, far
      end
    end
  end
  return best
end
-- Gives false when Neovim has to do it. `count`: 0 when there is none.
local function window(key, count)
  local win = api.nvim_get_current_win()
  local pane = is_real(win) and pane_of(win)
  if not pane or vim.fn.getcmdwintype() ~= '' then
    return false
  elseif in_macro() then
    return true
  end
  local steps = count > 0 and count or nil
  if sides[key] then
    local beside = own_beside(win, key)
    if beside then
      api.nvim_set_current_win(beside)
      return true
    end
    call('pane.focus', { pane = pane, to = sides[key], count = steps })
  elseif toward[key] then
    local to = key:lower() == 'w' and steps and 'first' or toward[key]
    call('pane.focus', { pane = pane, to = to, count = to == 'first' and steps or nil })
  elseif typed_for[key] then
    M.run((steps or '') .. typed_for[key])
  elseif sides[key:lower()] then
    call('pane.move', { pane = pane, to = sides[key:lower()] })
  elseif key == 'x' then
    call('pane.swap', { pane = pane, to = 'next' })
  elseif key == '=' then
    call('pane.even', { pane = pane })
  elseif sized[key] then
    resizes(pane, sized[key][2], sized[key][1] * math.max(count, 1))
  elseif (key == '_' or key == '|') and not steps then
    resizes(pane, key == '|', 10000)
  elseif ('rRT_|'):find(key, 1, true) then
    complain(key:find('[rRT]') and 'Kea has no command for this key.' or no_exact)
  else
    return false
  end
  return true
end
-- For the mappings of `Ctrl+W` (`setup.lua`).
function M.window(key, count)
  if not window(key, count) then
    local ok, why = pcall(plainly, vim.cmd, (count > 0 and count or '') .. 'wincmd ' .. key)
    if not ok then
      complain(why)
    end
  end
end

-- The one table from the words of a person to what Kea does with its panes and tabs. Each gives false when Neovim has to
-- do it after all.
local does = {
  split = splits({}), vsplit = splits({ wide = true }),
  new = splits({ new = true }), vnew = splits({ new = true, wide = true }),
  tabnew = splits({ new = true, tab = true }), tabedit = splits({ new = true, tab = true }),
  tabnext = goes_to_tab('next'), tabprevious = goes_to_tab('previous'), tabNext = goes_to_tab('previous'),
  tabfirst = goes_to_tab('first'), tabrewind = goes_to_tab('first'), tablast = goes_to_tab('last'),
  wincmd = function(cmd)
    return window(cmd.args[1], (cmd.range or {})[1] or 0)
  end,
  resize = function(cmd, _, pane)
    local sign, count = (cmd.args[1] or ''):match('^([+-]?)(%d*)$')
    if not pane or not sign then
      return false
    end
    if sign == '' and (count ~= '' or #(cmd.range or {}) > 0) then
      complain(no_exact)
    else
      local by = tonumber(count) or sign == '' and 10000 or 1
      resizes(pane, cmd.mods.vertical, sign == '-' and -by or by)
    end
    return true
  end,
  help = function(cmd, win, pane, typed)
    if not pane then
      return false
    end
    vim.schedule(function()
      local ok, why = pcall(plainly, vim.cmd, typed)
      local now = api.nvim_get_current_win()
      if not ok then
        complain(why)
      elseif vim.bo.buftype == 'help' and now ~= win then
        help_goes(now, pane, cmd.mods.tab < 0 and 'right' or nil)
      end
    end)
    return true
  end,
  terminal = function(cmd, _, pane, typed)
    local text = typed:match('ter%a*!?%s+(.*)$')
    local program = vim.split(vim.o.shell, '%s+')
    if not pane then
      return false
    elseif text then
      vim.list_extend(program, { vim.o.shellcmdflag, vim.fn.expandcmd(text) })
    end
    call('pane.split', {
      pane = pane,
      direction = side_of(cmd, cmd.mods.vertical) or 'right',
      folder = vim.fn.getcwd(),
      program = text and program or nil,
    })
    return true
  end,
}
for name in pairs(quits) do
  does[name] = closes_panes
end

-- Whether Kea does this line, which a person typed, and not Neovim. One with more than one command is Neovim's.
local function takes(typed)
  local ok, cmd = pcall(api.nvim_parse_cmd, typed, {})
  local one = ok and cmd
  while one and one.nextcmd ~= '' do
    local parsed, next_one = pcall(api.nvim_parse_cmd, one.nextcmd, {})
    one = parsed and next_one
    -- Neovim would close the panes of all tabs.
    if cmd.cmd == 'only' or one and one.cmd == 'only' then
      complain("Type ':only' alone: Kea closes the panes.")
      return true
    end
  end
  if not ok or not does[cmd.cmd] or cmd.nextcmd ~= '' or vim.fn.getcmdwintype() ~= '' then
    return false
  elseif in_macro() then
    return true
  end
  local win = api.nvim_get_current_win()
  local did, result = pcall(does[cmd.cmd], cmd, win, is_real(win) and pane_of(win) or nil, typed)
  if not did then
    complain((tostring(result):gsub('^.-Vim[^:]*:', '')))
  end
  return not did or result
end
-- Does what this line does when somebody types it: for a mapping, and for `:Kea`.
function M.run(typed)
  if typed:find('[\n\r]') then
    -- Nobody types that. It is in the name of a file, and the rest of the name would run as a command.
    complain('Kea runs no command with a line break in it.')
  elseif not takes(typed) then
    local ok, why = pcall(plainly, vim.cmd, typed)
    if not ok then
      complain(why)
    end
  end
end
-- A setup from an older server has this one.
M.quit = M.run
function M.not_done(why)
  complain(why:sub(1, 1):upper() .. why:sub(2) .. '.')
end

-- A mapping for `Ctrl+W` and a key counts only while Neovim waits for the second key, for a second. After that, and in a
-- mapping of the person that may not be mapped again (`<C-w>h` in `vim.keymap.set`), Neovim would do it itself.
local is_after = false
vim.on_key(function(key)
  if is_after then
    is_after = false
    local map = vim.fn.maparg('<C-w>' .. vim.fn.keytrans(key), 'n', false, true)
    if map.desc == 'Panes of Kea' and map.callback then
      local count, ends = vim.v.count, in_macro()
      api.nvim_feedkeys('\27', 'in', false)
      if not ends then
        vim.schedule(function()
          map.callback(count)
        end)
      end
      return ''
    end
  elseif key == '\23' then
    local mode = vim.fn.mode(1)
    is_after = mode == 'n' or mode:find('^[vV\22]') ~= nil
  end
end, api.nvim_create_namespace('kea_window'))
-- The same for a mapping in Lua, such as `vim.cmd.wincmd('h')`.
kept.wincmd = kept.wincmd or vim.cmd.wincmd
vim.cmd.wincmd = function(how, ...)
  if not (sides[how] and is_typed() and window(how, 0)) then
    return kept.wincmd(how, ...)
  end
end
-- A `:q` that nobody typed out. In a mapping, only Neovim can tell what it does, so Neovim refuses it, as it does with a
-- buffer that may not be hidden, and then Kea asks. What runs without a key, such as a timer, is not refused.
local refuses = false
api.nvim_create_autocmd('QuitPre', {
  group = group,
  callback = function(event)
    local win = api.nvim_get_current_win()
    local pane, buf = pane_of(win), api.nvim_win_get_buf(win)
    if closes or refuses or not pane or not is_real(win) or event.buf ~= buf or not is_typed() then
      return
    end
    local windows = vim.tbl_filter(function(other)
      return is_real(other) and pane_of(other) == pane
    end, api.nvim_list_wins())
    if #windows > 1 or #lost({ pane }) == 0 then
      return
    end
    refuses = true
    local hides, confirm = vim.bo[buf].bufhidden, vim.o.confirm
    vim.bo[buf].bufhidden = 'unload'
    vim.o.confirm = false
    -- Nobody needs to read that error.
    pcall(vim.rpcnotify, channel, 'kea_refuses', true)
    vim.v.errmsg = ''
    local function hides_again()
      if api.nvim_buf_is_valid(buf) then
        vim.bo[buf].bufhidden = hides
      end
    end
    -- Only the `:q` itself is refused. With `:wq` it can go, and keeps its undo. What the mapping does next, such as to
    -- close the window all the same, has to hide the text, and would else unload it.
    local others = api.nvim_create_autocmd({ 'BufWritePre', 'BufLeave', 'WinClosed' }, {
      group = group,
      buffer = buf,
      callback = hides_again,
    })
    -- When Neovim is idle, which is after it showed the error.
    api.nvim_create_autocmd('SafeState', {
      group = group,
      once = true,
      callback = function()
        pcall(api.nvim_del_autocmd, others)
        hides_again()
        refuses = false
        vim.o.confirm = confirm
        vim.cmd.redraw()
        pcall(vim.rpcnotify, channel, 'kea_refuses', false)
        local why = vim.v.errmsg
        local is_refused = why == '' or why:find('E37:', 1, true) or why:find('E162:', 1, true)
        if is_refused and api.nvim_win_is_valid(win) and #lost({ pane }) > 0 then
          pcall(vim.rpcnotify, channel, 'kea_quit', pane, false, false)
        end
      end,
    })
  end,
})
-- A note that offers something stays until the person takes it or closes it. By its ID: whether the offer has sense still.
local offers = {}
function M.offer(id, says, has_sense)
  offers[id] = has_sense
  M.note(says, id)
end
function M.check_offers()
  for id, has_sense in pairs(offers) do
    if not has_sense() then
      offers[id] = nil
      pcall(vim.rpcnotify, channel, 'kea_over', id)
    end
  end
end
api.nvim_create_autocmd({ 'BufWinEnter', 'BufWritePost', 'BufUnload' }, {
  group = group,
  callback = function()
    if next(offers) then
      vim.schedule(M.check_offers)
    end
  end,
})

-- Whatever else closes the last window of a pane, such as `:close` or a script: Neovim hides the text, and says nothing.
api.nvim_create_autocmd('WinClosed', {
  group = group,
  callback = function(event)
    local win = tonumber(event.match)
    if closes or not is_real(win) or not pane_of(win) then
      return
    end
    local pane, buf = pane_of(win), api.nvim_win_get_buf(win)
    local function is_lost()
      return api.nvim_buf_is_valid(buf) and is_unsaved(buf) and #vim.fn.win_findbuf(buf) == 0
    end
    vim.schedule(function()
      if shown()[pane] or not is_lost() then
        return
      end
      local file = file_of(buf, ':~:.')
      M.offer('kea_hidden_' .. buf, {
        title = (file ~= '' and file or 'Text without a file name') .. ' is not saved',
        text = ('No pane shows it now. `:buffer %d` brings it back.'):format(buf),
        level = 'warning',
      }, is_lost)
    end)
  end,
})
-- Nobody is there to ask, such as after the keys of a command.
function M.keeps_unsaved()
  api.nvim_echo({ { 'E37: No write since last change (add ! to override)', 'ErrorMsg' } }, true, {})
end

api.nvim_create_autocmd('CmdlineEnter', {
  group = group,
  callback = function()
    if vim.v.event.cmdlevel == 1 then
      line = 'runs'
      offers_files = false
    end
    type_soon()
  end,
})
api.nvim_create_autocmd('CmdlineChanged', {
  group = group,
  callback = function()
    count_matches()
    if line ~= 'history' then
      tell_files()
      complete()
    elseif vim.v.event.cmdlevel == 1 and not recalls[pressed] then
      find_history()
    end
  end,
})
api.nvim_create_autocmd('CmdlineLeave', {
  group = group,
  callback = function()
    local event = vim.v.event
    if event.cmdlevel ~= 1 then
      return
    end
    line = 'closed'
    if event.cmdtype == ':' and not event.abort and enters[pressed] and takes(vim.fn.getcmdline()) then
      -- `vim.v.event` is only a copy.
      vim.cmd('let v:event.abort = v:true')
    end
  end,
})
if vim.fn.getcmdtype() ~= '' then
  -- Somebody was in the middle of it when the last server ended. Neovim says it again only when it changes.
  line = 'runs'
  vim.fn.setcmdline(vim.fn.getcmdline(), vim.fn.getcmdpos())
  type_soon()
end

-- ---- What Neovim says and asks ----
--
-- It all comes to the server as events (`ext_messages`), and each question is one of Neovim's own (`confirm()`,
-- `input()`), also those of Kea here. So an older window and an agent have them too, and one place draws them all.

-- A question with choices takes only the answer that the server lets through. A key that somebody held, or typed before
-- the question was there, would choose something that they never read. Keys of a mapping, a macro, or a script pass.
local answers = false
function M.lets_answer()
  answers = true
end
-- When the last question that one writes an answer to began. An Enter from before would take what stands there.
local asked_at = 0
local ENTER_AFTER = 400
vim.on_key(function(key, typed)
  if not typed or typed == '' then
    return
  end
  local mode = vim.fn.mode(1)
  local is_early = false
  if mode == 'c' and enters[key] and ('@-'):find(vim.fn.getcmdtype(), 1, true) and vim.fn.getcmdtype() ~= '' then
    is_early = vim.uv.now() - asked_at < ENTER_AFTER
  end
  if mode ~= 'r?' and not is_early then
    return
  elseif answers then
    answers = false
    return
  end
  return ''
end, api.nvim_create_namespace('kea_answers'))
api.nvim_create_autocmd('CmdlineEnter', {
  group = group,
  pattern = { '@', '-' },
  callback = function()
    vim.uv.update_time()
    asked_at = vim.uv.now()
  end,
})
-- What was let through for this question is not for the next one.
api.nvim_create_autocmd('CmdlineLeave', {
  group = group,
  pattern = { '@', '-' },
  callback = function()
    answers = false
  end,
})
-- Neovim gives the letters of a secret to nobody, but where the cursor is.
api.nvim_create_autocmd('CmdlineChanged', {
  group = group,
  pattern = { '@', '-' },
  callback = function()
    if vim.fn.getcmdline() == '' and vim.fn.getcmdpos() > 1 then
      pcall(vim.rpcnotify, channel, 'kea_secret')
    end
  end,
})

-- Says that the command ended which wrote something. In a question, it did not.
function M.say_end()
  if vim.fn.mode(1):find('^[cr]') then
    vim.defer_fn(M.say_end, 50)
  else
    pcall(vim.rpcnotify, channel, 'kea_end')
  end
end

-- A list that one reads: a window of its own over the pane, so all keys of Neovim work there. `q` or Esc closes it.
-- `pieces`: texts, each with the highlight that it has. `closed`: what comes after it.
local page_marks = api.nvim_create_namespace('kea_page')
local function show_page(name, pieces, at_end, closed)
  local lines, marks = { '' }, {}
  for _, piece in ipairs(pieces) do
    for i, part in ipairs(vim.split(piece[1], '\n', { plain = true })) do
      if i > 1 then
        table.insert(lines, '')
      end
      local from = #lines[#lines]
      lines[#lines] = lines[#lines] .. part
      if part ~= '' and piece[2] ~= 0 then
        table.insert(marks, { #lines - 1, from, from + #part, piece[2] })
      end
    end
  end
  while #lines > 1 and lines[1]:find('^%s*$') do
    table.remove(lines, 1)
    for _, mark in ipairs(marks) do
      mark[1] = mark[1] - 1
    end
  end
  while #lines > 1 and lines[#lines]:find('^%s*$') do
    table.remove(lines)
  end
  local win = api.nvim_get_current_win()
  local buf = api.nvim_create_buf(false, true)
  api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  for _, mark in ipairs(marks) do
    if mark[1] >= 0 and mark[1] < #lines then
      pcall(api.nvim_buf_set_extmark, buf, page_marks, mark[1], mark[2], { end_col = mark[3], hl_group = mark[4] })
    end
  end
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].modifiable = false
  if vim.b[api.nvim_win_get_buf(win)].kea_page then
    -- One list takes the place of the other.
    api.nvim_win_set_buf(win, buf)
  else
    win = api.nvim_open_win(buf, true, { split = 'below', win = is_real(win) and 0 or -1 })
  end
  vim.b[buf].kea_page = name
  pcall(api.nvim_buf_set_name, buf, ('kea://%s/%d'):format(name, buf))
  for option, value in pairs({
    number = false, relativenumber = false, signcolumn = 'no', foldcolumn = '0', statuscolumn = '',
    cursorline = false, wrap = true, list = false, spell = false, colorcolumn = '',
  }) do
    vim.wo[win][0][option] = value
  end
  for _, key in ipairs({ 'q', '<Esc>' }) do
    vim.keymap.set('n', key, function()
      pcall(api.nvim_win_close, 0, true)
      if closed then
        vim.schedule(closed)
      end
    end, { buffer = buf, nowait = true, desc = 'Close this list' })
  end
  -- After the keys, so that a `FileType` command of the person can change them.
  vim.bo[buf].filetype = 'kea-list'
  if at_end then
    api.nvim_win_set_cursor(win, { #lines, 0 })
  end
end
function M.page(pieces)
  show_page('output', pieces, false)
end
-- `entries`: those of `msg_history_show`.
function M.messages_page(entries)
  local pieces = {}
  for i, entry in ipairs(entries) do
    if i > 1 and not entry[3] then
      table.insert(pieces, { '\n', 0 })
    end
    for _, chunk in ipairs(entry[2]) do
      table.insert(pieces, { chunk[2], chunk[3] or 0 })
    end
  end
  if #pieces == 0 then
    api.nvim_echo({ { 'No messages yet.' } }, false, {})
  else
    show_page('messages', pieces, true)
  end
end
-- What a note about hidden text offers.
function M.show_buffer(buf)
  if api.nvim_buf_is_valid(buf) then
    plainly(vim.cmd.buffer, buf)
    return true
  end
end
function M.messages()
  vim.cmd('messages')
end
function M.all_messages(most)
  local text = vim.trim(vim.fn.execute('messages'))
  -- The newest are at the end.
  return #text > most and text:sub(vim.str_utf_start(text, #text - most) + #text - most) or text
end

-- The question before a pane closes with text that is not saved. The answer goes to the server, with the buffers that the
-- question named: there can be more text by then. `texts`: as `M.unsaved` gives them.
function M.ask_close(panes, texts)
  local buffers, files = {}, {}
  for _, one in ipairs(texts) do
    table.insert(buffers, one[1])
    table.insert(files, one[2])
  end
  vim.schedule(function()
    local says, choices, does = nil, '&Save and close\n&Close without saving\n&Keep it open', { 'save', 'drop' }
    if #files == 1 and files[1] == '' then
      says = 'This text has no file name. Close it without saving?'
      choices, does = '&Keep it open\n&Close without saving', { 'keep', 'drop' }
    else
      local is_short = #files == 2 and files[1] ~= '' and files[2] ~= ''
      local what = #files == 1 and files[1] or is_short and files[1] .. ' and ' .. files[2] or #files .. ' files'
      says = ('Save %s before %s?'):format(what, #files == 1 and 'it closes' or 'they close')
    end
    local chosen = does[vim.fn.confirm(says, choices, 1)]
    if chosen == 'save' or chosen == 'drop' then
      pcall(vim.rpcnotify, channel, 'kea_close', panes, buffers, chosen == 'save')
    end
  end)
end
function M.not_closed(why)
  M.note({ title = 'Not closed', text = why, level = 'error' })
end

-- ---- A restart, such as after a change of the setup ----

-- A file can be gone from the disk, and then its text is only here.
local function is_only_here(buf)
  local name = api.nvim_buf_get_name(buf)
  if not api.nvim_buf_is_loaded(buf) or vim.bo[buf].buftype ~= '' or name == '' then
    return false
  end
  local _, _, code = vim.uv.fs_stat(name)
  return code == 'ENOENT' and (api.nvim_buf_line_count(buf) > 1 or api.nvim_buf_get_lines(buf, 0, 1, true)[1] ~= '')
end

-- Why this Neovim cannot restart, or where the next one goes on:
-- - `{ 'unsaved', { { buffer, file }, … } }`: this text would be lost, whether a pane shows it or not.
-- - `{ 'can', { { pane, line, column, view }, … }, pane with the keys }`.
function M.restarts()
  local bufs = api.nvim_list_bufs()
  for _, buf in ipairs(bufs) do
    if runs(buf) then
      error('a program still runs in a terminal of this editor', 0)
    end
  end
  -- The rest of what somebody types would do something else in the next one. Keys can wait here while a command runs.
  if vim.fn.mode(1) ~= 'n' or vim.fn.getchar(1) ~= 0 then
    error('somebody is in the middle of typing or of a selection in this editor', 0)
  end
  local texts = {}
  for _, buf in ipairs(bufs) do
    if is_unsaved(buf) or is_only_here(buf) then
      table.insert(texts, { buf, file_of(buf, ':~') })
    end
  end
  if #texts > 0 then
    return { 'unsaved', texts }
  end
  local panes = {}
  for pane, win in pairs(shown()) do
    -- Help and the like cover the file, and the next Neovim opens the file.
    if name_of(win) ~= '' then
      local at = api.nvim_win_get_cursor(win)
      local place = spot(api.nvim_win_get_buf(win), at[1], at[2] + 1)
      table.insert(panes, { pane, place[1], place[2], api.nvim_win_call(win, vim.fn.winsaveview) })
    end
  end
  return { 'can', panes, kept.pane or vim.NIL }
end

-- Ends this Neovim when it can restart. The server hears it before, so that it knows an end that hangs.
function M.end_for_next()
  local can = M.restarts()
  if can[1] ~= 'can' then
    error('there is text now that is not saved', 0)
  end
  local confirm = vim.o.confirm
  vim.o.confirm = false
  closes = true
  vim.rpcnotify(channel, 'kea_leaves', true)
  local _, why = pcall(plainly, vim.cmd, 'qall')
  -- It is still here.
  vim.rpcnotify(channel, 'kea_leaves', false)
  closes = false
  vim.o.confirm = confirm
  error(why or 'something in the setup kept Neovim from its end', 0)
end

-- The file of a pane is open again.
function M.go_back(pane, view)
  local win = shown()[pane]
  if not win then
    return
  end
  local buf = api.nvim_win_get_buf(win)
  local function goes()
    if api.nvim_win_is_valid(win) and api.nvim_win_get_buf(win) == buf then
      api.nvim_win_call(win, function()
        vim.fn.winrestview(view)
      end)
    end
  end
  goes()
  M.page_again(win)
  -- oil.nvim fills its list later, and says when.
  if vim.startswith(api.nvim_buf_get_name(buf), 'oil://') and not vim.b[buf].oil_ready then
    api.nvim_create_autocmd('User', {
      group = group,
      pattern = 'OilEnter',
      callback = function(event)
        if event.data.buf == buf then
          goes()
          return true
        end
      end,
    })
  end
end

-- `texts`: the Neovim, the buffer, and the file of each. It can be the text of other editors too.
function M.ask_restart(texts)
  local names, saves = {}, {}
  for _, one in ipairs(texts) do
    if one[3] == '' then
      return M.not_restarted('Some text has no file name, and is not saved.')
    end
    table.insert(names, vim.fs.basename(one[3]))
    table.insert(saves, { one[1], one[2] })
  end
  vim.schedule(function()
    local what = #names == 1 and names[1] or #names == 2 and names[1] .. ' and ' .. names[2]
    local says = ('Save %s before the editor restarts?'):format(what or #names .. ' files')
    if not what then
      says = says .. '\n' .. table.concat(names, ', ')
    end
    if vim.fn.confirm(says, '&Save and restart\n&Not now', 1) == 1 then
      pcall(vim.rpcnotify, channel, 'kea_restart', unpack(saves))
    end
  end)
end
function M.not_restarted(why)
  M.note({ title = 'Not restarted', text = why, level = 'error' })
end

-- The setup counts when a Neovim starts. So a save in its folder offers a restart, while it is another one than at the
-- start. The texts from then outlive a server.
kept.setup = kept.setup or {}
local setup = vim.uv.fs_realpath(vim.fn.stdpath('config'))
-- The name of a file of the setup, or nil.
local function in_setup(buf)
  local file = vim.bo[buf].buftype == '' and vim.uv.fs_realpath(api.nvim_buf_get_name(buf))
  return file and setup and vim.startswith(file, setup .. '/') and file or nil
end
local function text_in(buf)
  return table.concat(api.nvim_buf_get_lines(buf, 0, -1, true), '\n')
end
api.nvim_create_autocmd({ 'BufReadPost', 'BufWritePost' }, {
  group = group,
  callback = function(event)
    local file = in_setup(event.buf)
    if not file then
      return
    end
    local known = kept.setup[file]
    local text = text_in(event.buf)
    if event.event == 'BufReadPost' then
      kept.setup[file] = known or { first = text, last = text }
      return
    end
    -- One that is new has no text from the start.
    known = known or { first = '', last = '' }
    kept.setup[file] = known
    local is_new = text ~= known.last
    known.last = text
    local function differs()
      return vim.iter(kept.setup):any(function(_, one)
        return one.first ~= one.last
      end)
    end
    -- The same ID, so that several saves have one note.
    if is_new and differs() then
      M.offer('kea_setup', { title = 'The setup changed', text = 'It counts after a restart of the editor.' }, differs)
    end
  end,
})

-- ---- A file that somebody else changed on the disk ----
--
-- Without text that is not saved, Neovim reads it again. Else the person says what becomes of both texts, but only
-- when their hands rest in it: a question in the middle of a word would take the keys.

local changed = {} -- By buffer: they have to say it.
local mine = {} -- By buffer: they kept their text over the file that was written at this time.
local RESTS, THERE = 600, 60000
local pressed_at = -THERE
local asks = assert(vim.uv.new_timer())
local ask_changed

local function short_name(buf)
  return vim.fn.fnamemodify(api.nvim_buf_get_name(buf), ':t')
end
local function ask_soon()
  if next(changed) then
    asks:stop()
    asks:start(RESTS, 0, vim.schedule_wrap(function()
      ask_changed()
    end))
  end
end

local function compare(buf)
  local ok, disk = pcall(vim.fn.readblob, api.nvim_buf_get_name(buf))
  local own = table.concat(api.nvim_buf_get_lines(buf, 0, -1, false), '\n') .. '\n'
  local diff = ok and (vim.text and vim.text.diff or vim.diff)(disk, own, { ctxlen = 3 }) or ''
  local pieces = { { '- in the file on the disk    + in your text\n', 'Comment' } }
  for line in vim.gsplit(diff, '\n', { plain = true, trimempty = true }) do
    local looks = { ['+'] = 'Added', ['-'] = 'Removed', ['@'] = 'Comment' }
    table.insert(pieces, { '\n' .. line, looks[line:sub(1, 1)] or 0 })
  end
  show_page('compare', pieces, false, function()
    changed[buf] = true
    ask_soon()
  end)
end

ask_changed = function()
  local buf = api.nvim_get_current_buf()
  local is_there = vim.uv.now() - pressed_at < THERE
  if not changed[buf] or not is_there or vim.fn.mode(1) ~= 'n' or vim.fn.state() ~= '' then
    return
  end
  changed[buf] = nil
  if not vim.bo[buf].modified then
    M.read_again(buf)
    return
  end
  local time = M.on_disk(buf)
  local chosen = vim.fn.confirm(
    ('%s changed on the disk, and your text is not saved.'):format(short_name(buf)),
    '&Keep mine\n&Take the new file\n&Compare',
    1
  )
  if chosen == 2 then
    -- An undo brings the text of the person back.
    local view = vim.fn.winsaveview()
    M.read_over(buf)
    vim.fn.winrestview(view)
    M.note({ title = short_name(buf) .. ' is the new file now', text = '`u` brings your text back.' })
  elseif chosen == 3 then
    compare(buf)
  else
    mine[buf] = time
  end
end
vim.on_key(function(_, typed)
  if typed and typed ~= '' then
    pressed_at = vim.uv.now()
    ask_soon()
  end
end, api.nvim_create_namespace('kea_changed'))
api.nvim_create_autocmd({ 'WinEnter', 'BufEnter' }, { group = group, callback = ask_soon })
api.nvim_create_autocmd('FileChangedShell', {
  group = group,
  callback = function(event)
    local why = vim.v.fcs_reason
    if why == 'conflict' then
      changed[event.buf] = true
      ask_soon()
    elseif why == 'changed' then
      vim.v.fcs_choice = M.can_read(event.buf) and 'reload' or ''
      return
    elseif why == 'deleted' then
      vim.schedule(function()
        local title = short_name(event.buf) .. ' is gone from the disk'
        M.note({ title = title, text = 'Its text is still here.', level = 'warning' })
      end)
    end
    vim.v.fcs_choice = ''
  end,
})
-- They said that their text goes over that file, so Neovim need not ask again.
api.nvim_create_autocmd('BufWritePre', {
  group = group,
  callback = function(event)
    -- With `!`, or into another file, Neovim does not ask, and the next question is another one.
    local is_own = vim.v.cmdbang == 0 and vim.fn.fnamemodify(event.match, ':p') == api.nvim_buf_get_name(event.buf)
    if is_own and mine[event.buf] and mine[event.buf] == M.on_disk(event.buf) then
      vim.schedule(function()
        if vim.fn.mode(1) == 'r?' then
          M.lets_answer()
          api.nvim_feedkeys('y', 'nt', false)
        end
      end)
    end
  end,
})
api.nvim_create_autocmd({ 'BufWritePost', 'BufReadPost', 'BufWipeout' }, {
  group = group,
  callback = function(event)
    mine[event.buf], changed[event.buf] = nil, nil
  end,
})

-- Looks at a file as soon as it changes. It watches the folder, because a program often puts a new file in the place of
-- the old one.
for _, watch in pairs(kept.watches or {}) do
  pcall(watch.stop, watch)
end
kept.watches = {}
local function watch(buf)
  local file = api.nvim_buf_get_name(buf)
  if vim.bo[buf].buftype ~= '' or file == '' then
    return
  end
  local folder = vim.fs.dirname(vim.uv.fs_realpath(file) or file)
  if kept.watches[folder] then
    return
  end
  local own = assert(vim.uv.new_fs_event())
  local waits_for = {}
  local ok = own:start(folder, {}, function(_, name)
    if not name or waits_for[name] then
      return
    end
    waits_for[name] = true
    -- Whoever writes it is mostly done then.
    vim.defer_fn(function()
      waits_for[name] = nil
      for _, buf in ipairs(api.nvim_list_bufs()) do
        local full = api.nvim_buf_is_loaded(buf) and vim.bo[buf].buftype == '' and api.nvim_buf_get_name(buf) or ''
        if full ~= '' and vim.fs.basename(full) == name then
          local how = M.read_again(buf)
          -- Neovim says it, and the person gets a question or a note (`FileChangedShell`).
          if how == 'gone' or how == 'newer' and vim.bo[buf].modified then
            pcall(vim.cmd, 'silent! checktime ' .. buf)
          elseif how == 'newer' then
            -- After the question that is open now.
            changed[buf] = true
          end
        end
      end
    end, 100)
  end)
  if ok then
    kept.watches[folder] = own
  end
end
api.nvim_create_autocmd({ 'BufReadPost', 'BufNewFile', 'BufWritePost' }, {
  group = group,
  callback = function(event)
    watch(event.buf)
  end,
})
if channel ~= 0 then
  vim.iter(api.nvim_list_bufs()):filter(api.nvim_buf_is_loaded):each(watch)
end

-- ---- A swap file, when a person opens the file ----
--
-- The file opens at once, and nothing can be lost meanwhile. Then comes the question. `M.open` has a way of its own.

-- Neovim's own rule opens a file that another Neovim has without a question, and it also takes one for running that was
-- killed a moment ago, whose text is then lost without a word. What the person's setup chooses still wins.
pcall(api.nvim_del_augroup_by_name, 'nvim.swapfile')
-- A process that ended has its ID until its parent collects it.
local function is_running(pid)
  local ok, state = pcall(vim.fn.system, { 'ps', '-o', 'stat=', '-p', tostring(pid) })
  return pid > 0 and (not ok or state:find('^%s*[^Z%s]') ~= nil)
end
-- The swap files of the same file as `swap` that lost editors left. No `glob()`: it finds none
-- for a name with `[`, and runs what a name has between two backticks in a shell.
local function lost_copies(swap, own)
  local folder, start = vim.fs.dirname(swap), vim.fs.basename(swap):sub(1, -2)
  local copies = { swap }
  for name in vim.fs.dir(folder) do
    local copy = vim.fs.joinpath(folder, name)
    if name:sub(1, -2) == start and copy ~= swap and copy ~= own then
      local info = vim.fn.swapinfo(copy)
      if info.dirty == 1 and not is_running(info.pid or 0) then
        table.insert(copies, copy)
      end
    end
  end
  return copies
end
-- The lines in a swap file, and whether some of it is broken. Another Neovim reads it: `:recover` for a file looks for copies with a pattern, as `glob()`
-- does, and for a copy it gives the buffer the name in that copy, which can be of another place.
local function text_of(copy)
  local says = 'lua io.stdout:write(vim.mpack.encode(vim.api.nvim_buf_get_lines(0, 0, -1, true)))'
  local reads = { vim.v.progpath, '--clean', '--headless', '-r', copy, '-c', says, '-c', 'qall!' }
  local read = vim.system(reads, { stdin = false }):wait(10000)
  if read.code ~= 0 or read.stdout == '' then
    error('nobody can read ' .. copy, 0)
  end
  return vim.mpack.decode(read.stdout), read.stderr:find('E31[0-2]:') ~= nil
end
api.nvim_create_autocmd('SwapExists', {
  group = group,
  callback = function(event)
    if opens or vim.v.swapchoice ~= '' then
      return
    end
    -- It does not say which buffer it is.
    local swap, file = vim.v.swapname, vim.fn.fnamemodify(event.file, ':p')
    local info = vim.fn.swapinfo(swap)
    local pid = info.pid or 0
    if pid == 0 and info.dirty ~= 1 then
      vim.v.swapchoice = 'e'
      return
    end
    vim.v.swapchoice = 'o'
    vim.schedule(function()
      local runs = is_running(pid)
      local buf = api.nvim_get_current_buf()
      if api.nvim_buf_get_name(buf) ~= file then
        return
      end
      local name = short_name(buf)
      if runs then
        local says = ('%s is open in another editor too (process %d).'):format(name, pid)
        if vim.fn.confirm(says, '&Only read it here\n&Change it here too', 1) == 2 then
          vim.bo[buf].readonly = false
        end
        return
      end
      if info.dirty ~= 1 then
        vim.bo[buf].readonly = false
        return
      end
      -- What came back from a copy before is not in the buffer any more, so a save does not need to end that copy.
      api.nvim_clear_autocmds({ group = group, event = 'BufWritePost', buffer = buf })
      vim.bo[buf].readonly = false
      local copies = lost_copies(swap, vim.fn.swapname(buf))
      local says = ('An editor ended before it saved %s. Its text is still there.'):format(name)
      local choices = { '&Bring that text back' }
      if #copies > 1 then
        says = ('%d editors ended before they saved %s. Their texts are still there.'):format(#copies, name)
        choices = vim.iter(ipairs(copies)):map(function(at, copy)
          return ('&%d: bring back the text of %s'):format(at, os.date('%d %b, %H:%M:%S', vim.fn.getftime(copy)))
        end):totable()
      end
      table.insert(choices, '&Open the file as it is')
      local copy = copies[vim.fn.confirm(says, table.concat(choices, '\n'), 1)]
      if copy then
        local ok, lines, is_broken = pcall(text_of, copy)
        if not ok then
          M.note({ title = 'The text cannot come back', details = lines, level = 'error' })
          return
        end
        api.nvim_buf_set_lines(buf, 0, -1, true, lines)
        if is_broken then
          M.note({
            title = 'A part of that text is broken',
            text = 'Look for lines that begin with ???. The old copy stays.',
            level = 'warning',
          })
          return
        elseif #copies > 1 then
          -- The others are still there to take, and Neovim asks only while the first one is.
          return
        end
        -- With the text in the file, nobody needs the old copy, and Neovim would ask again each time.
        api.nvim_create_autocmd('BufWritePost', {
          group = group,
          buffer = buf,
          callback = function()
            -- It can also be a part of the text, or another file.
            if vim.bo[buf].modified then
              return
            end
            vim.fn.delete(copy)
            return true
          end,
        })
      end
    end)
  end,
})

-- ---- What a language server does, or Kea ----
--
-- One line in plain words. What is done at once says nothing, and a line that changes all the time is told only now and
-- then.
local works = {} -- By server and token: its line.
local told_work, work_waits
local BEGINS, GOES_ON = 500, 300
local function tell_work()
  work_waits = false
  local _, says = next(works)
  if says ~= told_work then
    told_work = says
    pcall(vim.rpcnotify, channel, 'kea_progress', says or vim.NIL)
  end
end
-- `says`: nil when it is done.
function M.works(key, says)
  works[key] = says
  if not work_waits then
    work_waits = true
    vim.defer_fn(tell_work, told_work and GOES_ON or BEGINS)
  end
end
api.nvim_create_autocmd('LspProgress', {
  group = group,
  callback = function(event)
    local params = event.data.params
    local value = params.value
    local key = event.data.client_id .. ':' .. tostring(params.token)
    if type(value) ~= 'table' or value.kind == 'end' then
      M.works(key, nil)
    else
      local client = vim.lsp.get_client_by_id(event.data.client_id)
      local title = value.title or (works[key] or ''):match(': ([^\u{2026}]*)') or 'works'
      local percent = value.percentage and (' %d%%'):format(value.percentage) or ''
      M.works(key, ('%s: %s\u{2026}%s'):format(client and client.name or 'language server', title, percent))
    end
  end,
})
api.nvim_create_autocmd('LspDetach', {
  group = group,
  callback = function(event)
    for key in pairs(works) do
      if vim.startswith(key, event.data.client_id .. ':') then
        works[key] = nil
      end
    end
    vim.defer_fn(tell_work, GOES_ON)
  end,
})

-- ---- The card of a word ----

-- What the language servers say about a word (`K`, or a mouse that rests on it), and what is wrong there. Kea draws it.
-- `nil`: none is open. `kind`: `word`, or `call` for the arguments of a function, below. Else it waits for the servers, or shows (`number`). The same key again enters it, and then the
-- window has the keys that scroll. What the servers say later comes below what one sees already.
local card
local last_card = 0
-- In milliseconds. After that, what is there shows alone.
local CARD_WAITS = 250
-- In bytes: of one text, and of one diagnostic. In nanoseconds: for the colours of all code in one text.
local MOST_SAID, MOST_WRONG, CODE_BUDGET = 32768, 4096, 60e6
local MOST_FOUND, MOST_FIXES = 10, 6
-- In bytes. To find what is under the mouse in a line of a megabyte takes a third of a second.
local MOST_UNDER = 10000
local card_group = api.nvim_create_augroup('kea_card', {})

-- The buffer with the call whose card somebody closed.
local dismissed

-- The answers that it waits for do not count any more.
local function cancel(own)
  for _, asked in ipairs(own.asked) do
    asked.client:cancel_request(asked.id)
  end
  own.asked = {}
end

local function close_card(by_hand)
  local was = card
  card = nil
  if not was then
    return
  end
  if by_hand and was.kind == 'call' and was.number then
    dismissed = was.buf
  end
  api.nvim_clear_autocmds({ group = card_group })
  cancel(was)
  if was.number then
    pcall(vim.rpcnotify, channel, 'kea_card')
  end
end

-- What a scroll, or another size, changes.
local function view_of(win)
  -- With this, Neovim brings the view up to date after a jump.
  vim.fn.line('w0', win)
  local view = api.nvim_win_call(win, vim.fn.winsaveview)
  local size = { api.nvim_win_get_width(win), api.nvim_win_get_height(win) }
  return { view.topline, view.topfill, view.leftcol, view.skipcol, size }
end

-- The row and the first and the last column of a byte in the grid of a window, from 0. nil: it does not show.
local function cell_of(win, line, byte)
  local info, at = vim.fn.getwininfo(win)[1], vim.fn.screenpos(win, line, byte)
  if at.row > 0 then
    return at.row - info.winrow, at.col - info.wincol, at.endcol - info.wincol
  end
end

-- The line that a row shows. nil: none.
function M.line_at(win, row)
  local line
  for one = vim.fn.line('w0', win), vim.fn.line('w$', win) do
    local first = cell_of(win, one, 1)
    if first and first > row then
      break
    end
    line = one
  end
  return line
end

-- The line and the byte that a cell shows, both from 1. nil: there is no text.
local function under(win, row, col)
  local line = M.line_at(win, row)
  local text = line and vim.fn.getbufoneline(api.nvim_win_get_buf(win), line) or ''
  if #text > MOST_UNDER then
    return
  end
  local low, high = 1, #text
  while low < high do
    local middle = math.ceil((low + high) / 2)
    local at, from = cell_of(win, line, middle)
    if at and (at > row or at == row and from > col) then
      high = middle - 1
    else
      low = middle
    end
  end
  local at, from, to = cell_of(win, line or 1, low)
  if text ~= '' and at == row and from <= col and col <= to then
    return line, low
  end
end

-- The bytes of the word there, from 0 to before the end. Without a word, the one character, and false.
local function word_at(buf, line, byte)
  local from, to = vim.regex(([[\k*\%%%dc\k\+]]):format(byte)):match_line(buf, line - 1)
  if from then
    return from, to, true
  end
  return byte - 1, byte, false
end

local function diagnostics_at(own, by_line, options)
  local line = own.line - 1
  local filter = { lnum = line, namespace = options.namespace, severity = options.severity }
  local found = vim.diagnostic.is_enabled({ bufnr = own.buf }) and vim.diagnostic.get(own.buf, filter) or {}
  found = vim.tbl_filter(function(one)
    local from = one.lnum < line and 0 or one.col
    local to = (one.end_lnum or line) > line and math.huge or math.max(one.end_col or 0, from + 1)
    return by_line or from < own.to and to > own.from
  end, found)
  table.sort(found, function(a, b)
    return a.severity < b.severity or a.severity == b.severity and a.col < b.col
  end)
  return vim.list_slice(found, 1, MOST_FOUND), #found - MOST_FOUND
end

-- Who says it, and its code there.
function M.source_of(one)
  return vim.trim((one.source or '') .. ' ' .. tostring(one.code or ''))
end

-- The highlights of the code in a Markdown text, and its marks: from a byte to before another one, from 0. Then whether
-- there was time for all of it. `known`: what it found before, by the language and the code.
function M.colours_of_code(text, known)
  local highlights, marks, is_all = {}, {}, true
  local ends = vim.uv.hrtime() + CODE_BUDGET
  local at, open = 0, nil
  for line in vim.gsplit(text, '\n', { plain = true }) do
    local fence, language = line:match('^%s*([`~][`~][`~]+)%s*([%w_+#-]*)')
    if open and fence and vim.startswith(fence, open.fence) and line:match('^%s*[`~]+%s*$') then
      local code = text:sub(open.from + 1, at - 1)
      local kind = vim.filetype.match({ filename = 'x.' .. open.language }) or open.language
      local name = kind .. '\n' .. code
      local has = known and known[name]
      if kind ~= '' and not has and vim.uv.hrtime() >= ends then
        is_all = false
      elseif kind ~= '' then
        local lines = vim.split(code, '\n', { plain = true })
        local ok, own = true, has
        if not has then
          ok, own = pcall(colours_of, kind, nil, code, lines, 0, #lines)
          if known then
            known[name] = ok and own or {}
          end
        end
        local starts, sum = {}, open.from
        for nth, one in ipairs(lines) do
          starts[nth], sum = sum, sum + #one + 1
        end
        for _, mark in ipairs(ok and own and own[2] or {}) do
          local start = starts[mark[1] + 1]
          marks[#marks + 1] = { start + mark[2], start + mark[3], #highlights + mark[4] }
        end
        vim.list_extend(highlights, ok and own and own[1] or {})
      end
      open = nil
    elseif fence and not open then
      open = { fence = fence, language = language, from = at + #line + 1 }
    end
    at = at + #line + 1
  end
  return highlights, marks, is_all
end

-- A text of a language server as a part of a card. nil: it says nothing.
local function said(text, is_plain)
  local short, is_long = cut(vim.trim(text), MOST_SAID)
  local highlights, marks = {}, {}
  if not is_plain then
    highlights, marks = M.colours_of_code(short)
  end
  return short ~= '' and { 'said', short, is_plain, is_long, highlights, marks } or nil
end

local function show_card()
  local own = card
  if not own.number then
    -- Later ones only come below it.
    table.sort(own.parts, function(a, b)
      return a.rank < b.rank
    end)
    own.view = view_of(own.win)
    local row, from = cell_of(own.win, own.line, own.from + 1)
    local last, _, to = cell_of(own.win, own.line, own.to)
    if not row then
      return close_card()
    end
    -- The word can go on in the next row.
    local ends = last == row and to or vim.fn.getwininfo(own.win)[1].width - 1
    own.place = { row, from, ends, last or row }
    last_card = last_card + 1
    own.number = last_card
  end
  local parts = vim.tbl_map(function(part)
    return part.says
  end, own.parts)
  pcall(vim.rpcnotify, channel, 'kea_card', own.number, own.is_entered, own.place, parts)
end

-- `how`: `by_mouse`, `stays_out` when the same call again does not enter it, `by_line` for all that is wrong in the line, `or_line` for that only when the word has nothing, `asks` for the language servers too, `says` when
-- somebody wants to hear that there is nothing, and what `vim.diagnostic.get()` takes.
local function open_card(win, line, byte, how)
  local buf = api.nvim_win_get_buf(win)
  local from, to, is_word = word_at(buf, line, byte)
  if card and card.win == win and card.line == line and card.from == from and not how.by_mouse then
    -- Now it is for the keys, wherever the mouse goes.
    card.is_entered, card.by_mouse = card.is_entered or not how.stays_out, false
    return card.number and show_card()
  end
  close_card()
  local own = { kind = 'word', win = win, buf = buf, line = line, from = from, to = to, by_mouse = how.by_mouse }
  own.at, own.is_entered, own.parts, own.asked = api.nvim_win_get_cursor(win), false, {}, {}
  own.fixes, own.tick = {}, api.nvim_buf_get_changedtick(buf)
  card = own
  local waits, is_late = 0, false
  local function add(rank, says)
    own.parts[#own.parts + 1] = { rank = rank * 1000 + #own.parts, says = says }
  end
  local function add_rest(rank, count)
    if count > 0 then
      add(rank, { 'said', ('And %d more'):format(count), true, false, {}, {} })
    end
  end
  local function look()
    if #own.parts > 0 and (waits == 0 or is_late) then
      show_card()
    elseif waits == 0 and #own.parts == 0 then
      close_card()
      if how.says then
        M.note({ title = 'Nothing is known about this word' })
      end
    end
  end
  local function ask(client, method, params, hears)
    local ok, id = client:request(method, params, function(_, result)
      if card ~= own then
        return
      end
      waits = waits - 1
      local before = #own.parts
      if result then
        hears(result)
      end
      if not own.number or #own.parts > before then
        look()
      end
    end, buf)
    if ok then
      waits = waits + 1
      own.asked[#own.asked + 1] = { client = client, id = id }
    end
  end
  local text = vim.fn.getbufoneline(buf, line)
  local function place(client, at)
    return { line = line - 1, character = vim.str_utfindex(text, client.offset_encoding, math.min(at, #text), false) }
  end
  local document = vim.lsp.util.make_text_document_params(buf)

  local by_line = how.by_line
  local found, rest = diagnostics_at(own, by_line, how)
  if #found == 0 and how.or_line then
    by_line = true
    found, rest = diagnostics_at(own, by_line, how)
  end
  own.found, own.rest = found, rest
  for _, one in ipairs(found) do
    local message = how.format and how.format(one) or one.message
    local wrong, is_long = cut(message, MOST_WRONG)
    add(1, { 'found', one.severity, wrong .. (is_long and '…' or ''), M.source_of(one) })
  end
  add_rest(1, rest)
  if #found > 0 then
    -- Below the fixes.
    add(2.5, { 'give' })
  end
  for _, client in ipairs(#found > 0 and vim.lsp.get_clients({ bufnr = buf, method = 'textDocument/codeAction' }) or {}) do
    local wrong = {}
    for _, one in ipairs(found) do
      local theirs = one.user_data and one.user_data.lsp
      -- Such as `nvim.lsp.vtsls.1`, and more after it for what a server is asked for.
      local name = vim.diagnostic.get_namespace(one.namespace).name .. '.'
      if theirs and name:find(('.%s.%d.'):format(client.name, client.id), 1, true) then
        wrong[#wrong + 1] = theirs
      end
    end
    local context = { diagnostics = wrong, only = { 'quickfix' }, triggerKind = 1 }
    local range = by_line and wrong[1] and wrong[1].range or { start = place(client, from), ['end'] = place(client, to) }
    local params = { textDocument = document, range = range, context = context }
    if #wrong > 0 then
      ask(client, 'textDocument/codeAction', params, function(actions)
        local titles, more = {}, 0
        for _, action in ipairs(actions) do
          if not action.disabled and #own.fixes < MOST_FIXES then
            titles[#titles + 1] = (cut(action.title, 200):gsub('%s+', ' '))
            own.fixes[#own.fixes + 1] = { client = client, action = action }
          elseif not action.disabled then
            more = more + 1
          end
        end
        if #titles > 0 then
          add(2, { 'fixes', #own.fixes - #titles, titles })
        end
        add_rest(2, more)
      end)
    end
  end
  local heard = {}
  for _, client in ipairs(how.asks and (is_word or not how.by_mouse) and vim.lsp.get_clients({ bufnr = buf, method = 'textDocument/hover' }) or {}) do
    ask(client, 'textDocument/hover', { textDocument = document, position = place(client, byte - 1) }, function(result)
      local contents = result.contents
      local is_plain = type(contents) == 'table' and contents.kind == 'plaintext'
      local lines = is_plain and { contents.value } or vim.lsp.util.convert_input_to_markdown_lines(contents or '')
      local part = said(table.concat(lines, '\n'), is_plain)
      if part and not heard[part[2]] then
        heard[part[2]] = true
        add(3, part)
      end
    end)
  end

  local function closes(events, when)
    api.nvim_create_autocmd(events, {
      group = card_group,
      callback = function()
        if card == own and (not when or when()) then
          close_card()
        end
      end,
    })
  end
  -- The event of a jump that opened it can come after it.
  closes({ 'CursorMoved', 'CursorMovedI' }, function()
    return api.nvim_get_current_win() ~= win or not vim.deep_equal(api.nvim_win_get_cursor(win), own.at)
  end)
  closes({ 'WinScrolled', 'WinResized' }, function()
    return own.view and (not api.nvim_win_is_valid(win) or not vim.deep_equal(view_of(win), own.view))
  end)
  closes({ 'TextChanged', 'TextChangedI', 'InsertEnter', 'BufLeave', 'WinLeave' })
  -- A mapping such as `:lua vim.lsp.buf.hover()<CR>` leaves the command line after it.
  closes('ModeChanged', function()
    return not vim.v.event.old_mode:find('^c')
  end)
  look()
  vim.defer_fn(function()
    if card == own and not own.number then
      is_late = true
      look()
    end
  end, CARD_WAITS)
end

vim.on_key(function(_, typed)
  if card and (typed == '\27' or typed == '\3') then
    close_card(true)
  end
end, api.nvim_create_namespace('kea_card'))

-- The mouse rests on this cell of a pane, or left the word and its card.
function M.hover(pane, row, col)
  local win = api.nvim_get_current_win()
  if card and not card.by_mouse then
    return
  end
  local line, byte
  if row and shown()[pane] == win and vim.fn.mode(1) == 'n' then
    line, byte = under(win, row, col)
  end
  if not line then
    return close_card()
  end
  local is_same = card and card.win == win and card.line == line and card.from < byte and byte <= card.to
  if not is_same then
    open_card(win, line, byte, { by_mouse = true, asks = true })
  end
end

-- Somebody clicked what Kea draws for the faults of the line in this row.
function M.open_faults(pane, row)
  local win = shown()[pane]
  local line = win and M.line_at(win, row)
  local mode = api.nvim_get_mode().mode
  if not line or mode:find('^[ct]') then
    return
  end
  local buf = api.nvim_win_get_buf(win)
  local worst = diagnostics_at({ buf = buf, line = line }, true, {})[1]
  if mode:find('^[vV\22]') then
    vim.cmd.normal({ '\27', bang = true })
  end
  local byte = worst and worst.lnum == line - 1 and worst.col or 0
  api.nvim_win_set_cursor(win, { line, math.min(byte, #vim.fn.getbufoneline(buf, line)) })
  if worst then
    -- One of a word has not all of them.
    close_card()
    open_card(win, line, byte + 1, { by_line = true })
  end
end

-- For an agent: a line, its text, and in full what the card shows, or else what is wrong in the line with the cursor.
function M.faults(pane)
  local win = shown()[pane]
  local own = card and card.win == win and card.found and card.found[1] and card
  if win and not own then
    own = { buf = api.nvim_win_get_buf(win), line = api.nvim_win_get_cursor(win)[1] }
    own.found, own.rest = diagnostics_at(own, true, {})
  end
  if not own or not own.found[1] then
    return
  end
  local says = vim.tbl_map(function(one)
    local kind, from = ({ 'error', 'warning', 'info', 'hint' })[one.severity], M.source_of(one)
    return ('%s: %s%s'):format(kind, cut(vim.trim(one.message), MOST_SAID), from ~= '' and (' [%s]'):format(from) or '')
  end, own.found)
  if own.rest > 0 then
    says[#says + 1] = ('And %d more in this line'):format(own.rest)
  end
  return { own.line, vim.fn.getbufoneline(own.buf, own.line), table.concat(says, '\n') }
end

-- Does what the card with this number offers, from 0: as `vim.lsp.buf.code_action()`, and only to the text that it is for.
function M.fix(number, nth)
  local own = card
  local fix = own and own.number == number and own.fixes[nth + 1]
  if not fix then
    return
  end
  close_card()
  local client, given = fix.client, fix.action
  if client:is_stopped() then
    return vim.notify('The language server of this has ended')
  end
  local function apply(action)
    if vim.fn.getbufvar(own.buf, 'changedtick') ~= own.tick then
      return vim.notify('The text changed, so this does not fit any more')
    elseif not vim.bo[own.buf].modifiable then
      return vim.notify('This text cannot be changed')
    end
    local command = action.command
    if action.edit then
      vim.lsp.util.apply_workspace_edit(action.edit, client.offset_encoding)
    end
    if command then
      client:exec_cmd(type(command) == 'table' and command or action, { bufnr = own.buf })
    end
  end
  if type(given.command) == 'string' or given.edit and given.command or not client:supports_method('codeAction/resolve') then
    return apply(given)
  end
  client:request('codeAction/resolve', given, function(_, whole)
    apply(whole or given)
  end, own.buf)
end

-- ---- The menu of a completion ----

-- Neovim tells the server the rows, and here is what is known about the chosen one. It is kept for a moment while the
-- server looks for the next one, so nothing comes and goes when somebody walks through the rows.
local asks_about
local function choose_row()
  if asks_about then
    asks_about.client:cancel_request(asks_about.id)
  end
  local own = {}
  asks_about = nil
  local item = vim.v.event.completed_item or {}
  local function tell(parts)
    own.is_told = true
    pcall(vim.rpcnotify, channel, 'kea_about', vim.o.pumheight, parts)
  end
  local function tell_about(found)
    local parts = {}
    -- A keyword is only its own name there.
    local detail, about = found.detail, found.documentation
    if type(detail) == 'string' and detail ~= '' and detail ~= found.label then
      parts[1] = said(('```%s\n%s\n```'):format(vim.bo.filetype, detail), false)
    end
    -- Some servers send `null`.
    if type(about) == 'table' then
      parts[#parts + 1] = said(about.value or '', about.kind == 'plaintext')
    elseif type(about) == 'string' then
      parts[#parts + 1] = said(about, true)
    end
    tell(parts)
  end
  local ours = type(item.user_data) == 'table' and vim.tbl_get(item.user_data, 'nvim', 'lsp') or {}
  local found = ours.completion_item
  if not found then
    return tell({ said(item.info or '', true) })
  end
  local client = vim.lsp.get_client_by_id(ours.client_id)
  if found.documentation or not client or not client:supports_method('completionItem/resolve') then
    return tell_about(found)
  end
  local ok, id = client:request('completionItem/resolve', found, function(_, whole)
    if asks_about == own then
      asks_about = nil
      tell_about(whole or found)
    end
  end, api.nvim_get_current_buf())
  own.client, own.id = client, id
  asks_about = ok and own or nil
  vim.defer_fn(function()
    if asks_about == own then
      tell({})
    end
  end, CARD_WAITS)
end
api.nvim_create_autocmd('CompleteChanged', { group = group, callback = choose_row })
api.nvim_create_autocmd('CompleteDone', {
  group = group,
  callback = function()
    asks_about = nil
  end,
})

-- Somebody clicked this row, from 0. With a slow line, the menu can be another one by now.
function M.choose(nth, text)
  local item = vim.fn.pumvisible() == 1 and vim.fn.complete_info({ 'items' }).items[nth + 1]
  if item and vim.startswith((item.abbr or '') ~= '' and item.abbr or item.word, text) then
    api.nvim_select_popupmenu_item(nth, true, true, {})
  end
end

-- ---- The card of a call ----

-- The arguments of a function while one types them. The same card, with the kind `call`: it stands at the name of the
-- function, and never has the keys. A letter asks nothing. A sign that a language server named does, and while the card
-- is open also a bracket, a comma, and another line. The server says which call it is, and when it is over.
local SIGNATURE = 'textDocument/signatureHelp'
-- In bytes: the text of a function, and what it says about one argument. In lines: how far back its name can be.
local MOST_FORM, MOST_ABOUT, MOST_ARGUMENTS, CALL_LINES = 4096, 240, 100, 200
-- Holds the name of the function. When somebody deletes it, the call is gone.
local call_space, CALL = api.nvim_create_namespace('kea_call'), 1
-- What was before the cursor when it was looked at last, and the signs of the language servers there.
local typed

local function takes_text()
  return api.nvim_get_mode().mode:find('^[is]') ~= nil
end

-- The line of the name and its first byte, both from 1.
local function held(buf)
  local at = api.nvim_buf_get_extmark_by_id(buf, call_space, CALL, { details = true })
  if at[1] and not at[3].invalid then
    return { at[1] + 1, at[2] + 1 }
  end
end

-- What it says about an argument: the first words of it, without code.
local function about(argument)
  local said = argument.documentation or ''
  local is_plain = type(said) == 'string' or said.kind == 'plaintext'
  said = type(said) == 'table' and said.value or said
  said = vim.trim((said:gsub('```.-```', ''))):gsub('^[-–]%s+', '')
  said = said:match('^(.-)\n%s*\n') or said
  local short, is_long = cut(said, MOST_ABOUT)
  if is_long then
    short = short:match('^(.*[.!?])%s') or short:gsub('%s*%S*$', '') .. '…'
  end
  return { 'said', short, is_plain, false, {}, {} }
end

-- The bytes of an argument in the text of its function, from 0 to before the end.
local function argument_in(form, nth)
  local from, to = nil, (form.label:find('(', 1, true) or 0)
  for at = 1, nth do
    local label = form.parameters[at].label
    if type(label) == 'table' then
      from, to = vim.str_byteindex(form.label, 'utf-16', label[1], false), vim.str_byteindex(form.label, 'utf-16', label[2], false)
    else
      local first, last = form.label:find(label, to + 1, true)
      if not first then
        return
      end
      from, to = first - 1, last
    end
  end
  return from, to
end

-- From the name of the function to the line that one types in. A call that begins above the window has its first row.
local function place_of_call(own)
  local at = held(own.buf)
  local row, from, to = cell_of(own.win, at[1], at[2])
  local last = vim.fn.winline() - 1
  if not row then
    row, from, to = 0, vim.fn.wincol() - 1, vim.fn.wincol() - 1
  end
  return { math.min(row, last), from, to, last }
end

local function show_call(own)
  local form = own.forms[own.nth]
  local parameters, nth = form.parameters or {}, form.activeParameter or own.argument or 0
  local argument = {}
  if parameters[nth + 1] then
    argument = { nth, argument_in(form, nth + 1) }
  end
  own.place = place_of_call(own)
  if not own.number then
    last_card = last_card + 1
    own.number = last_card
  end
  own.parts = { { 'call', form.label, vim.tbl_map(about, vim.list_slice(parameters, 1, MOST_ARGUMENTS)), argument, own.nth, #own.forms } }
  pcall(vim.rpcnotify, channel, 'kea_card', own.number, false, own.place, own.parts)
end

local function hear_call(own, help)
  local before = own.number and own.forms[own.nth].label
  local is_same = false
  own.forms, own.argument = help.signatures, help.activeParameter
  own.nth = own.forms[(help.activeSignature or 0) + 1] and (help.activeSignature or 0) + 1 or 1
  for nth, form in ipairs(own.forms) do
    form.label = cut(form.label, MOST_FORM)
    own.nth = form.label == own.chosen and nth or own.nth
    is_same = is_same or form.label == before
  end
  if not (is_same and held(own.buf)) then
    local line, byte = unpack(api.nvim_win_get_cursor(own.win))
    local name = own.forms[own.nth].label:match('([%w_$\128-\255]+)%s*[(<]') or ''
    local first = math.max(1, line - CALL_LINES)
    local at = name ~= '' and vim.fn.searchpos('\\V\\C\\<' .. name .. '\\>\\s\\*\\[(<]', 'bnW', first, 10) or { 0, 0 }
    if at[1] == 0 then
      -- It has another name here, such as after an `import`, or the server names none. Then the call is at its bracket.
      name, at = '(', vim.fn.searchpairpos('(', '', ')', 'bnW', '', first, 10)
    end
    local is_there = at[1] > 0
    at = is_there and at or { line, math.max(byte, 1) }
    if is_there and dismissed == own.buf and vim.deep_equal(held(own.buf), at) then
      return close_card()
    end
    local to = math.min(at[2] - 1 + (is_there and #name or 1), #vim.fn.getline(at[1]))
    api.nvim_buf_set_extmark(own.buf, call_space, at[1] - 1, at[2] - 1, { id = CALL, end_col = to, invalidate = true })
  end
  show_call(own)
end

-- `context`: why, as the protocol has it. What a server said before counts no more, also when it comes later. The first
-- one that knows the call gives the card, and the others are not asked again.
local function ask_call(own, context)
  cancel(own)
  local asked, waits = own.asked, 0
  context.isRetrigger = own.number ~= nil
  local function knows_none()
    close_card()
    if own.says then
      vim.notify('No arguments are known here')
    end
  end
  local knows = own.client and not own.client:is_stopped() and { own.client }
  for _, client in ipairs(knows or vim.lsp.get_clients({ bufnr = own.buf, method = SIGNATURE })) do
    local params = vim.lsp.util.make_position_params(own.win, client.offset_encoding)
    params.context = context
    local ok, id = client:request(SIGNATURE, params, function(_, help)
      if card ~= own or own.asked ~= asked then
        return
      end
      waits = waits - 1
      if help and help.signatures and help.signatures[1] then
        cancel(own)
        own.client = client
        hear_call(own, help)
      elseif waits == 0 then
        knows_none()
      end
    end, own.buf)
    if ok then
      waits = waits + 1
      asked[#asked + 1] = { client = client, id = id }
    end
  end
  if #asked == 0 then
    return knows_none()
  end
  vim.defer_fn(function()
    if card == own and own.asked == asked and own.number then
      -- What it shows is about another argument.
      own.number = nil
      pcall(vim.rpcnotify, channel, 'kea_card')
    end
  end, CARD_WAITS)
end

-- A snippet goes through Normal mode to select its next place, so this looks after the keys that are there.
local leaves_text = vim.schedule_wrap(function(own, by_hand)
  if card == own and not takes_text() then
    -- When the keys only go to another pane, they come back, and from `Ctrl+O` and `Ctrl+R` `=` too.
    close_card(by_hand and not kept.paused[kept.pane] and api.nvim_get_mode().mode == 'n')
  end
end)

local function open_call(context, says)
  close_card()
  local own = { kind = 'call', win = api.nvim_get_current_win(), buf = api.nvim_get_current_buf(), says = says }
  own.asked, own.fixes = {}, {}
  card = own
  local function on(events, does)
    api.nvim_create_autocmd(events, {
      group = card_group,
      callback = function(event)
        if card == own then
          does(event.event)
        end
      end,
    })
  end
  on({ 'CursorMoved', 'CursorMovedI', 'TextChangedI', 'TextChangedP', 'ModeChanged' }, M.typed)
  function own.follows()
    if own.number and not vim.deep_equal(place_of_call(own), own.place) then
      show_call(own)
    end
  end
  on({ 'WinScrolled', 'WinResized' }, own.follows)
  on({ 'BufLeave', 'WinLeave' }, function()
    close_card()
  end)
  ask_call(own, context)
end

-- Somebody typed, or the cursor moved. `setup.lua` says it for every buffer.
function M.typed(event)
  local own = card and card.kind == 'call' and card or nil
  -- Its event comes just before the mode.
  if not takes_text() and event ~= 'InsertEnter' then
    return own and leaves_text(own, event == 'ModeChanged')
  end
  local buf, at, tick = api.nvim_get_current_buf(), api.nvim_win_get_cursor(0), vim.b.changedtick
  local before = typed
  local is_new = event == 'InsertEnter' or event == 'LspAttach' or not before or before.buf ~= buf
  if not is_new and before.tick == tick and before.row == at[1] and before.col == at[2] then
    return
  end
  typed = { buf = buf, row = at[1], col = at[2], tick = tick }
  typed.text = at[2] <= MOST_UNDER and api.nvim_get_current_line():sub(1, at[2]) or ''
  if is_new then
    typed.signs = {}
    for _, client in ipairs(vim.lsp.get_clients({ bufnr = buf, method = SIGNATURE })) do
      local provider = client.server_capabilities.signatureHelpProvider or {}
      for _, sign in ipairs(provider.triggerCharacters or {}) do
        typed.signs[sign] = true
      end
    end
    return
  end
  typed.signs = before.signs
  -- What came before the cursor, or went from there. A choice in the menu can change all of a word.
  local text, is_other = typed.text, before.row ~= at[1]
  local came, went = text:sub(-1), ''
  if is_other then
    came = text
  elseif vim.startswith(text, before.text) then
    came = text:sub(#before.text + 1)
  elseif vim.startswith(before.text, text) then
    came, went = '', before.text:sub(#text + 1)
  end
  local sign
  for one in (came .. went):gmatch('.') do
    sign = (typed.signs[one] or one:find('[(),]')) and one or sign
  end
  local is_named = tick ~= before.tick and came ~= '' and typed.signs[sign]
  local context = is_named and { triggerKind = 2, triggerCharacter = sign } or { triggerKind = 3 }
  if own then
    if own.number and not held(buf) then
      close_card()
    elseif sign or is_other then
      ask_call(own, context)
    else
      own.follows()
    end
  elseif is_named and is_real(0) and pane_of(0) then
    open_call(context)
  end
end

-- `setup.lua` calls these in place of Neovim's own, and `false` leaves it to Neovim.
local draws = _G.kea_draws or {}

-- A fix or a new name can change files that no pane shows.
function draws.apply_workspace_edit()
  local function unseen()
    return vim.tbl_filter(function(buf)
      return is_unsaved(buf) and #vim.fn.win_findbuf(buf) == 0
    end, api.nvim_list_bufs())
  end
  local before = unseen()
  vim.schedule(function()
    local names = {}
    for _, buf in ipairs(unseen()) do
      if not vim.list_contains(before, buf) then
        names[#names + 1] = vim.fn.fnamemodify(api.nvim_buf_get_name(buf), ':~:.')
      end
    end
    if #names > 0 then
      local more = #names > 3 and (' and %d more'):format(#names - 3) or ''
      local files = table.concat(names, ', ', 1, math.min(#names, 3)) .. more
      M.note({ title = 'Other files changed too', text = files .. '. `:wall` saves all.' })
    end
  end)
  return false
end

do
  local function here()
    local win = api.nvim_get_current_win()
    local at = api.nvim_win_get_cursor(win)
    return is_real(win) and pane_of(win) ~= nil and channel ~= 0, win, at[1], at[2] + 1
  end
  local function stays_out(options)
    return options.focus == false or options.focusable == false
  end
  function draws.hover(options)
    local is_ours, win, line, byte = here()
    if not is_ours then
      return false
    end
    options = options or {}
    open_card(win, line, byte, { asks = true, or_line = true, says = not options.silent, stays_out = stays_out(options) })
  end

  function draws.signature_help(options)
    options = options or {}
    if not here() then
      return false
    elseif not card or card.kind ~= 'call' then
      dismissed = nil
      -- What stands before the cursor now, also when nobody looked before.
      M.typed('LspAttach')
      open_call({ triggerKind = 1 }, not options.silent)
    elseif card.number and not stays_out(options) then
      card.nth = card.nth % #card.forms + 1
      card.chosen = card.forms[card.nth].label
      show_call(card)
    end
  end

  function draws.open_float(options, more)
    local is_ours, win, line, byte = here()
    local usual = vim.diagnostic.config().float
    -- The old way: a buffer, or nil, and then the options.
    if type(options) ~= 'table' then
      options = vim.tbl_extend('force', more or {}, { bufnr = options })
    end
    options = vim.tbl_extend('keep', options, type(usual) == 'table' and usual or {})
    local scope = (options.scope or 'line'):sub(1, 1)
    local other = options.bufnr and options.bufnr ~= 0 and options.bufnr ~= api.nvim_get_current_buf()
    if not is_ours or other or scope == 'b' or options.pos then
      return false
    end
    local how = { by_line = scope == 'l', format = options.format, stays_out = stays_out(options) }
    how.namespace, how.severity = options.namespace, options.severity
    open_card(win, line, byte, how)
  end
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

-- ---- The hints of keys ----

-- A function, because Lua allows only 200 locals in one, and the file itself has almost as many.
local function hints()
  -- Neovim's own mappings say only which function they call. By that `desc`, or by the command when there is none.
  local words = {
    ['vim.lsp.buf.code_action()'] = 'Fix or change',
    ['vim.lsp.buf.rename()'] = 'New name',
    ['vim.lsp.buf.references()'] = 'Where it is used',
    ['vim.lsp.buf.implementation()'] = 'Where it is implemented',
    ['vim.lsp.buf.type_definition()'] = 'Where its type is defined',
    ['vim.lsp.buf.document_symbol()'] = 'Symbols of this file',
    ['vim.lsp.codelens.run()'] = 'Run what the line offers',
    ['Opens filepath or URI under cursor with the system handler (file explorer, web browser, …)'] = 'Open the link or file',
    ['Comment textobject'] = 'Comment',
    ['Add empty line above cursor'] = 'Empty line above',
    ['Add empty line below cursor'] = 'Empty line below',
    ['Show diagnostics under the cursor'] = 'What is wrong here',
    ['Jump to the previous diagnostic in the current buffer'] = 'Problem before',
    ['Jump to the next diagnostic in the current buffer'] = 'Next problem',
    ['Jump to the first diagnostic in the current buffer'] = 'First problem',
    ['Jump to the last diagnostic in the current buffer'] = 'Last problem',
    ['Select parent (outer) node'] = 'More of the code around',
    ['Select child (inner) node'] = 'Less of the code',
    ['Select previous node'] = 'Piece of code before',
    ['Select next node'] = 'Next piece of code',
    ['Select previous sibling node'] = 'Also the piece before',
    ['Select next sibling node'] = 'Also the next piece',
    [':cpfile'] = 'File before, in the quickfix list',
    [':cnfile'] = 'Next file in the quickfix list',
    [':lpfile'] = 'File before, in the location list',
    [':lnfile'] = 'Next file in the location list',
    [':ptprevious'] = 'Previous tag, in the preview',
    [':ptnext'] = 'Next tag, in the preview',
    ['<Plug>(MatchitVisualTextObject)'] = 'Block with its ends',
  }
  for _, mode in ipairs({ 'Normal', 'Visual', 'Operation' }) do
    words['<Plug>(Matchit' .. mode .. 'Backward)'] = 'Other end, backward'
    words['<Plug>(Matchit' .. mode .. 'MultiBackward)'] = 'Begin of the block'
    words['<Plug>(Matchit' .. mode .. 'MultiForward)'] = 'End of the block'
  end
  for list, what in pairs({ [''] = 'argument', b = 'open file', c = 'in the quickfix list', l = 'in the location list', t = 'tag' }) do
    for does, which in pairs({ previous = 'Previous', next = 'Next', rewind = 'First', last = 'Last' }) do
      words[':' .. list .. does] = which .. ' ' .. what
    end
  end

  -- The mappings that can follow another key, for `hints.rs`. It knows the panes of Kea and the other keys of Neovim.
  local mappings
  local function tell_mappings()
    local all = {}
    -- The window shows them after 300 milliseconds, and one needs time to read. When Neovim gives up on a mapping sooner
    -- than this, only its own keys show, because by then only those work.
    local can_read = not vim.o.timeout or vim.o.timeoutlen >= 800
    for _, mode in ipairs(can_read and { 'n', 'x', 'o', 'i' } or {}) do
      -- Those of the buffer win, so they are the last.
      for _, some in ipairs({ api.nvim_get_keymap(mode), api.nvim_buf_get_keymap(0, mode) }) do
        for _, map in ipairs(some) do
          -- A newer Neovim has names for these two, and 0.12 has not.
          local keys = vim.fn.keytrans(map.lhsraw):gsub('<Bslash>', '\\'):gsub('<Bar>', '|')
          local desc = vim.trim(map.desc or '')
          if #map.lhsraw > 1 and not keys:find('^<Plug>') and desc ~= 'Panes of Kea' then
            local own = words[desc] or words[map.rhs]
            if keys == 'gra' and own then
              -- Before the others, so a mapping of the person to `gr` wins.
              table.insert(all, 1, { mode, 'gr', 'Language server', '' })
            end
            local says = own or desc ~= '' and desc or map.callback and 'Lua function' or map.rhs or ''
            local is_cut
            says, is_cut = cut(says:gsub('%c', ' '), 48)
            if says ~= '' then
              table.insert(all, { mode, keys, is_cut and says .. '…' or says, desc == '' and not own and 'bare' or '' })
            end
          end
        end
      end
    end
    if not vim.deep_equal(all, mappings) then
      mappings = all
      pcall(vim.rpcnotify, channel, 'kea_keys', all)
    end
  end
  local rest = assert(vim.uv.new_timer())
  function M.hint_soon()
    rest:start(250, 0, vim.schedule_wrap(tell_mappings))
  end
end
hints()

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
  -- What one sees anyway: that a search began again at the other end (`s`), and that a file was written (`W`). And no start text (`I`).
  vim.opt.shortmess:append('qsWI')
  keep_names()
  no_text()
  tell()
  -- Not when the person removed the group.
  pcall(api.nvim_exec_autocmds, 'CursorHold', { group = 'kea_hints' })
end
if vim.v.vim_did_enter == 1 then
  begin()
else
  api.nvim_create_autocmd('VimEnter', { group = group, once = true, callback = vim.schedule_wrap(begin) })
end
