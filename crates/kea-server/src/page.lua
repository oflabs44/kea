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

-- By window and buffer: whether it shows as a page (true) or as its source (false). nil: nobody decided yet. It
-- outlives the server.
kept.pages = kept.pages or {}
-- By window, what the server has of a page that shows:
-- - `buf`, `lines`, and `tick`: the text that the window has.
-- - `stale`: it has another one now, because somebody `edited` it, or Neovim `read` the file again.
-- - `ahead`: what the window said last.
-- - `was`: where the cursor rested.
-- - `stays`: the key stays in its line, as `0` does. `b` from the first word goes on to the line before.
-- - `jumps`: the cursor went by half a page, and the page goes with it.
local pages = {}
local colours = {}
-- The buffer that has the keys of the page, and the mappings of the person that they stand for.
local mapped, own_keys = nil, {}

local function tell(win, ...)
  pcall(vim.rpcnotify, channel, 'kea_page', win, ...)
end

-- A comparison is of two sources, line by line.
local function can_be(win, buf)
  return not vim.wo[win].diff
    and vim.bo[buf].filetype == 'markdown'
    and api.nvim_buf_get_offset(buf, api.nvim_buf_line_count(buf)) <= MOST_TEXT
end

local function decide(win, buf, is_page)
  kept.pages[win] = kept.pages[win] or {}
  kept.pages[win][buf] = is_page
end

-- What a file is at first: a page. But what one writes begins as its source: a new or an empty file, and one that
-- another window shows so.
local function begins(win, buf)
  if not api.nvim_buf_is_loaded(buf) or vim.bo[buf].filetype ~= 'markdown' then
    return
  end
  local is_text = vim.bo[buf].buftype == '' and vim.uv.fs_stat(api.nvim_buf_get_name(buf)) ~= nil
  local is_empty = api.nvim_buf_get_offset(buf, api.nvim_buf_line_count(buf)) <= 1
  local is_source = vim.iter(vim.fn.win_findbuf(buf)):any(function(other)
    return other ~= win and (kept.pages[other] or {})[buf] == false
  end)
  decide(win, buf, is_text and not is_empty and not is_source and can_be(win, buf))
end

