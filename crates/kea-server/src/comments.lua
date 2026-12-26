-- The comments on lines of files. The server has them (`comments.rs`). Neovim follows their lines: after each change it
-- compares the text with the one before, no matter who changed it.
local channel = ...
local M, kept, api = _G.kea_editor, _G.kea_kept, vim.api
local group = api.nvim_create_augroup('kea_comments', {})
local marks = api.nvim_create_namespace('kea_comments')
-- In cells: a longer line is hard to read.
local WIDEST = 100

-- By buffer, and it outlives the server: `lines`, the text that the places are of, and `at`, by the ID of a comment: `first`
-- and `last` (from 0), `from` and `to` (bytes, in the first and in the last line), `quote`, the words there, `whole`: it is
-- about whole lines, and `gone`: somebody deleted them.
kept.comments = kept.comments or {}
local files = kept.comments
-- What the server said last, by ID.
local all = {}

-- One without a look would not arrive at all. The window has its own for each (`look.rs`).
local function names()
  for _, name in ipairs({ 'KeaComment', 'KeaCommentFirst', 'KeaCommentGone', 'KeaCommentGoneFirst', 'KeaCommented' }) do
    api.nvim_set_hl(0, name, { fg = 0x808080 })
  end
end
names()
api.nvim_create_autocmd('ColorScheme', { group = group, callback = names })

