-- The review of what changed in a repository: the old lines between the new ones, and the way from one change to the next,
-- also into the next file. `review.rs` says which files, with their old texts. It runs after `comments.lua`.
--
-- The names of files and their texts come from outside: they are only ever values here, and never a part of a command.
local M, kept, api = _G.kea_editor, _G.kea_kept, vim.api
local group = api.nvim_create_augroup('kea_review', {})
local marks = api.nvim_create_namespace('kea_review')

-- Both outlive the server. By pane: `root`, `list` (the ID of its quickfix list), `folder` (where the next Neovim finds what
-- the person saw), and `files`, each with its `path`, its `kind` (`new`, `changed`, `deleted`), and `old`, its text from
-- before, with the `id` that Git has for it. No `old`: it is no text, or too long. `new`, only in the review of one commit:
-- its text and the `id` there, because the file on the disk can be another one by now.
kept.reviews = kept.reviews or {}
-- By path, the first one first: the `text` that the person saw last, for each `id` of an old text that it was compared with.
-- An empty text: they saw that it is deleted. From then on, only what is different from that text is new. It says nothing
-- of another old text: who saw what is not committed did not see the branch, and a merge can bring changes of others,
-- which are not to look like those of the agent. One without a `text` is a commit that they saw: its `id` names both texts.
kept.saw = kept.saw or {}
-- So many of a file. The ones that nothing came to for the longest time go first.
local MOST = 50

-- Without a look, a line would not arrive at all. The window has its own for each (`look.rs`).
local function names()
  api.nvim_set_hl(0, 'KeaAdded', { bg = 0x204020 })
  api.nvim_set_hl(0, 'KeaRemoved', { bg = 0x402020 })
end
names()
api.nvim_create_autocmd('ColorScheme', { group = group, callback = names })

-- As a buffer has it: without the kind of its line ends, and whether the last line has one.
local function plain(text)
  text = text:gsub('\r\n', '\n')
  text = (text == '' or text:sub(-1) == '\n') and text or text .. '\n'
  return text == '\n' and '' or text
end

local function lines_of(text)
  local lines = vim.split(text, '\n', { plain = true })
  if #lines > 1 then
    table.remove(lines)
  end
  return lines
end

-- The file as it is now, also when it is not saved.
local function on_disk(file)
  -- A deleted file can still be open somewhere.
  local buf = file.kind ~= 'deleted' and vim.fn.bufexists(file.path) == 1 and vim.fn.bufadd(file.path)
  if buf and api.nvim_buf_is_loaded(buf) then
    return plain(table.concat(api.nvim_buf_get_lines(buf, 0, -1, false), '\n'))
  end
  local disk = io.open(file.path, 'rb')
  local text = disk and disk:read('*a') or ''
  if disk then
    disk:close()
  end
  return plain(text)
end

-- For the review of one commit: the file of today can be anything, such as a pipe, or too long (`LONGEST` of
-- `changed.rs`). Then there is none.
local function today(file)
  local stat = vim.uv.fs_stat(file.path)
  if not stat then
    return ''
  elseif stat.type == 'file' and stat.size <= 1048576 then
    return on_disk(file)
  end
end

local function now_of(file)
  if file.new then
    return file.old and file.new.text or file.new.id
  elseif not file.old then
    local stat = vim.uv.fs_stat(file.path)
    return stat and ('%d %d.%d'):format(stat.size, stat.mtime.sec, stat.mtime.nsec) or ''
  end
  return on_disk(file)
end

local function key_of(file)
  return file.new and ('%s..%s'):format(file.id, file.new.id) or file.id
end
local function saw_of(file, key)
  for _, saw in ipairs(kept.saw[file.path] or {}) do
    if saw.id == (key or key_of(file)) then
      return saw.text or now_of(file)
    end
  end
end

-- One file on the disk for each file, named by its path.
local function saw_in(review, file)
  return ('%s/%s'):format(review.folder, vim.fn.sha256(file.path))