-- Where the cursor goes from a byte that nobody sees: on in the same direction. nil: it can stay.
local function visible(page, row, col)
  local ahead, was = page.ahead, page.was
  if not ahead or ahead.tick ~= page.tick or row < ahead.first or row > ahead.last then
    return
  end
  local before, after
  for _, part in ipairs(ahead.shown[row] or {}) do
    if part[1] <= col and col < part[2] then
      return
    elseif part[2] <= col then
      before = part[2] - 1
    else
      after = after or part[1]
    end
  end
  local forward = row > was[1] or row == was[1] and col >= was[2]
  local to, other = before, after
  if forward then
    to, other = after, before
  end
  if row == was[1] and col ~= was[2] and not page.stays then
    other = nil
  end
  if to or other then
    return row, to or other
  end
  for _, step in ipairs(forward and { 1, -1 } or { -1, 1 }) do
    for next = row + step, step > 0 and ahead.last or ahead.first, step do
      local parts = ahead.shown[next]
      if parts then
        return next, step > 0 and parts[1][1] or parts[#parts][2] - 1
      end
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

-- What differs from the text that the window has, as one piece: `{ from, gone, lines }`, from 0. nil: nothing.
local function news(win, page)
  local why, old, new = page.stale, page.lines, api.nvim_buf_get_lines(page.buf, 0, -1, false)
  page.stale = nil
  local text = { table.concat(old, '\n') .. '\n', table.concat(new, '\n') .. '\n' }
  if text[1] == text[2] and page.tick > page.began then
    return
  end
  page.lines, page.tick = new, page.tick + 1
  if #old == 0 then
    return { 0, 0, new }
  end
  local own = page.was[1] + 1
  local row, from, gone, last = own, nil, nil, nil
  for _, hunk in ipairs(vim.text.diff(text[1], text[2], { result_type = 'indices' })) do
    -- Where nothing goes or comes, it names the line before.
    local a, b = hunk[1] + (hunk[2] == 0 and 1 or 0), hunk[3] + (hunk[4] == 0 and 1 or 0)
    if a + hunk[2] <= own then
      row = own + b + hunk[4] - a - hunk[2]
    elseif a <= own then
      row = b + math.max(0, math.min(own - a, hunk[4] - 1))
    end
    from = from or a - 1
    gone, last = a - 1 + hunk[2] - from, b - 1 + hunk[4]
  end
  if why == 'read' then
    -- Neovim keeps the number of the line then, and here the cursor keeps its words.
    api.nvim_win_set_cursor(win, { math.min(row, #new), page.was[2] })
  end
  return { from, gone, vim.list_slice(new, from + 1, last) }
end

-- Says where the cursor is, and what else changed.
local function say(win)
  local page = pages[win]
  -- Neovim can have another file there, and `look` comes a moment later.
  if not page or not api.nvim_win_is_valid(win) or api.nvim_win_get_buf(win) ~= page.buf then
    return
  end
  local text = page.stale and news(win, page)
  local at = api.nvim_win_get_cursor(win)
  local row, col = at[1] - 1, at[2]
  local is_current = win == api.nvim_get_current_win()
  local mode = is_current and vim.fn.mode(1) or 'n'
  if mode == 'n' then
    local to, byte = visible(page, row, col)
    if to then
      row, col = to, byte
      api.nvim_win_set_cursor(win, { row + 1, col })
    end
    page.was = { row, col }
  end
  local kind = ({ v = 'v', V = 'V', ['\22'] = 'V' })[mode:sub(1, 1)] or 'n'
  local other = is_current and vim.fn.getpos('v') or { 0, row + 1, col + 1 }
  local state = { row, col, kind, other[2] - 1, other[3] - 1, page.jumps or false }
  page.jumps, page.stays = nil, nil
  if text then
    -- With the cursor in one event, so the page does not move in between.
    tell(win, 'text', page.tick, text[1], text[2], text[3], state)
    M.colour_page(win)
  elseif not vim.deep_equal(state, page.state) then
    tell(win, 'at', state)
  end
  page.state = state
  local places = found(page)
  if not vim.deep_equal(places, page.found or {}) then
    page.found = places
    tell(win, 'found', places)
  end
  local comments = M.comments_in(page.buf)
  if not vim.deep_equal(comments, page.comments or {}) then
    page.comments = comments
    tell(win, 'comments', comments)
  end
end

local function say_soon(win)
  vim.schedule(function()
    say(win)
  end)
end

-- A comment in this file is new, or its lines are at another place.
function M.say_page(buf)
  for win, page in pairs(pages) do
    if page.buf == buf then
      say_soon(win)
    end
  end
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
    if pages[win] ~= page or page.stale then
      return
    end
    local tick, text = page.tick, table.concat(page.lines, '\n')
    local highlights, marks, is_all = M.colours_of_code(text, colours)
    tell(win, 'colours', tick, highlights, marks)
    if not is_all then
      M.colour_page(win)
    end
  end, 30)
end

-- The line of the page that a byte is in. 0: the window did not send it.
local function line_at(ahead, row, col)
  local own = 0
  for nth, line in ipairs(ahead.lines) do
    if line[1] > row or line[1] == row and line[2] > col then
      break
    end
    own = nth
  end
  return row <= ahead.last and own or 0
end

-- The place of the cursor in the window is the one that it had on the page.
local function land(win, ahead)
  local at = api.nvim_win_get_cursor(win)
  local line = ahead.lines[line_at(ahead, at[1] - 1, at[2])]
  local part = line and math.max(0, math.min(line[5] / (2 * ahead.half), 0.9)) or 0.5
  api.nvim_win_call(win, function()
    vim.cmd('normal! zt')
    local more = math.floor(part * api.nvim_win_get_height(win)) + 1 - vim.fn.winline()
    if more > 0 then
      vim.cmd('normal! ' .. more .. '\25')
    end
  end)
end

-- The line of the page for a key: `{ row, column of its start, row, column for the cursor, how far down }`.
-- nil: Neovim does what the key says.
local function goes(way)
  local page = pages[api.nvim_get_current_win()]
  local ahead, at = page and page.ahead, api.nvim_win_get_cursor(0)
  local mode = vim.fn.mode()
  if vim.v.count > 0 or mode == 'V' or mode == '\22' or not ahead or ahead.tick ~= page.tick or page.stale then
    return
  end
  local lines, own = ahead.lines, line_at(ahead, at[1] - 1, at[2])
  if own == 0 then
    return
  end
  local step = (way == 'j' or way == '<C-D>') and 1 or -1
  local to = own + step
  if #way > 1 then
    page.jumps = true
    while lines[to] and (lines[to][5] - lines[own][5]) * step < ahead.half do
      to = to + step
    end
  end
  if to < 1 and ahead.has_start or to > #lines and ahead.has_end then
    to = math.max(1, math.min(to, #lines))
  end
  return lines[to]
end

-- The path in the link to a file at the cursor, as `[words](path)`.
local function link()
  local col, text, from = api.nvim_win_get_cursor(0)[2] + 1, api.nvim_get_current_line(), 1
  while true do
    local first, last, path = text:find('%b[]%(([^)%s]+)[^)]*%)', from)
    if not first or first > col then
      return
    elseif col <= last then
      return not path:find('^%a[%w+.-]*:') and path or nil
    end
    from = last + 1
  end
end

-- The keys of the page are in the buffer of the current window, when that one shows a page.
local function keys(win)
  local buf = pages[win] and pages[win].buf
  if mapped == buf then
    return
  end
  local stays = { '0', '^', '$', 'h', 'l', '<Home>', '<End>', '<Left>', '<Right>' }
  local all = { n = vim.list_extend({ 'j', 'k', '<C-D>', '<C-U>', 'gf' }, stays), x = { 'j', 'k', '<C-D>', '<C-U>' } }
  if mapped and api.nvim_buf_is_valid(mapped) then
    api.nvim_buf_call(mapped, function()
      for mode, names in pairs(all) do
        for _, key in ipairs(names) do
          pcall(vim.keymap.del, mode, key, { buffer = true })
        end
      end
      for _, own in ipairs(own_keys) do
        vim.fn.mapset(own[1], false, own[2])
      end
    end)
  end
  mapped, own_keys = buf, {}
  for mode, names in pairs(buf and all or {}) do
    for _, key in ipairs(names) do
      local own = vim.fn.maparg(key, mode, false, true)
      if own.buffer == 1 then
        table.insert(own_keys, { mode, own })
      end
      vim.keymap.set(mode, key, function()
        if key == 'gf' then
          return link() and '<Cmd>lua kea_editor.page_follow(0)<CR>' or key
        end
        if vim.list_contains(stays, key) then
          local page = pages[api.nvim_get_current_win()]
          if page then
            page.stays = true
            vim.schedule(function()
              page.stays = nil
            end)
          end
          return key
        end
        local to = goes(key)
        return to and ('<Cmd>lua kea_editor.page_place(0, %d, %d)<CR>'):format(to[3], to[4]) or key
      end, { buffer = buf, expr = true })
    end
  end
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
function M.page_ahead(win, tick, half, has_start, has_end, first, last, lines, shown)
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

local function follow(win, page)
  local function is_stale(why)
    if M ~= _G.kea_editor or pages[win] ~= page then
      return true
    end
    page.stale = page.stale == 'read' and 'read' or why
    say_soon(win)
  end
  api.nvim_buf_attach(page.buf, false, {
    on_lines = function()
      return is_stale('edited')
    end,
    on_reload = function()
      is_stale('read')
    end,
  })
end

-- Which windows show a page now.
local function look()
  for _, win in pairs(M.shown()) do
    local buf = api.nvim_win_get_buf(win)
    if (kept.pages[win] or {})[buf] == nil then
      begins(win, buf)
    end
  end
  for win, page in pairs(pages) do
    local is_there = api.nvim_win_is_valid(win) and api.nvim_win_get_buf(win) == page.buf
    if not is_there or not (kept.pages[win] or {})[page.buf] or not can_be(win, page.buf) then
      close(win)
    end
  end
  for win, files in pairs(kept.pages) do
    if not api.nvim_win_is_valid(win) then
      kept.pages[win] = nil
    else
      local buf = api.nvim_win_get_buf(win)
      if files[buf] and not pages[win] and api.nvim_buf_is_loaded(buf) and can_be(win, buf) then
        local row = api.nvim_win_call(win, vim.fn.winline) - 1
        local at = api.nvim_win_get_cursor(win)
        -- No other page has this number, so what the window says of another file counts for nothing here.
        local tick = math.floor(vim.uv.hrtime() / 1000)
        local page = { buf = buf, began = tick, tick = tick, stale = 'edited', lines = {}, was = { at[1] - 1, at[2] } }
        pages[win] = page
        tell(win, 'on', row, tick)
        follow(win, page)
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
  if on and not can_be(win, buf) then
    local is_markdown = vim.bo[buf].filetype == 'markdown'
    error(is_markdown and 'this file is too large for a page, or is compared with another one' or 'only a Markdown file can be read as a page', 0)
  end
  decide(win, buf, on)
  look()
  return on
end

-- A file came into this window. At a line, such as a search hit, one wants to see that line of the source.
function M.page_opened(win, at_line)
  if at_line then
    decide(win, api.nvim_win_get_buf(win), false)
  end
  look()
end

-- After a restart, a file is open at the line from before, which nobody asked for.
function M.page_again(win)
  kept.pages[win] = nil
  look()
end

-- Whoever changes the text sees its source, at the same place.
local function leaves()
  local win = api.nvim_get_current_win()
  decide(win, api.nvim_win_get_buf(win), false)
  if pages[win] then
    look()
  end
end

-- The line of the heading that a link names as `#part`, by the rule of GitHub: small letters, no signs, and `-` for each
-- space. The second one with the same words has `-1` at its end.
local function heading(buf, part)
  local has_parser, parser = pcall(vim.treesitter.get_parser, buf, 'markdown')
  if not has_parser or not parser then
    return
  end
  local kinds = '(atx_heading heading_content: (_) @text) (setext_heading heading_content: (_) @text)'
  local seen = {}
  part = vim.fn.tolower(vim.uri_decode(part))
  for _, node in vim.treesitter.query.parse('markdown', kinds):iter_captures(parser:parse()[1]:root(), buf) do
    local text = vim.trim(vim.treesitter.get_node_text(node, buf)):gsub('%[(.-)%]%b()', '%1')
    local name = vim.iter(vim.fn.split(vim.fn.tolower(text), '\\zs')):map(function(char)
      -- 1 is a sign, and 3 an emoji.
      local is_sign = #char > 1 and vim.tbl_contains({ 1, 3 }, vim.fn.charclass(char))
      return (is_sign or char:find('^[^%w_ \128-\255-]')) and '' or char == ' ' and '-' or char
    end):join('')
    local before = seen[name]
    seen[name] = (before or 0) + 1
    if part == name .. (before and '-' .. before or '') then
      return node:start() + 1
    end
  end
end

-- Opens the file of a link, and a Markdown one as a page too. Without `path`: of the link at the cursor. Only a file in
-- the folder of the project, also when a link of the file system leads out of it: nobody checked what the text says.
function M.page_follow(win, path)
  win = win == 0 and api.nvim_get_current_win() or win
  path = path or link()
  if not pages[win] or not path or win ~= api.nvim_get_current_win() then
    return
  end
  local part = path:match('#(.+)')
  path = vim.uri_decode((path:gsub('[?#].*', '')))
  local function goes_to_part()
    local line = part and heading(api.nvim_win_get_buf(win), part)
    if line then
      api.nvim_win_set_cursor(win, { line, 0 })
    elseif part then
      api.nvim_echo({ { 'The page has no part ' .. part, 'ErrorMsg' } }, true, {})
    end
  end
  if path == '' then
    -- So that Ctrl+O leads back.
    vim.cmd("normal! m'")
    return goes_to_part()
  end
  local folder = vim.fn.getcwd(win)
  local from = path:sub(1, 1) == '/' and folder or vim.fs.dirname(api.nvim_buf_get_name(pages[win].buf))
  local file = vim.fs.normalize(from .. '/' .. path, { expand_env = false })
  local real, own = vim.uv.fs_realpath(file), vim.uv.fs_realpath(folder)
  local stat = real and vim.uv.fs_stat(real)
  if not own or not stat or stat.type ~= 'file' or not vim.startswith(real, own:gsub('/$', '') .. '/') then
    api.nvim_echo({ { 'The project has no file ' .. path, 'ErrorMsg' } }, true, {})
    return
  end
  M.turn_to(file, vim.NIL)
  local buf = api.nvim_win_get_buf(win)
  if can_be(win, buf) then
    goes_to_part()
    decide(win, buf, true)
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
