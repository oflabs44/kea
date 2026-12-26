-- The comments on lines of files. The server has them (`comments.rs`). Neovim follows their lines through every change of
-- an open file, and says where they are when the text rests.
local channel = ...
local M, kept, api = _G.kea_editor, _G.kea_kept, vim.api
local group = api.nvim_create_augroup('kea_comments', {})
local lines_of, bands = api.nvim_create_namespace('kea_comments'), api.nvim_create_namespace('kea_comment_bands')
-- In cells: a longer line is hard to read.
local WIDEST = 100

-- What outlives the server, by ID: `buf`, `first` and `last` (from 0), `from` and `to` (bytes, of the first and of the
-- last line), `whole`: it is about whole lines, and `gone`: somebody deleted them.
kept.comments = kept.comments or {}
-- By buffer: the text that these places are of. A file that is read again loses its marks.
kept.comment_texts = kept.comment_texts or {}
local own, texts = kept.comments, kept.comment_texts
-- What the server said last, by ID, and by buffer what the bands show.
local all, drawn = {}, {}

-- One without a look would not arrive at all. The window has its own for each (`look.rs`).
local function names()
  for _, name in ipairs({ 'KeaComment', 'KeaCommentFirst', 'KeaCommentGone', 'KeaCommentGoneFirst', 'KeaCommented' }) do
    api.nvim_set_hl(0, name, { fg = 0x808080 })
  end
end
names()
api.nvim_create_autocmd('ColorScheme', { group = group, callback = names })

local function text_of(buf)
  return table.concat(api.nvim_buf_get_lines(buf, 0, -1, false), '\n')
end

local function ids(buf)
  local found = {}
  for id, at in pairs(own) do
    if at.buf == buf and all[id] then
      table.insert(found, id)
    end
  end
  table.sort(found)
  return found
end

-- Where a file has these words, the nearest to a line.
local function find(text, quote, near)
  if vim.trim(quote) == '' then
    return
  end
  local best, row, seen, from = nil, 0, 1, 1
  while true do
    local a, b = text:find(quote, from, true)
    if not a then
      return best
    end
    row = row + select(2, text:sub(seen, a - 1):gsub('\n', ''))
    seen = a
    if best and math.abs(row - near) >= math.abs(best.first - near) then
      return best
    end
    local starts, _, more = a, quote:gsub('\n', '')
    while starts > 1 and text:byte(starts - 1) ~= 10 do
      starts = starts - 1
    end
    local after = text:sub(b + 1, b + 1)
    local to = more == 0 and b - starts + 1 or #vim.fn.split(quote, '\n', true)[more + 1]
    local whole = starts == a and (after == '' or after == '\n')
    best = { first = row, last = row + more, from = a - starts, to = to, whole = whole }
    from = a + 1
  end
end

