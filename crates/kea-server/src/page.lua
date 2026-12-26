-- A Markdown file as a page that the window draws from the text (`editor/page.rs` of the app). It runs after
-- `editor.lua`. Neovim holds the file, the cursor, the search, and Visual mode, as always.
--
-- The window sends ahead where the next lines of its page are, and which bytes one sees. So the keys that go by these
-- lines work here alone, and Neovim never waits for the window, also not over a slow connection.
local channel = ...
local M, kept, api = _G.kea_editor, _G.kea_kept, vim.api
local group = api.nvim_create_augroup('kea_page', {})
-- In bytes, and in matches.
local MOST_TEXT, MOST_FOUND = 2097152, 2000

-- By window and buffer: whoever turned it on wants to see this file so. It outlives the server.
kept.pages = kept.pages or {}
-- By window, what the server has of a page that shows:
-- - `buf`, and `tick`: of the text that the window has.
-- - `news`: the changes of the text that it does not have yet.
-- - `ahead`: what the window said last.
-- - `lines`: the text, and `shift`: how many lines came above the cursor when Neovim read the file again.
-- - `was`: where the cursor rested.
-- - `jumps`: the cursor went by half a page, and the page goes with it.
local pages = {}
local colours = {}
local mapped

local function tell(win, ...)
  pcall(vim.rpcnotify, channel, 'kea_page', win, ...)
end

local function can_be(buf)
  return vim.bo[buf].filetype == 'markdown' and api.nvim_buf_get_offset(buf, api.nvim_buf_line_count(buf)) <= MOST_TEXT
end

-- The bytes of a line that one sees: pairs of the first and the one after the last, from 0.
local function seen(page, row)
  return page.ahead and page.ahead.shown[row] or {}
end