end
local function remember(review, file)
  local now, all, new = now_of(file), {}, {}
  if not file.new then
    new = { { id = file.id, text = now } }
  else
    new = { { id = key_of(file) } }
    if file.old then
      -- They can have seen already what came after this commit.
      now = saw_of(file, file.new.id) or now
      if not saw_of(file, file.id) or now == today(file) then
        table.insert(new, { id = file.id, text = now })
      end
    end
  end
  for _, saw in ipairs(kept.saw[file.path] or {}) do
    if saw.id == new[1].id or new[2] and saw.id == new[2].id then
      -- That one is new.
    elseif saw.text and saw.text == file.old then
      -- Who saw what came from A to B, and then from B to C, saw all from A to C.
      table.insert(new, { id = saw.id, text = now })
    else
      table.insert(all, saw)
    end
  end
  vim.list_extend(all, new)
  all = vim.list_slice(all, math.max(#all - MOST, 0) + 1)
  kept.saw[file.path] = all
  -- What stands in a `.env` is mostly a secret, so only this Neovim knows it.
  local is_secret = vim.startswith(vim.fs.basename(file.path), '.env')
  local disk = not is_secret and review.folder and io.open(saw_in(review, file) .. '.new', 'wb')
  if disk then
    disk:write(vim.mpack.encode(all))
    disk:close()
    os.rename(saw_in(review, file) .. '.new', saw_in(review, file))
  end
end
local function recall(review, file)
  local disk = not kept.saw[file.path] and review.folder and io.open(saw_in(review, file), 'rb')
  if disk then
    local is_whole, all = pcall(vim.mpack.decode, disk:read('*a'))
    kept.saw[file.path] = is_whole and type(all) == 'table' and all or nil
    disk:close()
  end
end

-- `open`: the person did not see it yet. `seen`: it is as they saw it. `again`: it changed after that.
local function state_of(file)
  local saw = saw_of(file)
  return not saw and 'open' or saw == now_of(file) and 'seen' or 'again'
end

-- What a file is compared with now, its text, and where they differ: line and count in the old one, and in the new one.
local function changes(file)
  local new = now_of(file)
  local saw = saw_of(file)
  -- One that came back is compared with what it was, and not with nothing.
  local old = not file.new and saw and saw ~= '' and saw ~= new and saw or file.old
  if not file.old then
    return '', '', {}
  end
  local found = file.found
  if not found or found[1] ~= old or found[2] ~= new then
    found = { old, new, vim.text.diff(old, new, { result_type = 'indices', algorithm = 'histogram' }) }
    file.found = found
  end
  return unpack(found)
end

-- The file of the review that a window shows, which one it is, and whether it shows the old text. The side is `old` or
-- `new`, or none for the file itself.
local function shown_in(win)
  local review = kept.reviews[vim.w[win].kea_pane]
  -- A text of the file has its place too, such as after a jump back to it.
  local path = review and (vim.b[api.nvim_win_get_buf(win)].kea_old or M.name_of(win))
  for at, file in ipairs(review and review.files or {}) do
    if file.path == path then
      local side = vim.b[api.nvim_win_get_buf(win)].kea_side
      return file, at, side == 'old', side
    end
  end
end

-- The colours of code in a line of the other text, from 1: marks with the bytes from and to, and the look. For many lines
-- at once, because each question reads the text again, and kept, because each change draws all again.
local LINES = 100
-- For one text, in nanoseconds. After that, or when Neovim finds it too long, the lines have no colours of code.
local BUDGET = 150e6
local function colours_at(file, text, is_old, line)
  file.looks = file.looks or {}
  local looks = file.looks[is_old]
  if not looks or looks.text ~= text then
    looks = { text = text, spent = 0 }
    file.looks[is_old] = looks
  end
  local nth = math.floor((line - 1) / LINES)
  if not looks[nth] then
    looks[nth] = {}
    local begins = vim.uv.hrtime()
    local found = looks.spent < BUDGET and M.colours(file.path, text, nth * LINES, LINES) or vim.NIL
    for _, mark in ipairs(found ~= vim.NIL and found[2] or {}) do
      looks[nth][mark[1]] = looks[nth][mark[1]] or {}
      table.insert(looks[nth][mark[1]], { mark[2], mark[3], found[1][mark[4] + 1][1] })
    end
    looks.spent = found == vim.NIL and BUDGET or looks.spent + vim.uv.hrtime() - begins
  end
  return looks[nth][(line - 1) % LINES]
end

-- One line of another text, to be drawn between the lines of a buffer.
local function drawn(line, colours, behind)
  local looks, chunks, from = {}, {}, 1
  for _, mark in ipairs(colours or {}) do
    for byte = mark[1] + 1, mark[2] do
      looks[byte] = mark[3]
    end
  end
  for byte = 1, #line do
    if byte == #line or looks[byte + 1] ~= looks[byte] then
      table.insert(chunks, { line:sub(from, byte), looks[byte] and { behind, looks[byte] } or behind })
      from = byte + 1
    end
  end
  -- Neovim 0.12 colours only the text of such a line.
  table.insert(chunks, { (' '):rep(vim.o.columns), behind })
  return chunks
end

local function draw(win)
  local buf, file, _, is_old = api.nvim_win_get_buf(win), shown_in(win)
  api.nvim_buf_clear_namespace(buf, marks, 0, -1)
  if not file then
    return
  end
  local old, new, hunks = changes(file)
  local own, other, text = 'KeaAdded', 'KeaRemoved', old
  if is_old then
    own, other, text = other, own, new
  end
  local lines, last = lines_of(text), api.nvim_buf_line_count(buf)
  for _, hunk in ipairs(hunks) do
    local there, comes, here, count = unpack(hunk)
    if is_old then
      there, comes, here, count = here, count, there, comes
    end
    for line = here, math.min(here + count - 1, last) do
      api.nvim_buf_set_extmark(buf, marks, line - 1, 0, { line_hl_group = own })
    end
    if comes > 0 then
      local rows = {}
      for line = there, there + comes - 1 do
        table.insert(rows, drawn(lines[line], colours_at(file, text, is_old, line), other))
      end
      -- What is new stands below what is old. Where nothing came, `here` is the line before, or 0.
      local is_below = here > 0 and (is_old or count == 0)
      local line = is_below and here + math.max(count, 1) - 1 or math.max(here, 1)
      local at = { virt_lines = rows, virt_lines_above = not is_below }
      api.nvim_buf_set_extmark(buf, marks, math.min(line, last) - 1, 0, at)
    end
  end
end

-- The line of each change in a window, and how many rows stand above the first line.
local function stops(win)
  local file, _, is_old = shown_in(win)
  local lines, above = {}, 0
  local _, _, hunks = changes(file)
  for _, hunk in ipairs(hunks) do
    local there, comes, here, count = unpack(hunk)
    if is_old then
      there, comes, here, count = here, count, there, comes
    end
    table.insert(lines, math.max(here, 1))
    if here == 0 or here == 1 and count > 0 and not is_old then
      above = comes
    end
  end
  return lines, above
end

local function goes_to(win, line, above)
  api.nvim_win_call(win, function()
    api.nvim_win_set_cursor(win, { math.min(line, api.nvim_buf_line_count(0)), 0 })
    vim.cmd('normal! zvzz^')
    if line == 1 then
      vim.fn.winrestview({ topline = 1, topfill = above })
    end
  end)
end

-- Puts a text of the file into its buffer. It can be another one than before, such as after the person saw the file.
local function fill(buf, file)
  local old, new = changes(file)
  local lines = lines_of(vim.b[buf].kea_side == 'old' and old or new)
  if not vim.deep_equal(lines, api.nvim_buf_get_lines(buf, 0, -1, false)) then
    vim.bo[buf].modifiable = true
    api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modifiable, vim.bo[buf].modified = false, false
  end
  return lines
end

-- A text of the file that is not on the disk, as a buffer that nobody can change. It has the place of its file, so that a
-- comment knows it. `side`: `old`, or the `new` one of a commit.
local function show_side(win, file, side)
  local name = ('kea-%s://%s'):format(side, file.path)
  local buf = vim.fn.bufexists(name) == 1 and vim.fn.bufadd(name)
  if not buf then
    buf = api.nvim_create_buf(false, false)
    api.nvim_buf_set_name(buf, name)
    vim.bo[buf].buftype, vim.bo[buf].swapfile = 'acwrite', false
    vim.bo[buf].modifiable = false
  end
  -- One from the server before can have other names for these.
  vim.b[buf].kea_old, vim.b[buf].kea_side = file.path, side
  local lines = fill(buf, file)
  local kind = vim.filetype.match({ filename = file.path, contents = lines })
  if kind and vim.bo[buf].filetype ~= kind then
    vim.bo[buf].filetype = kind
  end
  api.nvim_win_set_buf(win, buf)
  vim.w[win].kea_file = { file = file.path, buf = buf, name = api.nvim_buf_get_name(buf) }
  M.comments_look(buf)
end

local function show_new(win, file)
  if file.new then
    return show_side(win, file, 'new')
  end
  -- The old text has the name of the file too, so it would count as open already.
  vim.w[win].kea_file = nil
  api.nvim_win_call(win, function()
    M.turn_to(file.path, 1, 1)
  end)
end

-- The keys are there only while the cursor is in a review: the person can have own ones for the same file, also from a
-- plugin that knows only this buffer. `kept.keys`: the buffer that has them now, and its own ones from before. A later
-- server has other functions, so the keys look for them.
local KEYS = {
  [']c'] = { 'Review: next change', 'review_step', 1 },
  ['[c'] = { 'Review: previous change', 'review_step', -1 },
  [']f'] = { 'Review: next file', 'review_file', 1 },
  ['[f'] = { 'Review: previous file', 'review_file', -1 },
  go = { 'Review: old text, or the new one', 'review_turn' },
}
local function own_key(key)
  local has = vim.fn.maparg(key, 'n', false, true)
  return has.buffer == 1 and has or nil
end
local function give_back()
  local was = kept.keys
  kept.keys = nil
  if not was or not api.nvim_buf_is_loaded(was.buf) then
    return
  end
  api.nvim_buf_call(was.buf, function()
    for key, does in pairs(KEYS) do
      local has = own_key(key)
      if has and has.desc == does[1] then
        vim.keymap.del('n', key, { buffer = was.buf })
        if was.own[key] then
          vim.fn.mapset(was.own[key])
        end
      end
    end
  end)
end
local function take_keys()
  local buf = api.nvim_get_current_buf()
  local is_here = shown_in(api.nvim_get_current_win()) ~= nil
  if kept.keys and (kept.keys.buf ~= buf or not is_here) then
    give_back()
  end
  if not is_here then
    return
  end
  kept.keys = kept.keys or { buf = buf, own = {} }
  for key, does in pairs(KEYS) do
    local has = own_key(key)
    -- A plugin can bring its own ones later.
    if not has or has.desc ~= does[1] then
      kept.keys.own[key] = has
      vim.keymap.set('n', key, function()
        _G.kea_editor[does[2]](does[3])
      end, { buffer = buf, nowait = true, desc = does[1] })
    end
  end
end

local function arrive(win)
  take_keys()
  api.nvim_win_call(win, function()
    local view = vim.fn.winsaveview()
    local file, _, _, side = shown_in(win)
    if side then
      fill(api.nvim_win_get_buf(win), file)
    end
    draw(win)
    -- New marks take away what stood above the first line.
    vim.fn.winrestview({ topline = view.topline, topfill = view.topfill })
  end)
end

-- What a window shows of a file is new. The cursor stays, unless the file is gone: then its old text comes. In the review
-- of a commit, the text of that commit comes, such as for a file from the list.
local function again(win)
  local file, _, is_old, side = shown_in(win)
  if file then
    if file.kind == 'deleted' and not is_old then
      show_side(win, file, 'old')
    elseif file.new and not side then
      local line = api.nvim_win_get_cursor(win)[1]
      show_side(win, file, 'new')
      api.nvim_win_set_cursor(win, { math.min(line, api.nvim_buf_line_count(api.nvim_win_get_buf(win))), 0 })
    end
    arrive(win)
    M.tell_soon()
  end
end

-- Shows a file at its first change, or at its last one.
local function show(win, file, at_end)
  if file.kind == 'deleted' then
    show_side(win, file, 'old')
  else
    show_new(win, file)
  end
  arrive(win)
  local lines, above = stops(win)
  goes_to(win, lines[at_end and #lines or 1] or 1, above)
  M.tell_soon()
end

-- The name from the root on.
local function name_in(review, file)
  return file.path:sub(#review.root + 2)
end

-- The files are the quickfix list too, so the list of Kea, `:cnext`, and `:cfdo` work on them.
local WORDS = { open = '', seen = '  Seen', again = '  Changed again' }
local function list(review)
  local items = {}
  for _, file in ipairs(review.files) do
    local _, _, hunks = changes(file)
    local more, less = 0, 0
    for _, hunk in ipairs(hunks) do
      more, less = more + hunk[4], less + hunk[2]
    end
    local counts = file.old and ('+%d −%d'):format(more, less) or 'no text'
    local text = ('%s  %s%s'):format(name_in(review, file), counts, WORDS[state_of(file)])
    table.insert(items, { filename = file.path, lnum = hunks[1] and math.max(hunks[1][3], 1) or 1, text = text })
  end
  local was = review.list and vim.fn.getqflist({ id = review.list, idx = 0, items = 0 }) or {}
  local is_there = was.id ~= nil and was.id == review.list
  -- `:cnext` goes on from the same file, also when others came before it.
  local current = is_there and was.items[was.idx]
  local path, idx = current and api.nvim_buf_get_name(current.bufnr), nil
  for nth, item in ipairs(items) do
    idx = item.filename == path and nth or idx
  end
  local what = { id = is_there and review.list or nil, title = 'Review', items = items, idx = idx }
  vim.fn.setqflist({}, is_there and 'r' or ' ', what)
  review.list = is_there and review.list or vim.fn.getqflist({ id = 0 }).id
end

function M.review_file(by)
  local win = api.nvim_get_current_win()
  local _, at = shown_in(win)
  local files = kept.reviews[vim.w[win].kea_pane].files
  show(win, files[(at - 1 + by) % #files + 1])
end

-- The next change, or the one before. Past the last one of a file, the person saw it, and the next file that they did not
-- see comes.
function M.review_step(by)
  local win = api.nvim_get_current_win()
  local review, file, at = kept.reviews[vim.w[win].kea_pane], shown_in(win)
  local lines, above = stops(win)
  local line = api.nvim_win_get_cursor(win)[1]
  for nth = by > 0 and 1 or #lines, by > 0 and #lines or 1, by do
    if (lines[nth] - line) * by > 0 then
      vim.cmd("normal! m'")
      return goes_to(win, lines[nth], above)
    end
  end
  local files = review.files
  if by < 0 then
    return show(win, files[(at - 2) % #files + 1], true)
  end
  remember(review, file)
  list(review)
  for nth = at, at + #files - 2 do
    local other = files[nth % #files + 1]
    if state_of(other) ~= 'seen' then
      return show(win, other)
    end
  end
  arrive(win)
  M.tell_soon()
  local waits = M.comments_waiting(review.root)
  local text = waits == 0 and 'Nothing is left.' or waits == 1 and '1 comment waits to be sent.'
    or ('%d comments wait to be sent.'):format(waits)
  M.note({ title = #files == 1 and 'You saw the file' or ('You saw all %d files'):format(#files), text = text }, 'kea_review')
end

-- The line of the other text, and whether this one is only here.
local function other_line(hunks, line, is_old)
  local moves = 0
  for _, hunk in ipairs(hunks) do
    local there, comes, here, count = unpack(hunk)
    if is_old then
      there, comes, here, count = here, count, there, comes
    end
    -- Where nothing is, it names the line before.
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

-- The old text of the file, or the new one again, at the same place.
function M.review_turn()
  local win = api.nvim_get_current_win()
  local file, _, is_old = shown_in(win)
  if file.kind ~= 'changed' or not file.old then
    return M.note({ title = 'This file has only one side' }, 'kea_review')
  end
  local _, _, hunks = changes(file)
  local line = other_line(hunks, api.nvim_win_get_cursor(win)[1], is_old)
  if is_old then
    show_new(win, file)
  else
    show_side(win, file, 'old')
  end
  arrive(win)
  local _, above = stops(win)
  goes_to(win, line, above)
  M.tell_soon()
end

-- For a comment on a text that is not on the disk: the file, the lines of the one there now, the words, and their first line
-- in this text when they are only here.
function M.old_place(pane)
  local win = M.shown()[pane]
  if not win then
    return vim.NIL
  end
  local file, _, _, side = shown_in(win)
  if not side then
    return vim.NIL
  end
  local seen = M.see(pane, 4000)
  local first, last = seen[5][1], seen[5][1]
  if type(seen[9]) == 'table' then
    first, last = seen[9][2][1], seen[9][3][1]
    first, last = math.min(first, last), math.max(first, last)
    M.end_selection()
  end
  local lines = api.nvim_buf_get_lines(api.nvim_win_get_buf(win), 0, -1, false)
  local quote, now = table.concat(lines, '\n', first, last), today(file) or ''
  if now == '' then
    return { file.path, first, last, quote, first }
  end
  local hunks = vim.text.diff(plain(table.concat(lines, '\n')), now, { result_type = 'indices', algorithm = 'histogram' })
  local from, to, is_gone = nil, nil, false
  for line = first, last do
    local there, is_only = other_line(hunks, line, true)
    from, to, is_gone = from or there, there, is_gone or is_only
  end
  return { file.path, from, math.max(from, to), quote, is_gone and first or vim.NIL }
end

-- For the header.
function M.review_says(win)
  local file, at, is_old = shown_in(win)
  if not file then
    return vim.NIL
  end
  local review = kept.reviews[vim.w[win].kea_pane]
  local says = { ('%s  %d of %d'):format(name_in(review, file), at, #review.files) }
  table.insert(says, file.kind ~= 'changed' and file.kind or is_old and 'old text' or nil)
  table.insert(says, review.with ~= '' and review.with or nil)
  table.insert(says, state_of(file) == 'seen' and 'seen' or nil)
  return table.concat(says, ', ')
end

-- The review in this pane has these files now: each as its path, its kind, the ID of its old text, and that text. In the
-- review of a commit, the same two of its new one follow. `goes`:
-- whether the first one that the person did not see comes, `now`, `from_elsewhere` (when the pane shows a file that is not
-- in the review), or `never`. `with`: what they are compared with, for the header.
function M.review(pane, root, folder, files, goes, with)
  local win = M.shown()[pane]
  if not win then
    return
  end
  for other in pairs(kept.reviews) do
    kept.reviews[other] = M.shown()[other] and kept.reviews[other]
  end
  local was, before = kept.reviews[pane] or { files = {} }, {}
  for _, file in ipairs(was.files) do
    before[file.path] = file
  end
  local shown, nth = shown_in(win)
  local was_gone = shown and shown.kind == 'deleted'
  local review = { root = root, folder = folder ~= vim.NIL and folder or nil, list = was.list, with = with, files = {} }
  for _, one in ipairs(files) do
    local path, kind, id, text, new_id, new = unpack(one)
    local file = before[path]
    if not file or new or file.new or file.id ~= id or (file.old == nil) ~= (text == vim.NIL) then
      file = { path = path, id = id, old = text ~= vim.NIL and plain(text) or nil }
      file.new = new and { id = new_id, text = plain(new) }
    end
    local buf = kind == 'deleted' and not new and vim.fn.bufexists(path) == 1 and vim.fn.bufadd(path)
    -- Then the text of the person is only here, and it stays in front of them.
    file.kind = buf and M.is_unsaved(buf) and 'changed' or kind
    recall(review, file)
    -- The agent committed a part of what they saw, and the rest is not new.
    local old = before[path]
    if old and old.id ~= id and was.with == with and saw_of(old) == now_of(file) then
      remember(review, file)
    end
    table.insert(review.files, file)
    shown = shown and shown.path ~= path and shown or nil
  end
  -- Nobody takes the file away that the person looks at, also when nothing in it is different any more.
  if shown and goes ~= 'now' then
    table.insert(review.files, math.min(nth, #review.files + 1), shown)
  end
  kept.reviews[pane] = review
  -- The person can have another list now, which stays.
  if goes ~= 'never' or not review.list or vim.fn.getqflist({ id = review.list }).id == review.list then
    list(review)
  end
  local file = shown_in(win)
  if file and goes ~= 'now' then
    -- An agent can take back that it deleted a file.
    if was_gone and file.kind ~= 'deleted' then
      show(win, file)
    end
    again(win)
  end
  if goes == 'never' then
    return
  end
  local first = vim.iter(review.files):find(function(file)
    return state_of(file) ~= 'seen'
  end)
  if goes == 'now' or not file then
    show(win, first or review.files[1])
  end
  if not first then
    M.note({ title = 'Nothing is new since you looked last' }, 'kea_review')
  end
end

-- Also for a file that an agent wrote, which Kea reads again, or that somebody opened from the list.
api.nvim_create_autocmd({ 'BufWinEnter', 'BufReadPost', 'TextChanged', 'InsertLeave' }, {
  group = group,
  callback = function(event)
    if not next(kept.reviews) then
      return
    end
    vim.schedule(function()
      vim.iter(vim.fn.win_findbuf(event.buf)):each(again)
    end)
  end,
})
api.nvim_create_autocmd({ 'WinEnter', 'BufEnter', 'CursorMoved', 'User' }, {
  group = group,
  callback = function()
    if next(kept.reviews) or kept.keys then
      take_keys()
    end
  end,
})
-- After a restart of the server. Before the setup of the person is through, nothing may be said: the server waits for that.
if vim.v.vim_did_enter == 1 then
  M.tell_soon()
end