local function lines(buf, first, last)
  local text = api.nvim_buf_get_lines(buf, last, last + 1, false)[1] or ''
  return { buf = buf, first = first, last = last, from = 0, to = #text, whole = true }
end

-- Words in a line need a mark of Neovim. `edited` counts whole lines itself, because a mark says nothing of a line that
-- is empty for a moment, as with `cc`, and one that is gone.
local function mark(id, at)
  own[id] = at
  if at.whole or at.gone then
    pcall(api.nvim_buf_del_extmark, at.buf, lines_of, id)
  else
    api.nvim_buf_set_extmark(at.buf, lines_of, at.first, at.from, {
      id = id,
      end_row = at.last,
      end_col = at.to,
      hl_group = 'KeaCommented',
    })
  end
end

local function place(id, buf, text)
  local one = all[id]
  local at = find(text, one.quote, one.first - 1)
  local count = api.nvim_buf_line_count(buf)
  if at then
    at.buf = buf
  elseif vim.trim(one.quote) == '' and one.last <= count then
    at = lines(buf, one.first - 1, one.last - 1)
  else
    local row = math.min(one.first, count) - 1
    at = { buf = buf, first = row, last = row, from = 0, to = 0, whole = true, gone = true }
  end
  mark(id, at)
end

-- Where lines are after a file was read again. nil: they are not there any more.
local function moved(hunks, first, last)
  local lo, hi, before, within = nil, nil, 0, 0
  for _, hunk in ipairs(hunks) do
    -- Where nothing goes or comes, it names the line before.
    local a, b = hunk[1] + (hunk[2] == 0 and 1 or 0), hunk[3] + (hunk[4] == 0 and 1 or 0)
    local to, new, more = a + hunk[2] - 1, b + hunk[4] - 1, hunk[4] - hunk[2]
    if a > last then
      break
    elseif to < first and a <= first then
      before = before + more
    else
      within = within + more
      lo = lo or a <= first and math.max(b, new - to + first) or nil
      hi = to >= last and new or hi
    end
  end
  lo, hi = lo or first + before, hi or last + before + within
  return lo <= hi and lo or nil, hi
end

local function read_again(buf)
  local old, text = texts[buf], text_of(buf)
  local hunks = vim.text.diff(old .. '\n', text .. '\n', { result_type = 'indices' })
  for _, id in ipairs(ids(buf)) do
    local at = own[id]
    local first, last = moved(hunks, at.first + 1, at.last + 1)
    if first and not at.gone and (at.whole or not text:find(all[id].quote, 1, true)) then
      mark(id, lines(buf, first - 1, last - 1))
    else
      place(id, buf, text)
    end
  end
  texts[buf] = text
end

-- The lines from `first` to before `old` are now those to before `new`.
local function edited(buf, first, old, new)
  for _, id in ipairs(ids(buf)) do
    local at = own[id]
    if old <= at.first then
      at.first, at.last = at.first + new - old, at.last + new - old
    elseif first <= at.last and new == first and first <= at.first and old > at.last then
      at.gone, at.first, at.last = true, first, first
    elseif first <= at.last then
      at.last = old > at.last and math.min(at.last, new - 1) or at.last + new - old
      at.first = math.min(at.first, math.max(first, new - 1))
      at.last = math.max(at.first, at.last)
    end
  end
end

local function follow(buf)
  for _, id in ipairs(ids(buf)) do
    local at = own[id]
    if at.gone then
      mark(id, at)
    elseif at.whole then
      at.last = math.min(at.last, api.nvim_buf_line_count(buf) - 1)
      at.first = math.min(at.first, at.last)
      at.to = #api.nvim_buf_get_lines(buf, at.last, at.last + 1, false)[1]
    else
      local now = api.nvim_buf_get_extmark_by_id(buf, lines_of, id, { details = true })
      at.first, at.from, at.last, at.to = now[1], now[2], now[3].end_row, now[3].end_col
      at.gone = at.first == at.last and at.from >= at.to
    end
  end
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
        local fits = vim.fn.strcharpart(word, 0, math.max(1, math.floor(width / 2)))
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
    local info = vim.fn.getwininfo(win)[1]
    width = math.min(width, vim.fn.winwidth(win) - info.textoff - 4)
  end
  width = math.max(width, 10)
  local shows, before = {}, drawn[buf] or {}
  for _, id in ipairs(ids(buf)) do
    local at = own[id]
    local row = math.min(at.last, api.nvim_buf_line_count(buf) - 1)
    local is = { row, width, all[id].text, at.gone or false }
    shows[id] = is
    local stands = api.nvim_buf_get_extmark_by_id(buf, bands, id, {})[1]
    if stands ~= row or not vim.deep_equal(is, before[id]) then
      local name = at.gone and 'KeaCommentGone' or 'KeaComment'
      local rows = {}
      for nth, text in ipairs(wrapped(all[id].text, width)) do
        -- The first row of each says so, or two comments on one line would look like one.
        table.insert(rows, { { nth == 1 and ' ' or '', name .. 'First' }, { text == '' and ' ' or text, name } })
      end
      api.nvim_buf_set_extmark(buf, bands, row, 0, { id = id, virt_lines = rows })
    end
  end
  for id in pairs(before) do
    if not shows[id] then
      pcall(api.nvim_buf_del_extmark, buf, bands, id)
    end
  end
  drawn[buf] = shows
end

-- What the page of a Markdown file shows: the line and the byte of its end, the text, whether its lines are gone, and
-- where the words begin that it is about.
function M.comments_in(buf)
  return vim.tbl_map(function(id)
    local at = own[id]
    return { at.last, at.to, all[id].text, at.gone or false, at.first, at.from, at.whole }
  end, ids(buf))
end

function M.end_selection()
  if vim.fn.mode():find('[vV\22]') then
    vim.cmd.normal({ '\27', bang = true })
  end
end

local function say()
  local says = {}
  for id, at in pairs(own) do
    local one = all[id]
    if one and api.nvim_buf_is_loaded(at.buf) then
      local quote = one.quote
      if not at.gone then
        quote = table.concat(api.nvim_buf_get_text(at.buf, at.first, at.from, at.last, at.to, {}), '\n')
      end
      table.insert(says, { id, at.first + 1, at.last + 1, quote, at.gone or false })
    end
  end
  pcall(vim.rpcnotify, channel, 'kea_comments', says)
end

local function show(buf)
  draw(buf)
  if M.say_page then
    M.say_page(buf)
  end
end

local rests = assert(vim.uv.new_timer())
local function look()
  for buf in pairs(texts) do
    if api.nvim_buf_is_loaded(buf) then
      local text = text_of(buf)
      for _, id in ipairs(ids(buf)) do
        -- An undo, or a paste at another place, brings them back.
        if own[id].gone and text:find(all[id].quote, 1, true) then
          place(id, buf, text)
        end
      end
      texts[buf] = text
      show(buf)
    end
  end
  say()
end

local function changes(buf)
  follow(buf)
  show(buf)
  rests:start(250, 0, vim.schedule_wrap(look))
end

local watched = {}
local function watch(buf)
  if watched[buf] then
    return
  end
  watched[buf] = true
  local waits = false
  local function soon(does)
    if not waits then
      waits = true
      vim.schedule(function()
        waits = false
        if api.nvim_buf_is_loaded(buf) and M == _G.kea_editor then
          does(buf)
        end
      end)
    end
  end
  api.nvim_buf_attach(buf, false, {
    on_lines = function(_, _, _, first, old, new)
      if M ~= _G.kea_editor or not texts[buf] then
        watched[buf] = nil
        return true
      end
      edited(buf, first, old, new)
      soon(changes)
    end,
    on_detach = function()
      watched[buf] = nil
    end,
  })
end

-- Gives the comments of a file their places in this buffer.
local function open(buf)
  local name = api.nvim_buf_is_loaded(buf) and vim.bo[buf].buftype == '' and api.nvim_buf_get_name(buf) or ''
  if name == '' or not next(all) then
    return
  end
  local real, text = vim.uv.fs_realpath(name) or name, nil
  for id, one in pairs(all) do
    if one.real == real and not (own[id] and own[id].buf == buf) then
      text = text or text_of(buf)
      place(id, buf, text)
    end
  end
  if text then
    texts[buf] = text
    watch(buf)
  end
end

-- `list`: all that wait to be sent, each as its ID, file, first line, quote, last line, and text.
function M.comments(list)
  all = {}
  for _, one in ipairs(list) do
    local real = vim.uv.fs_realpath(one[2]) or one[2]
    all[one[1]] = { real = real, first = one[3], quote = one[4], last = one[5], text = one[6] }
  end
  local gone = {}
  for id, at in pairs(own) do
    if not all[id] then
      pcall(api.nvim_buf_del_extmark, at.buf, lines_of, id)
      own[id], gone[at.buf] = nil, true
    end
  end
  for _, buf in ipairs(api.nvim_list_bufs()) do
    open(buf)
  end
  for buf in pairs(texts) do
    if api.nvim_buf_is_loaded(buf) then
      watch(buf)
      show(buf)
      if not ids(buf)[1] then
        texts[buf], drawn[buf] = nil, nil
      end
    end
  end
  say()
end

api.nvim_create_autocmd('BufReadPost', {
  group = group,
  callback = function(event)
    vim.schedule(function()
      local buf = event.buf
      if not api.nvim_buf_is_loaded(buf) then
        return
      elseif texts[buf] then
        drawn[buf] = nil
        read_again(buf)
        watch(buf)
        show(buf)
        say()
      else
        open(buf)
        if texts[buf] then
          show(buf)
          say()
        end
      end
    end)
  end,
})
api.nvim_create_autocmd('BufWipeout', {
  group = group,
  callback = function(event)
    texts[event.buf], drawn[event.buf] = nil, nil
    for id, at in pairs(own) do
      own[id] = at.buf ~= event.buf and at or nil
    end
  end,
})
api.nvim_create_autocmd({ 'WinResized', 'BufWinEnter' }, {
  group = group,
  callback = vim.schedule_wrap(function()
    for buf in pairs(texts) do
      if api.nvim_buf_is_loaded(buf) then
        draw(buf)
      end
    end
  end),
})
