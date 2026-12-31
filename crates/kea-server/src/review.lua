-- The review of what changed in a folder of Git: the old lines between the new ones, and the way from one change to the
-- next, also into the next file. `review.rs` says which files. It runs after `comments.lua`.
local M, kept, api = _G.kea_editor, _G.kea_kept, vim.api
local group = api.nvim_create_augroup('kea_review', {})
local marks = api.nvim_create_namespace('kea_review')

-- By pane: `root`, `base` (a commit), and `files`, each with its `path`, its `kind` (`new`, `changed`, `deleted`), and
-- `old`, its text in that commit, once somebody needed it.
kept.reviews = kept.reviews or {}
-- By path: the text that the person saw last. From then on, only what is different from it is new.
kept.seen = kept.seen or {}

-- Without a look, a line would not arrive at all. The window has its own for each (`look.rs`).
local function names()
  api.nvim_set_hl(0, 'KeaAdded', { bg = 0x204020 })
  api.nvim_set_hl(0, 'KeaRemoved', { bg = 0x402020 })
end
names()
api.nvim_create_autocmd('ColorScheme', { group = group, callback = names })

local function lines_of(text)
  local lines = vim.split(text, '\n', { plain = true })
  if lines[#lines] == '' then
    table.remove(lines)
  end
  return lines
end

local function old_of(review, file)
  if not file.old then
    local name = review.base .. ':' .. file.path:sub(#review.root + 2)
    local git = { 'git', '--no-pager', 'cat-file', 'blob', name }
    local env = { GIT_OPTIONAL_LOCKS = '0', GIT_NO_LAZY_FETCH = '1' }
    local got = file.kind ~= 'new' and vim.system(git, { cwd = review.root, env = env }):wait(5000)
    if got and got.code ~= 0 then
      error('Git does not give the old text of ' .. name, 0)
    end
    file.old = got and got.stdout or ''
  end
  return file.old
end

local function now_of(file)
  local buf = vim.fn.bufexists(file.path) == 1 and vim.fn.bufnr(file.path) or -1
  if buf > 0 and api.nvim_buf_is_loaded(buf) then
    return table.concat(api.nvim_buf_get_lines(buf, 0, -1, false), '\n') .. '\n'
  end
  local disk = io.open(file.path, 'rb')
  local text = disk and disk:read('*a') or ''
  if disk then
    disk:close()
  end
  return text
end

-- `seen`: as the person saw it. `again`: it changed after that. `open`: they did not see it yet.
local function state_of(file)
  local seen = kept.seen[file.path]
  return not seen and 'open' or seen == now_of(file) and 'seen' or 'again'
end

-- What a file is compared with now, its text, and where they differ: line and count in the old one, and in the new one.
local function changes(review, file)
  local old = state_of(file) == 'again' and kept.seen[file.path] or old_of(review, file)
  local new = now_of(file)
  return old, new, vim.text.diff(old, new, { result_type = 'indices', algorithm = 'histogram' })
end

local function file_in(pane, path)
  for at, file in ipairs(kept.reviews[pane] and kept.reviews[pane].files or {}) do
    if file.path == path then
      return file, at
    end
  end
end

-- The file of the review that a buffer shows, and whether it is the old text of it.
local function shown_in(pane, buf)
  local path = vim.b[buf].kea_old
  local file, at = file_in(pane, path or api.nvim_buf_get_name(buf))
  return file, at, path ~= nil
end

-- The lines `first` (from 1) and `count` after it of a text, for between the lines of another one, in the colours of code.
local function rows_of(path, text, first, count, group_name)
  local lines, by_row = lines_of(text), {}
  local found = M.colours(path, text, first - 1, count)
  for _, mark in ipairs(found ~= vim.NIL and found[2] or {}) do
    by_row[mark[1]] = by_row[mark[1]] or {}
    table.insert(by_row[mark[1]], mark)
  end
  local rows = {}
  for nth = 0, count - 1 do
    local line, looks, chunks = lines[first + nth] or '', {}, {}
    for _, mark in ipairs(by_row[nth] or {}) do
      for byte = mark[2] + 1, mark[3] do
        looks[byte] = found[1][mark[4] + 1][1]
      end
    end
    local from = 1
    for byte = 1, #line do
      if byte == #line or looks[byte + 1] ~= looks[byte] then
        table.insert(chunks, { line:sub(from, byte), looks[byte] and { group_name, looks[byte] } or group_name })
        from = byte + 1
      end
    end
    -- Neovim 0.12 colours only the text of such a line.
    table.insert(chunks, { (' '):rep(vim.o.columns), group_name })
    table.insert(rows, chunks)
  end
  return rows
end

local function draw(pane, buf)
  local review = kept.reviews[pane]
  local file, _, is_old = shown_in(pane, buf)
  api.nvim_buf_clear_namespace(buf, marks, 0, -1)
  if not file then
    return
  end
  local old, new, hunks = changes(review, file)
  local own, other = 'KeaAdded', 'KeaRemoved'
  if is_old then
    own, other = other, own
  end
  local last = api.nvim_buf_line_count(buf)
  for _, hunk in ipairs(hunks) do
    local gone, goes, here, count = unpack(hunk)
    if is_old then
      gone, goes, here, count = here, count, gone, goes
    end
    for line = here, here + count - 1 do
      if line <= last then
        api.nvim_buf_set_extmark(buf, marks, line - 1, 0, { line_hl_group = own })
      end
    end
    -- The whole file is on the other side when it is new or deleted.
    if goes > 0 then
      local rows = rows_of(file.path, is_old and new or old, gone, goes, other)
      -- What is new stands below what is old. And where nothing came, the old lines stand below the line before.
      local is_below = here > 0 and (is_old or count == 0)
      local row = math.min(math.max(here + math.max(count, 1) - 1, 1), last) - 1
      row = is_below and row or math.max(here, 1) - 1
      api.nvim_buf_set_extmark(buf, marks, row, 0, { virt_lines = rows, virt_lines_above = not is_below })
    end
  end
end

-- Where the cursor goes for each change, and how many rows stand above the first line.
local function stops(pane, buf)
  local file, _, is_old = shown_in(pane, buf)
  local lines, above = {}, 0
  if file then
    local _, _, hunks = changes(kept.reviews[pane], file)
    for _, hunk in ipairs(hunks) do
      local line, goes = hunk[is_old and 1 or 3], hunk[is_old and 4 or 2]
      table.insert(lines, math.max(line, 1))
      above = line <= 1 and (line == 0 or hunk[is_old and 2 or 4] > 0) and goes or above
    end
  end
  return lines, above
end

local function goes_to(win, line, above)
  api.nvim_win_set_cursor(win, { math.min(line, api.nvim_buf_line_count(api.nvim_win_get_buf(win))), 0 })
  api.nvim_win_call(win, function()
    vim.cmd('normal! zz^')
    if line == 1 then
      vim.fn.winrestview({ topline = 1, topfill = above })
    end
  end)
end

-- The text from before of a file, which nobody can change. It has the place of the file, so that a comment knows it.
local function old_buffer(review, file)
  local buf = vim.fn.bufadd('kea-old://' .. file.path)
  if not vim.b[buf].kea_old then
    vim.fn.bufload(buf)
    vim.bo[buf].buftype, vim.bo[buf].swapfile, vim.bo[buf].bufhidden = 'acwrite', false, 'hide'
    vim.b[buf].kea_old = file.path
  end
  local old = changes(review, file)
  vim.bo[buf].modifiable = true
  api.nvim_buf_set_lines(buf, 0, -1, false, lines_of(old))
  vim.bo[buf].modifiable, vim.bo[buf].modified = false, false
  local kind = vim.filetype.match({ filename = file.path, contents = lines_of(old) })
  if kind and vim.bo[buf].filetype ~= kind then
    vim.bo[buf].filetype = kind
  end
  return buf
end

local function show_old(win, file)
  local buf = old_buffer(kept.reviews[vim.w[win].kea_pane], file)
  api.nvim_win_set_buf(win, buf)
  vim.w[win].kea_file = { file = file.path, buf = buf, name = api.nvim_buf_get_name(buf) }
  M.comments_again(buf)
end

local function show_new(win, file, line)
  -- The old text had the name of the file, so Kea would think that it shows already.
  vim.w[win].kea_file = nil
  api.nvim_win_call(win, function()
    M.turn_to(file.path, line, 1)
  end)
end

local step, turn
local function keys(buf)
  local function map(key, what, does)
    vim.keymap.set('n', key, does, { buffer = buf, desc = what })
  end
  map(']c', 'Next change', function() step(1) end)
  map('[c', 'Previous change', function() step(-1) end)
  map(']f', 'Next file of the review', function() step(1, true) end)
  map('[f', 'Previous file of the review', function() step(-1, true) end)
  map('go', 'Old text, or the new one', function() turn() end)
end

local function arrive(win)
  local pane, buf = vim.w[win].kea_pane, api.nvim_win_get_buf(win)
  if pane and shown_in(pane, buf) then
    keys(buf)
    -- New marks take away what stood above the first line.
    api.nvim_win_call(win, function()
      local view = vim.fn.winsaveview()
      draw(pane, buf)
      if view.topline == 1 then
        vim.fn.winrestview({ topline = 1, topfill = view.topfill })
      end
    end)
  end
end

-- Shows a file of the review at its first change, or at its last one.
local function show(win, file, at_end)
  if file.kind == 'deleted' then
    show_old(win, file)
  else
    show_new(win, file, 1)
  end
  arrive(win)
  local lines, above = stops(vim.w[win].kea_pane, api.nvim_win_get_buf(win))
  goes_to(win, lines[at_end and #lines or 1] or 1, above)
  M.tell_again()
end

local function is_done(files)
  return vim.iter(files):all(function(file)
    return state_of(file) == 'seen'
  end)
end

-- The next change, or the one before. Past the last one of a file, the person saw that file. `whole`: go to another file,
-- and do not say that this one is seen.
function step(by, whole)
  local win = api.nvim_get_current_win()
  local pane, buf = vim.w[win].kea_pane, api.nvim_get_current_buf()
  local review, file, at = kept.reviews[pane], shown_in(pane, buf)
  if not review then
    return vim.cmd.normal({ (by > 0 and ']' or '[') .. (whole and 'f' or 'c'), bang = true })
  end
  local lines, above = stops(pane, buf)
  local line = api.nvim_win_get_cursor(win)[1]
  for nth = by > 0 and 1 or #lines, by > 0 and #lines or 1, by do
    if not whole and (lines[nth] - line) * by > 0 then
      vim.cmd("normal! m'")
      return goes_to(win, lines[nth], above)
    end
  end
  if file and by > 0 and not whole then
    kept.seen[file.path] = now_of(file)
    draw(pane, buf)
    M.review_list(pane)
  end
  local count = #review.files
  if by > 0 and is_done(review.files) then
    M.tell_again()
    local waits = M.comments_waiting(review.root)
    local text = waits == 0 and 'Nothing is left.'
      or ('%d %s to be sent.'):format(waits, waits == 1 and 'comment waits' or 'comments wait')
    return M.note({ title = ('You saw all %d files'):format(count), text = text }, 'kea_review')
  end
  for nth = 1, count do
    local next_at = ((at or 1) - 1 + nth * by) % count + 1
    local other = review.files[next_at]
    -- Back leads also to what one saw.
    if by < 0 or state_of(other) ~= 'seen' then
      return show(win, other, by < 0 and not whole)
    end
  end
end

-- The other side of the file, at the same place.
function turn()
  local win = api.nvim_get_current_win()
  local pane, buf = vim.w[win].kea_pane, api.nvim_get_current_buf()
  local file, _, is_old = shown_in(pane, buf)
  if not file or file.kind ~= 'changed' then
    return M.note({ title = 'This file has only one side' }, 'kea_review')
  end
  local _, _, hunks = changes(kept.reviews[pane], file)
  local line = M.other_line(hunks, api.nvim_win_get_cursor(win)[1], is_old)
  if is_old then
    show_new(win, file, line)
  else
    show_old(win, file)
  end
  arrive(win)
  goes_to(win, line, 0)
  M.tell_again()
end

-- The line of the other side, and whether this one is only here.
function M.other_line(hunks, line, is_old)
  local moves = 0
  for _, hunk in ipairs(hunks) do
    local here, count, there, comes = hunk[3], hunk[4], hunk[1], hunk[2]
    if is_old then
      here, count, there, comes = there, comes, here, count
    end
    local first = here + (count == 0 and 1 or 0)
    if line < first then
      break
    elseif line < first + count then
      return math.max(there + math.max(math.min(line - first, comes - 1), 0), 1), true
    end
    moves = moves + comes - count
  end
  return line + moves, false
end

-- For a comment on the old text: the file, the lines of the new text where it stands, the words, and whether they are gone.
function M.old_place(pane)
  local win = M.shown()[pane]
  local buf = win and api.nvim_win_get_buf(win)
  local file, _, is_old = shown_in(pane, buf or 0)
  if not file or not is_old then
    return vim.NIL
  end
  local seen = M.see(pane, 4000)
  local selected = seen[9]
  local first, last = seen[5][1], seen[5][1]
  if type(selected) == 'table' then
    first, last = selected[2][1], selected[3][1]
    M.end_selection()
  end
  local quote = table.concat(api.nvim_buf_get_lines(buf, first - 1, last, false), '\n')
  if file.kind == 'deleted' then
    return { file.path, first, last, quote, true }
  end
  local _, _, hunks = changes(kept.reviews[pane], file)
  local is_gone, from, to = false, nil, nil
  for line = first, last do
    local there, is_only = M.other_line(hunks, line, true)
    is_gone, from, to = is_gone or is_only, from or there, there
  end
  return { file.path, from, math.max(from, to), quote, is_gone }
end

-- For the header: the file from the root on, and which one it is.
function M.review_says(pane, buf)
  local file, at, is_old = shown_in(pane, buf)
  if not file then
    return vim.NIL
  end
  local review = kept.reviews[pane]
  local says = file.path:sub(#review.root + 2)
  local word = file.kind == 'deleted' and 'deleted' or is_old and 'old text' or file.kind == 'new' and 'new'
  local is_seen = state_of(file) == 'seen'
  return ('%s%s  %d of %d%s'):format(says, word and ', ' .. word or '', at, #review.files, is_seen and ', seen' or '')
end

-- The files are the quickfix list too, so the list of Kea, `:cnext`, and `:cfdo` work on them.
function M.review_list(pane)
  local review, items = kept.reviews[pane], {}
  for _, file in ipairs(review.files) do
    local _, _, hunks = changes(review, file)
    local more, less = 0, 0
    for _, hunk in ipairs(hunks) do
      more, less = more + hunk[4], less + hunk[2]
    end
    local state = state_of(file)
    local word = state == 'seen' and 'Seen' or state == 'again' and 'Changed again' or 'Open'
    local name = file.path:sub(#review.root + 2)
    local text = ('%s  +%d −%d%s'):format(name, more, less, word == 'Open' and '' or '  ' .. word)
    table.insert(items, { filename = file.path, lnum = math.max(hunks[1] and hunks[1][3] or 1, 1), text = text })
  end
  local is_there = review.list and vim.fn.getqflist({ id = review.list, id_ = 0 }).id == review.list
  vim.fn.setqflist({}, is_there and 'r' or ' ', { id = is_there and review.list or nil, title = 'Review', items = items })
  review.list = is_there and review.list or vim.fn.getqflist({ id = 0 }).id
end

-- Begins in this pane. `files`: each as its path and its kind.
function M.review(pane, root, base, files)
  local win = M.shown()[pane]
  if not win then
    error('the pane has no window', 0)
  end
  local review = { root = root, base = base, files = {} }
  for _, file in ipairs(files) do
    table.insert(review.files, { path = file[1], kind = file[2] })
  end
  kept.reviews[pane] = review
  M.review_list(pane)
  local first = vim.iter(review.files):find(function(file)
    return state_of(file) ~= 'seen'
  end)
  show(win, first or review.files[1])
  if not first then
    M.note({ title = 'Nothing new since you looked last' }, 'kea_review')
  end
end

api.nvim_create_autocmd({ 'BufWinEnter', 'BufReadPost', 'TextChanged', 'InsertLeave' }, {
  group = group,
  callback = function(event)
    vim.schedule(function()
      for _, win in ipairs(vim.fn.win_findbuf(event.buf)) do
        local pane = vim.w[win].kea_pane
        local file = pane and file_in(pane, api.nvim_buf_get_name(event.buf))
        -- From the list, a deleted file opens by its name.
        if file and file.kind == 'deleted' then
          show_old(win, file)
        end
        arrive(win)
      end
      M.tell_again()
    end)
  end,
})