-- Where the cursor goes from a byte that nobody sees: on in the same direction, and in the same line when that has
-- something to see. nil: it can stay.
local function visible(page, was, row, col)
  local ahead = page.ahead
  if not ahead or ahead.tick ~= page.tick or row < ahead.first or row > ahead.last then
    return
  end
  local before, after
  for _, part in ipairs(seen(page, row)) do
    if part[1] <= col and col < part[2] then
      return
    elseif part[2] <= col then
      before = part[2] - 1
    else
      after = after or part[1]
    end
  end
  local is_same = was[1] == row
  local forward = row > was[1] or is_same and col >= was[2]
  local text = api.nvim_buf_get_lines(page.buf, row, row + 1, false)[1] or ''
  if not forward and is_same and not before and after and after < was[2] then
    -- `0`, and not `b` from the first word.
    return row, after
  elseif forward and is_same and not after and before and before > was[2] and col >= #text - 1 then
    -- `$`, and not `w` from the last word.
    return row, before
  end
  local to
  if is_same and col == was[2] then
    -- The page begins here, so there is no direction. A picture shows only as a whole.
    to = after or before
  elseif forward then
    to = after or not is_same and before
  else
    to = before or not is_same and after
  end
  if to then
    return row, to
  end
  for _, step in ipairs(forward and { 1, -1 } or { -1, 1 }) do
    local next = row + step
    while next >= ahead.first and next <= ahead.last do
      local parts = seen(page, next)
      if #parts > 0 then
        return next, step > 0 and parts[1][1] or parts[#parts][2] - 1
      end
      next = next + step
    end
  end
end

local function pattern()
  local kind = vim.fn.getcmdtype()
  if (kind == '/' or kind == '?') and vim.o.incsearch then
    return vim.fn.getcmdline()
  end
  return vim.v.hlsearch == 1 and vim.o.hlsearch and vim.fn.getreg('/') or ''
end

-- The matches near what one sees.
local function found(page)
  local looks_for, ahead, places = pattern(), page.ahead, {}
  if looks_for ~= '' and ahead then
    local last = math.min(ahead.last + 1, api.nvim_buf_line_count(page.buf))
    local ok, all = pcall(vim.fn.matchbufline, page.buf, looks_for, math.min(ahead.first + 1, last), last)
    for nth, one in ipairs(ok and all or {}) do
      if nth > MOST_FOUND then
        break
      end
      table.insert(places, { one.lnum - 1, one.byteidx, #one.text })
    end
  end
  return places
end

-- Says where the cursor is, and what else changed.
local function say(win)
  local page = pages[win]
  -- Neovim can have another file there, and `look` comes a moment later.
  if not page or not api.nvim_win_is_valid(win) or api.nvim_win_get_buf(win) ~= page.buf then
    return
  end
  for _, news in ipairs(page.news) do
    page.tick = page.tick + 1
    tell(win, 'text', page.tick, unpack(news))
  end
  if #page.news > 0 then
    page.news = {}
    M.colour_page(win)
  end
  if page.shift then
    -- Neovim keeps the number of the line when it reads a file again, and here the cursor keeps its words.
    local row = math.max(1, math.min(page.was[1] + page.shift + 1, #page.lines))
    api.nvim_win_set_cursor(win, { row, page.was[2] })
    page.shift = nil
  end
  local at = api.nvim_win_get_cursor(win)
  local row, col = at[1] - 1, at[2]
  local is_current = win == api.nvim_get_current_win()
  local mode = is_current and vim.fn.mode(1) or 'n'
  if mode == 'n' then
    local to, byte = visible(page, page.was or { 0, 0 }, row, col)
    if to then
      row, col = to, byte
      api.nvim_win_set_cursor(win, { row + 1, col })
    end
    page.was = { row, col }
  end
  local kind = ({ v = 'v', V = 'V', ['\22'] = 'V' })[mode:sub(1, 1)] or 'n'
  local other = is_current and vim.fn.getpos('v') or { 0, row + 1, col + 1 }
  local state = { row, col, kind, other[2] - 1, other[3] - 1, page.jumps or false }
  page.jumps = nil
  if not vim.deep_equal(state, page.state) then
    page.state = state
    tell(win, 'at', state)
  end
  local places = found(page)
  if not vim.deep_equal(places, page.found or {}) then
    page.found = places
    tell(win, 'found', places)
  end
end

local function say_soon(win)
  vim.schedule(function()
    say(win)
  end)
end

-- The colours of the code in it. The languages take their time, so this goes on until all have theirs.
function M.colour_page(win)
  local page = pages[win]
  if not page or page.colours then
    return
  end
  page.colours = true
  vim.defer_fn(function()
    page.colours = nil
    if pages[win] ~= page or #page.news > 0 then
      return
    end
    local tick, text = page.tick, table.concat(api.nvim_buf_get_lines(page.buf, 0, -1, false), '\n')
    local highlights, marks, is_all = M.colours_of_code(text, colours)
    tell(win, 'colours', tick, highlights, marks)
    if not is_all then
      M.colour_page(win)
    end
  end, 30)
end

-- The place of the cursor in the window is the one that it had on the page.
local function land(win, ahead)
  local at, y = api.nvim_win_get_cursor(win), 0
  for _, line in ipairs(ahead.lines) do
    if line[1] > at[1] - 1 or line[1] == at[1] - 1 and line[2] > at[2] then
      break
    end
    y = line[5]
  end
  local part = math.max(0, math.min(y / (2 * ahead.half), 1))
  local row = math.floor(part * api.nvim_win_get_height(win))
  api.nvim_win_call(win, function()
    local line = vim.fn.line('.')
    local top = line
    while top > 1 and api.nvim_win_text_height(win, { start_row = top - 2, end_row = line - 2 }).all <= row do
      top = top - 1
    end
    vim.fn.winrestview({ topline = top })
  end)
end

local function keys(win)
  local buf = pages[win] and pages[win].buf
  if mapped == buf then
    return
  end
  for key, way in pairs({ j = 1, k = -1, ['<C-D>'] = 'down', ['<C-U>'] = 'up' }) do
    if mapped and api.nvim_buf_is_valid(mapped) then
      pcall(vim.keymap.del, { 'n', 'x' }, key, { buffer = mapped })
    end
    if buf then
      vim.keymap.set({ 'n', 'x' }, key, function()
        local lines = vim.fn.mode() == 'V' or vim.fn.mode() == '\22'
        local to = vim.v.count == 0 and not lines and M.page_line(way)
        return to and ('<Cmd>lua kea_editor.page_place(0, %d, %d)<CR>'):format(to[3], to[4]) or key
      end, { buffer = buf, expr = true })
    end
  end
  if mapped and api.nvim_buf_is_valid(mapped) then
    pcall(vim.keymap.del, 'n', 'gf', { buffer = mapped })
  end
  if buf then
    vim.keymap.set('n', 'gf', function()
      local at = api.nvim_win_get_cursor(0)
      local is_link = M.page_link(pages[api.nvim_get_current_win()], at[1] - 1, at[2]) ~= nil
      return is_link and ('<Cmd>lua kea_editor.page_follow(0, %d, %d)<CR>'):format(at[1] - 1, at[2]) or 'gf'
    end, { buffer = buf, expr = true })
  end
  mapped = buf
end

-- The path of the link to a file at a letter.
function M.page_link(page, row, col)
  local ahead = page and page.ahead
  for _, link in ipairs(ahead and ahead.tick == page.tick and ahead.files or {}) do
    local starts = row > link[1] or row == link[1] and col >= link[2]
    if starts and (row < link[3] or row == link[3] and col <= link[4]) then
      return link[5]
    end
  end
end

-- The line of the page for a key: `{ row, column of its start, row, column for the cursor, how far down }`.
-- nil: Neovim does what the key says.
function M.page_line(way)
  local page = pages[api.nvim_get_current_win()]
  local ahead = page and page.ahead
  if not ahead or ahead.tick ~= page.tick or #page.news > 0 then
    return
  end
  local at = api.nvim_win_get_cursor(0)
  local row, lines, own = at[1] - 1, ahead.lines, 0
  for nth, line in ipairs(lines) do
    if line[1] > row or line[1] == row and line[2] > at[2] then
      break
    end
    own = nth
  end
  if own == 0 or row > ahead.last then
    return
  end
  local to
  if type(way) == 'number' then
    to = own + way
  else
    local step = way == 'down' and 1 or -1
    to = own + step
    while lines[to] and (lines[to][5] - lines[own][5]) * step < ahead.half do
      to = to + step
    end
    -- To the end, when less is left.
    if to > #lines and ahead.has_end or to < 1 and ahead.has_start then
      to = math.max(1, math.min(to, #lines))
    end
    page.jumps = true
  end
  if to < 1 and ahead.has_start or to > #lines and ahead.has_end then
    return lines[own][3] == row and { row, 0, row, at[2] } or lines[own]
  end
  return lines[to]
end

-- `visual`: from there to here is selected. `win`: 0 is the current one.
function M.page_place(win, row, col, visual)
  win = win == 0 and api.nvim_get_current_win() or win
  if not pages[win] then
    return
  end
  local mode = vim.fn.mode()
  if visual ~= nil and win == api.nvim_get_current_win() and (mode == 'v') ~= visual then
    vim.cmd.normal({ visual and 'v' or '\27', bang = true })
  end
  row = math.min(row, api.nvim_buf_line_count(pages[win].buf) - 1)
  api.nvim_win_set_cursor(win, { row + 1, col })
  pages[win].was = { row, col }
  say_soon(win)
end

-- What the window says of its page. `shown`: a flat list of a row, and from which byte to before which one.
function M.page_ahead(win, tick, half, has_start, has_end, first, last, lines, shown, files)
  local page = pages[win]
  if not page then
    return
  end
  local by_row = {}
  for nth = 1, #shown, 3 do
    local row = shown[nth]
    by_row[row] = by_row[row] or {}
    table.insert(by_row[row], { shown[nth + 1], shown[nth + 2] })
  end
  page.ahead = {
    tick = tick,
    half = half,
    has_start = has_start,
    has_end = has_end,
    first = first,
    last = last,
    lines = lines,
    shown = by_row,
    files = files,
  }
  say(win)
end

local function close(win)
  local page = pages[win]
  pages[win] = nil
  tell(win, 'off')
  colours = {}
  if api.nvim_win_is_valid(win) and api.nvim_win_get_buf(win) == page.buf and page.ahead then
    land(win, page.ahead)
  end
end

local function follow(buf)
  local function changed(first, last, now, is_whole)
    if M ~= _G.kea_editor then
      return true
    end
    local is_used = false
    for win, page in pairs(pages) do
      if page.buf == buf then
        is_used = true
        local old, new = page.lines, api.nvim_buf_get_lines(buf, 0, -1, false)
        page.lines = new
        if is_whole then
          -- Only what differs: whoever reads on below that must not see the page jump.
          local same = 0
          while same < math.min(#old, #new) and old[same + 1] == new[same + 1] do
            same = same + 1
          end
          first, last, now = same, #old, #new
          while last > same and now > same and old[last] == new[now] do
            last, now = last - 1, now - 1
          end
          local own = page.was[1] + 1
          if own > last then
            page.shift = #new - #old
          else
            -- Between the first and the last change, it is the nearest line with the same words.
            page.shift = 0
            for step = 0, math.max(#old, #new) do
              if new[own + step] == old[own] or new[own - step] == old[own] then
                page.shift = new[own + step] == old[own] and step or -step
                break
              end
            end
          end
        end
        table.insert(page.news, { first, last - first, vim.list_slice(new, first + 1, now) })
        say_soon(win)
      end
    end
    return not is_used
  end
  api.nvim_buf_attach(buf, false, {
    on_lines = function(_, _, _, first, last, now)
      return changed(first, last, now)
    end,
    on_reload = function()
      changed(0, 0, 0, true)
    end,
  })
end

-- Which windows show a page now.
local function look()
  for win, page in pairs(pages) do
    local is_there = api.nvim_win_is_valid(win) and api.nvim_win_get_buf(win) == page.buf
    if not is_there or not (kept.pages[win] or {})[page.buf] then
      close(win)
    end
  end
  for win, files in pairs(kept.pages) do
    if not api.nvim_win_is_valid(win) then
      kept.pages[win] = nil
    else
      local buf = api.nvim_win_get_buf(win)
      if files[buf] and not pages[win] and api.nvim_buf_is_loaded(buf) and can_be(buf) then
        local row = api.nvim_win_call(win, vim.fn.winline) - 1
        local at, lines = api.nvim_win_get_cursor(win), api.nvim_buf_get_lines(buf, 0, -1, false)
        -- No other page has this number, so what the window says of another file counts for nothing here.
        local tick = math.floor(vim.uv.hrtime() / 1000)
        pages[win] = { buf = buf, tick = tick, news = {}, was = { at[1] - 1, at[2] }, lines = lines }
        tell(win, 'on', row, tick)
        tell(win, 'text', tick, 0, 0, lines)
        follow(buf)
        M.colour_page(win)
        say(win)
      end
    end
  end
  keys(api.nvim_get_current_win())
end

-- Turns it on or off, or to the other one with nil. Gives which of them it is now.
function M.turn_page(pane, on)
  local win = assert(M.shown()[pane], 'the pane shows no file now')
  local buf = api.nvim_win_get_buf(win)
  if on == vim.NIL or on == nil then
    on = pages[win] == nil
  end
  if on and not can_be(buf) then
    local is_markdown = vim.bo[buf].filetype == 'markdown'
    error(is_markdown and 'this file is too large for a page' or 'only a Markdown file can be read as a page', 0)
  end
  kept.pages[win] = kept.pages[win] or {}
  kept.pages[win][buf] = on or nil
  look()
  return on
end

-- Whoever changes the text sees its source, at the same place.
local function leaves()
  local win = api.nvim_get_current_win()
  if pages[win] then
    kept.pages[win][pages[win].buf] = nil
    look()
  end
end

-- Opens the file of a link, and a Markdown one as a page too. Only a file in the folder of the project, also when a link
-- of the file system leads out of it: nobody checked what the text says.
function M.page_follow(win, row, col)
  win = win == 0 and api.nvim_get_current_win() or win
  local page = pages[win]
  local link = M.page_link(page, row, col)
  if not link or win ~= api.nvim_get_current_win() then
    return
  end
  local path = vim.uri_decode((link:gsub('[?#].*', '')))
  local folder = vim.fn.getcwd(win)
  local from = path:sub(1, 1) == '/' and folder or vim.fs.dirname(api.nvim_buf_get_name(page.buf))
  local file = vim.fs.normalize(from .. '/' .. path)
  local real, own = vim.uv.fs_realpath(file), vim.uv.fs_realpath(folder)
  local stat = real and vim.uv.fs_stat(real)
  if not own or not stat or stat.type ~= 'file' or not vim.startswith(real, own:gsub('/$', '') .. '/') then
    api.nvim_echo({ { 'The project has no file ' .. path, 'ErrorMsg' } }, true, {})
    return
  end
  api.nvim_win_set_cursor(win, { row + 1, col })
  M.turn_to(file, vim.NIL)
  local buf = api.nvim_win_get_buf(win)
  if can_be(buf) then
    kept.pages[win][buf] = true
    look()
  end
end

local ticks = {}
local function is_known(event)
  ticks[event.buf] = api.nvim_buf_get_changedtick(event.buf)
end
api.nvim_create_autocmd('InsertEnter', { group = group, callback = leaves })
api.nvim_create_autocmd('TextChanged', {
  group = group,
  callback = function(event)
    if ticks[event.buf] ~= api.nvim_buf_get_changedtick(event.buf) then
      leaves()
    end
  end,
})
-- What an agent wrote, and what a formatter does at a write, is no key of the person.
api.nvim_create_autocmd({ 'FileChangedShellPost', 'BufWritePost', 'BufReadPost' }, { group = group, callback = is_known })
api.nvim_create_autocmd({ 'CursorMoved', 'ModeChanged', 'CmdlineChanged', 'CmdlineLeave' }, {
  group = group,
  callback = function(event)
    local win = api.nvim_get_current_win()
    if pages[win] and event.event == 'CursorMoved' then
      say(win)
    elseif pages[win] then
      say_soon(win)
    end
  end,
})
api.nvim_create_autocmd({ 'WinEnter', 'BufWinEnter', 'BufEnter', 'WinClosed', 'FileType' }, {
  group = group,
  callback = vim.schedule_wrap(look),
})
look()