-- Where these words are, the nearest to a line. `hunks`: only where something new came.
local function find(lines, one, near, hunks)
  local want, best = vim.split(one.quote, '\n', { plain = true }), nil
  local more = #want - 1
  local function is_new(row)
    for _, hunk in ipairs(hunks or {}) do
      if hunk[4] > 0 and row <= hunk[3] + hunk[4] - 1 and row + more >= hunk[3] then
        return true
      end
    end
    return not hunks
  end
  for row = 1, vim.trim(one.quote) == '' and 0 or #lines - more do
    local is_near = not best or math.abs(row - 1 - near) < math.abs(best.first - near)
    if is_near and lines[row]:find(want[1], 1, true) and is_new(row) then
      local text = table.concat(lines, '\n', row, row + more)
      local a, b = text:find(one.quote, 1, true)
      if a and a <= #lines[row] + 1 and (not one.whole or #text == #one.quote) then
        local to = #lines[row + more] - (#text - b)
        best = { first = row - 1, last = row - 1 + more, from = a - 1, to = to, whole = #text == #one.quote }
      end
    end
  end
  return best
end

-- The line that was `row`, both from 1. nil and a line: it is gone, and was there. `is_last`: of the new lines that took
-- its place, the last one.
local function moved(hunks, row, is_last)
  local now = row
  for _, hunk in ipairs(hunks) do
    -- Where nothing goes or comes, it names the line before.
    local a, b = hunk[1] + (hunk[2] == 0 and 1 or 0), hunk[3] + (hunk[4] == 0 and 1 or 0)
    if row < a then
      break
    elseif row < a + hunk[2] then
      local new = b + (is_last and math.max(hunk[4] - hunk[2], 0) or 0) + row - a
      return new < b + hunk[4] and new or nil, b
    end
    now = row + b + hunk[4] - a - hunk[2]
  end
  return now, now
end

-- The byte that was `at` in a line. What somebody typed at the edge of the words is not theirs.
local function byte(old, new, at, is_end)
  local same = math.min(#old, #new)
  local head, tail = 0, 0
  while head < same and old:byte(head + 1) == new:byte(head + 1) do
    head = head + 1
  end
  while tail < same - head and old:byte(#old - tail) == new:byte(#new - tail) do
    tail = tail + 1
  end
  if at >= #old - tail and not (is_end and at <= head) then
    return at + #new - #old
  elseif at > head then
    at = is_end and #new - tail or head
  end
  -- Not in the middle of a letter.
  return at < #new and at + (is_end and vim.str_utf_end or vim.str_utf_start)(new, at + 1) or at
end

local function follow(at, hunks, old, new)
  local first, last, top = nil, nil, nil
  for row = at.first + 1, at.last + 1 do
    local a, there = moved(hunks, row)
    first, last, top = first or a, moved(hunks, row, true) or last, top or there
  end
  local is_same = not at.gone and first and last - first == at.last - at.first
  for row = 0, is_same and at.last - at.first or -1 do
    is_same = is_same and old[at.first + 1 + row] == new[first + row]
  end
  local found = not is_same and find(new, at, (first or top) - 1, hunks)
  if found then
    return found
  elseif at.gone or not first then
    local row = math.min(first or top, #new) - 1
    return { first = row, last = row, from = 0, to = 0, whole = at.whole, gone = true }
  end
  local from = at.whole and 0 or byte(old[at.first + 1], new[first], at.from)
  local to = at.whole and #new[last] or byte(old[at.last + 1], new[last], at.to, true)
  local gone = not at.whole and first == last and from >= to
  return { first = first - 1, last = last - 1, from = from, to = to, whole = at.whole, gone = gone }
end

-- Where the server says that it is, as in a file that is open for the first time.
local function placed(one, lines)
  local found = find(lines, one, one.first - 1)
  if found then
    return found
  end
  local gone = vim.trim(one.quote) ~= '' or one.last > #lines
  local first = math.min(one.first, #lines)
  local last = gone and first or one.last
  return { first = first - 1, last = last - 1, from = 0, to = #lines[last], whole = true, gone = gone }
end

local function wrapped(text, width)
  local rows = {}
  for part in vim.gsplit(text:gsub('\t', '  '), '\n', { plain = true }) do
    local row = ''
    for word in part:gmatch('%s*%S+') do
      if row ~= '' and vim.fn.strdisplaywidth(row .. word) > width then
        table.insert(rows, row)
        row, word = '', vim.trim(word)
      end
      while vim.fn.strdisplaywidth(word) > width do
        local fits = vim.fn.strcharpart(word, 0, math.floor(width / 2))
        table.insert(rows, row .. fits)
        row, word = '', word:sub(#fits + 1)
      end
      row = row .. word
    end
    table.insert(rows, row)
  end
  return rows
end

-- Neovim leaves free rows below the lines, and the window draws the comment there. Only a comment that is saved or
-- removed, or another width, changes how many.
local function draw(buf)
  local width = WIDEST
  for _, win in ipairs(vim.fn.win_findbuf(buf)) do
    width = math.min(width, vim.fn.winwidth(win) - vim.fn.getwininfo(win)[1].textoff - 4)
  end
  api.nvim_buf_clear_namespace(buf, marks, 0, -1)
  for id, at in vim.spairs(files[buf].at) do
    local name, rows = at.gone and 'KeaCommentGone' or 'KeaComment', {}
    for nth, text in ipairs(wrapped(all[id].text, math.max(width, 10))) do
      -- The first row of each says so, or two comments on one line would look like one.
      table.insert(rows, { { nth == 1 and ' ' or '', name .. 'First' }, { text == '' and ' ' or text, name } })
    end
    api.nvim_buf_set_extmark(buf, marks, at.last, 0, { virt_lines = rows })
    if not at.whole and not at.gone then
      local ends = { end_row = at.last, end_col = at.to, hl_group = 'KeaCommented' }
      api.nvim_buf_set_extmark(buf, marks, at.first, at.from, ends)
    end
  end
end

-- What the page of a Markdown file shows: the line and the byte of its end, the text, whether its lines are gone, and
-- where the words begin that it is about.
function M.comments_in(buf)
  local shows = {}
  for id, at in vim.spairs(files[buf] and files[buf].at or {}) do
    table.insert(shows, { at.last, at.to, all[id].text, at.gone or false, at.first, at.from, at.whole })
  end
  return shows
end

function M.end_selection()
  if vim.fn.mode():find('[vV\22]') then
    vim.cmd.normal({ '\27', bang = true })
  end
end

-- Not at each key: the server saves it.
local rests, said = assert(vim.uv.new_timer()), nil
local function say()
  local says = {}
  for _, file in pairs(files) do
    for id, at in pairs(file.at) do
      table.insert(says, { id, at.first + 1, at.last + 1, at.quote, at.gone or false })
    end
  end
  if not vim.deep_equal(says, said) then
    said = says
    pcall(vim.rpcnotify, channel, 'kea_comments', says)
  end
end

local look
local watched = {}
local function watch(buf)
  if watched[buf] then
    return
  end
  local waits = false
  watched[buf] = api.nvim_buf_attach(buf, false, {
    on_lines = function()
      if M ~= _G.kea_editor or not files[buf] then
        watched[buf] = nil
        return true
      elseif not waits then
        waits = true
        vim.schedule(function()
          waits = false
          look(buf)
        end)
      end
    end,
    on_detach = function()
      watched[buf] = nil
    end,
  })
end

function look(buf)
  local is_file = api.nvim_buf_is_loaded(buf) and vim.bo[buf].buftype == ''
  local name = is_file and api.nvim_buf_get_name(buf) or ''
  if name == '' or M ~= _G.kea_editor then
    return
  end
  local real, file, at = vim.uv.fs_realpath(name) or name, files[buf], {}
  local new, hunks = nil, nil
  for id, one in pairs(all) do
    if one.real == real then
      new = new or api.nvim_buf_get_lines(buf, 0, -1, false)
      local old = file and file.at[id]
      if old then
        hunks = hunks
          or vim.text.diff(
            table.concat(file.lines, '\n') .. '\n',
            table.concat(new, '\n') .. '\n',
            { result_type = 'indices', linematch = 60 }
          )
        at[id] = follow(old, hunks, file.lines, new)
      else
        at[id] = placed(one, new)
      end
      local is = at[id]
      is.quote = is.gone and (old or one).quote
        or table.concat(api.nvim_buf_get_text(buf, is.first, is.from, is.last, is.to, {}), '\n')
    end
  end
  if not new and not file then
    return
  end
  files[buf] = { lines = new or {}, at = at }
  draw(buf)
  M.say_page(buf)
  rests:start(250, 0, vim.schedule_wrap(say))
  if new then
    watch(buf)
  else
    files[buf] = nil
  end
end

-- `list`: all that wait to be sent, each as its ID, file, first line, quote, last line, and text.
function M.comments(list)
  all = {}
  for _, one in ipairs(list) do
    local real = vim.uv.fs_realpath(one[2]) or one[2]
    all[one[1]] = { real = real, first = one[3], quote = one[4], last = one[5], text = one[6] }
  end
  vim.tbl_map(look, api.nvim_list_bufs())
end

api.nvim_create_autocmd('BufReadPost', {
  group = group,
  callback = function(event)
    vim.schedule(function()
      look(event.buf)
    end)
  end,
})
api.nvim_create_autocmd('BufWipeout', {
  group = group,
  callback = function(event)
    files[event.buf] = nil
  end,
})
api.nvim_create_autocmd({ 'WinResized', 'BufWinEnter' }, {
  group = group,
  callback = vim.schedule_wrap(function()
    for buf in pairs(files) do
      if api.nvim_buf_is_loaded(buf) then
        draw(buf)
      end
    end
  end),
})
