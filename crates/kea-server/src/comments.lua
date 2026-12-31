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
-- about whole lines, and `gone`: somebody deleted them. `was` is then its place before, in the text `lines`.
-- A buffer with `b:kea_text_of` has a text that this file had once, for a review (`review.lua`).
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

local function words(text)
  return (vim.trim(text):gsub('%s+', ' '))
end

-- The words of all lines as one text, which has one byte before the first line, and the byte in it where each line begins.
local function joined(lines, sep)
  local parts, starts, size = {}, {}, 1
  for row, line in ipairs(lines) do
    line = words(line)
    starts[row] = size
    if line ~= '' then
      table.insert(parts, line)
      size = size + #line + 1
    end
  end
  return { sep .. table.concat(parts, sep) .. sep, starts }
end

-- Where the words of a quote are, no matter how the lines are indented or broken. Only when they are at `near`, or once in
-- the file: the wrong lines are worse than none. `whole`: they fill their lines. `once`: what a look at
-- this text needs only once. `hunks`: only where something new came.
local function find(lines, one, near, whole, once, hunks)
  local sep = whole and '\n' or ' '
  once[sep] = once[sep] or joined(lines, sep)
  local text, starts = unpack(once[sep])
  local want = vim.tbl_filter(function(line)
    return line ~= ''
  end, vim.tbl_map(words, vim.split(one.quote, '\n', { plain = true })))
  local quote = table.concat(want, sep)
  if quote == '' then
    return nil
  end
  local edge = whole and sep or ''
  local function row_of(at)
    local row = 1
    while starts[row + 1] and starts[row + 1] <= at do
      row = row + 1
    end
    return row
  end
  -- The byte in the line, from the one in the words of all lines.
  local function byte_of(row, at)
    local line, count = lines[row], starts[row] - 1
    for byte = #line:match('^%s*') + 1, #line do
      if not line:find('^%s%s', byte - 1) or byte == 1 then
        count = count + 1
      end
      if count == at then
        return byte
      end
    end
    return #line
  end
  local a, b = text:find(edge .. quote .. edge, starts[near + 1] or size, true)
  if not a or row_of(a + #edge - 1) ~= near + 1 then
    a, b = text:find(edge .. quote .. edge, 1, true)
    if not a or text:find(edge .. quote .. edge, a + 1, true) then
      return nil
    end
  end
  a, b = a + #edge - 1, b - #edge - 1
  local first, last = row_of(a), row_of(b)
  local is_new = not hunks
  for _, hunk in ipairs(hunks or {}) do
    is_new = is_new or hunk[4] > 0 and first <= hunk[3] + hunk[4] - 1 and last >= hunk[3]
  end
  if not is_new then
    return nil
  elseif whole then
    return { first = first - 1, last = last - 1, from = 0, to = #lines[last], whole = true }
  end
  return { first = first - 1, last = last - 1, from = byte_of(first, a) - 1, to = byte_of(last, b), whole = false }
end

-- The new line that has the most words of an old one. nil: none has half of them, or two have as many. `same`: the line
-- at the same place, when as many lines came as went.
local function likest(old, new, from, to, same)
  local best, most, is_tie, has = nil, 0, false, {}
  for word in old:gmatch('[%w_\128-\255]+') do
    has[word] = true
  end
  local all = vim.tbl_count(has)
  for row = from, to do
    local both, count, seen = 0, 0, {}
    for word in new[row]:gmatch('[%w_\128-\255]+') do
      if not seen[word] then
        seen[word], count = true, count + 1
        both = both + (has[word] and 1 or 0)
      end
    end
    local least = math.min(all, count)
    local score = words(old) == words(new[row]) and math.huge
      or (both >= 2 or row == same and both > 0) and both * 2 >= least and both
      or 0
    if score > most or score == most and score > 0 and row == same then
      best, most, is_tie = row, score, false
    elseif score == most and row ~= same and best ~= same then
      is_tie = true
    end
  end
  return not is_tie and best or nil
end

-- The line that was `row`, both from 1. nil and a line: it is gone, and was there.
local function moved(hunks, old, new, row)
  local now = row
  for _, hunk in ipairs(hunks) do
    -- Where nothing goes or comes, it names the line before.
    local a, b = hunk[1] + (hunk[2] == 0 and 1 or 0), hunk[3] + (hunk[4] == 0 and 1 or 0)
    if row < a then
      break
    elseif row < a + hunk[2] then
      -- Somebody typed in this line, whatever is left of it.
      if hunk[2] == 1 and (hunk[4] == 1 or hunk[4] > 0 and words(old[row]) == '') then
        return b, b
      end
      return likest(old[row], new, b, b + hunk[4] - 1, hunk[2] == hunk[4] and b + row - a), b
    end
    now = row + b + hunk[4] - a - hunk[2]
  end
  return now, now
end

-- Whether a line is still the one that it was. A bracket alone looks like each other one, so some line near it must be
-- there too.
local function is_known(hunks, old, new, row)
  local is_alone = not old[row]:find('[%w\128-\255]') and words(old[row]) ~= ''
  local is_known = true
  for near = is_alone and math.max(row - 3, 1) or row, is_alone and math.min(row + 3, #old) or 0 do
    if old[near]:find('%w') then
      is_known = false
      if moved(hunks, old, new, near) then
        return true
      end
    end
  end
  return is_known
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

local function hunks_of(old, new, once)
  once[old] = once[old] or vim.text.diff(
    table.concat(old, '\n') .. '\n',
    table.concat(new, '\n') .. '\n',
    { result_type = 'indices', ignore_whitespace = true }
  )
  return once[old]
end

-- From the text `old`. One whose lines are gone keeps that text and its place there: undo, another branch, or an agent
-- that writes the file in two steps can bring them back.
local function follow(at, old, new, once)
  local hunks = hunks_of(old, new, once)
  local first, there = moved(hunks, old, new, at.first + 1)
  local last, is_same = nil, true
  for row = at.first, at.last do
    local now = moved(hunks, old, new, row + 1)
    first, last = first or now, now or last
    is_same = is_same and now and now == first + row - at.first and words(old[row + 1]) == words(new[now])
  end
  if at.first == at.last and not is_known(hunks, old, new, at.first + 1) then
    first, is_same = nil, false
  end
  local found = not is_same and find(new, at, (first or there) - 1, at.whole, once, hunks)
  if found then
    return found
  end
  local is_there = first and last >= first
  if is_there and at.last > at.first and not is_same then
    -- Of more lines, a bracket alone is not what somebody wrote about.
    is_there = table.concat(new, '\n', first, last):find('%w') or not at.quote:find('%w')
  end
  if is_there then
    local from = at.whole and 0 or byte(old[at.first + 1], new[first], at.from)
    local to = at.whole and #new[last] or byte(old[at.last + 1], new[last], at.to, true)
    if at.whole or first < last or from < to then
      return { first = first - 1, last = last - 1, from = from, to = to, whole = at.whole }
    end
  end
  -- A paragraph with other line breaks.
  found = at.whole and find(new, at, there - 1, false, once, hunks)
  local row = math.min(first or there, #new) - 1
  return found or { first = row, last = row, from = 0, to = 0, whole = at.whole, gone = true, was = at, lines = old }
end

-- Where the server says that it is, as in a file that is open for the first time.
local function placed(one, lines, once)
  local first, last = math.min(math.max(one.first, 1), #lines), math.max(one.last, 1)
  if vim.trim(one.quote) == '' and last <= #lines then
    return { first = first - 1, last = last - 1, from = 0, to = #lines[last], whole = true }
  end
  local found = find(lines, one, first - 1, true, once) or find(lines, one, first - 1, false, once)
  if found then
    -- The server does not keep all of a long quote.
    local cut = one.last - one.first - select(2, one.quote:gsub('\n', ''))
    found.last = math.min(found.last + math.max(cut, 0), #lines - 1)
    found.to = cut > 0 and #lines[found.last + 1] or found.to
    return found
  end
  return { first = first - 1, last = first - 1, from = 0, to = 0, whole = true, gone = true }
end

-- One about lines that a change removed is only looked for in the old text: the same words can be somewhere in the new
-- one. There it stays at the line where they would be.
local function removed(one, was, old, new, once)
  local row = one.first
  if was then
    row = select(2, moved(hunks_of(old, new, once), old, new, was.first + 1))
  end
  row = math.min(math.max(row, 1), #new) - 1
  return { first = row, last = row, from = 0, to = 0, whole = true, gone = true, quote = one.quote }
end

-- In the old text, where nobody changes a line. nil: it is about the new one.
local function in_old(one, lines, once)
  local count = select(2, one.quote:gsub('\n', ''))
  local at = one.old and { first = one.old, last = one.old + count, quote = one.quote } or one
  local found = placed(at, lines, once)
  found.quote = one.quote
  return not found.gone and found or nil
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
  for buf, file in pairs(files) do
    for id, at in pairs(vim.b[buf].kea_text_of and {} or file.at) do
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
  local old_of = api.nvim_buf_is_loaded(buf) and vim.b[buf].kea_text_of
  local name = old_of or is_file and api.nvim_buf_get_name(buf) or ''
  if name == '' or M ~= _G.kea_editor then
    return
  end
  local real, file, at = vim.uv.fs_realpath(name) or name, files[buf], {}
  local new, once = nil, {}
  for id, one in pairs(all) do
    if one.real == real then
      new = new or api.nvim_buf_get_lines(buf, 0, -1, false)
      local old = file and file.at[id]
      if old_of then
        at[id] = in_old(one, new, once)
      elseif one.old then
        at[id] = removed(one, old, file and file.lines, new, once)
      else
        if old and old.gone and not old.was then
          old = nil
        end
        local was = old and old.was or old
        at[id] = was and follow(was, old.lines or file.lines, new, once) or placed(one, new, once)
        local is = at[id]
        is.quote = is.gone and (was or one).quote
          or table.concat(api.nvim_buf_get_text(buf, is.first, is.from, is.last, is.to, {}), '\n')
      end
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

M.comments_look = look

-- How many wait in a repository. One inside of it is another one.
function M.comments_in(root)
  return vim.iter(pairs(all)):fold(0, function(count, _, one)
    return count + (vim.fs.root(one.real, '.git') == root and 1 or 0)
  end)
end

-- `list`: all that wait to be sent, each as its ID, file, first line, quote, last line, text, and first line in the old
-- text.
function M.comments(list)
  all = {}
  for _, one in ipairs(list) do
    local real = vim.uv.fs_realpath(one[2]) or one[2]
    all[one[1]] = { real = real, first = one[3], quote = one[4], last = one[5], text = one[6] }
    all[one[1]].old = one[7] ~= vim.NIL and one[7] or nil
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
