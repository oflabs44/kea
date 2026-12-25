-- What the language servers of this Neovim know, for agents. It runs after `editor.lua`, and its functions are in
-- `kea_editor` too.
--
-- Neovim keeps the diagnostics (`vim.diagnostic`). What it does not keep is for which text a server sent them, so
-- this follows each server:
-- - `kept.servers`: by the ID of the client, see `follow`. It outlives the server of Kea, as all in `kea_kept`.
-- - `kept.ended`: by buffer, the names of the servers that ended while they had it.
-- - `kept.disk`: by buffer, what its file was when Neovim read or wrote it last.
--
-- Nothing here waits. The server of Kea asks again until it has an answer, and the person goes on meanwhile.
local M = _G.kea_editor
local kept = _G.kea_kept
local api = vim.api
kept.servers = kept.servers or {}
kept.ended = kept.ended or {}
kept.disk = kept.disk or {}

local PUBLISH = 'textDocument/publishDiagnostics'
local PULL = 'textDocument/diagnostic'
-- How long a server must send nothing before its diagnostics count as all of them. Many send them in parts.
local REST = 300
-- After this time, one that never sent any most likely has none, such as a server that only completes.
local NEVER = 10000
-- The bytes of a text, and of a short one such as a code. A server can send anything.
local LONG, SHORT = 2000, 200
-- Files that are not loaded are read only for the columns in them.
local MOST_FILE = 4194304

-- After its start, a server answers before it read the project.
local STARTS = 1000
-- Neovim 0.14 has other names for them.
local uri_of = vim.uri and vim.uri.from_fname or vim.uri_from_fname
local file_of = vim.uri and vim.uri.to_fname or vim.uri_to_fname

local group = api.nvim_create_augroup('kea_servers', { clear = true })

local function now()
  return vim.uv.hrtime() / 1e6
end

-- By its exact name: `bufnr()` takes a pattern, and a name can have `[`.
local function buf_of(file)
  return vim.fn.bufexists(file) == 1 and vim.fn.bufadd(file) or nil
end

-- A text from outside, cut and never in the middle of a character.
local function short(text, most)
  if type(text) == 'number' then
    text = tostring(text)
  elseif type(text) ~= 'string' or text == '' then
    return vim.NIL
  end
  if #text <= most then
    return text
  end
  return text:sub(1, most + vim.str_utf_start(text, most + 1)) .. '…'
end

-- ---- Following the servers ----

-- Neovim sent the server a new text of `buf`.
local function sent(server, buf, version)
  server.sent[buf] = version
  server.told[buf] = nil
  server.last = buf
  server.at = now()
end

-- A server sent the diagnostics of a file by itself. They count when they can be for the text of now.
function M.published(id, params)
  local server = kept.servers[id]
  if not server then
    return
  end
  local buf = buf_of(file_of(params.uri))
  server.at = now()
  server.ever = true
  if not buf or not server.sent[buf] then
    return
  end
  local version = vim.lsp.util.buf_versions[buf]
  local is_for = type(params.version) ~= 'number' or params.version == version
  if is_for and server.sent[buf] == version then
    server.told[buf] = true
  end
end

-- When Neovim reads a file again, it tells a server that the file closed and opened. Some answer the first with an
-- empty list (vtsls), which looks as if the new text were good. So this makes one change of the text of it.
local function change_not_reopen(client)
  local tell, held = client.notify, {}
  local function close(buf)
    local params = held[buf]
    held[buf] = nil
    if params then
      tell(client, 'textDocument/didClose', params, buf)
    end
  end
  client.notify = function(self, method, params, buf)
    local sync = vim.tbl_get(client.server_capabilities or {}, 'textDocumentSync')
    local change = type(sync) == 'table' and sync.change or sync
    if method == 'textDocument/didClose' and buf and (change == 1 or change == 2) then
      held[buf] = params
      -- The opening comes at once, or not at all.
      vim.schedule(function()
        close(buf)
      end)
      return true
    elseif method == 'textDocument/didOpen' and held[buf] then
      local text = params.textDocument
      if held[buf].textDocument.uri == text.uri then
        held[buf] = nil
        local version = api.nvim_buf_get_changedtick(buf)
        vim.lsp.util.buf_versions[buf] = version
        return tell(self, 'textDocument/didChange', {
          textDocument = { uri = text.uri, version = version },
          contentChanges = { { text = text.text } },
        }, buf)
      end
      close(buf)
    end
    return tell(self, method, params, buf)
  end
end

-- - `sent`: by buffer, the version that Neovim sent last. `told`: whether it sent diagnostics after that.
-- - `last`: the buffer that changed last. `at`: when one of both said something last.
-- - `ever`: it sent diagnostics by itself, for any file. `since`: when this began.
-- - `asked`: by buffer, the last question for diagnostics, see `ask`.
local function follow(client)
  if kept.servers[client.id] then
    return kept.servers[client.id]
  end
  for id in pairs(kept.servers) do
    if not vim.lsp.get_client_by_id(id) then
      kept.servers[id] = nil
    end
  end
  local server = { sent = {}, told = {}, asked = {}, at = now(), ever = false, since = now() }
  kept.servers[client.id] = server
  change_not_reopen(client)
  -- The table can be the one of the setup, which other clients share.
  local own = client.handlers
  client.handlers = setmetatable({
    [PUBLISH] = function(err, params, ctx, config)
      pcall(kea_editor.published, ctx.client_id, params)
      return (own[PUBLISH] or vim.lsp.handlers[PUBLISH])(err, params, ctx, config)
    end,
  }, { __index = own })
  return server
end

api.nvim_create_autocmd('LspAttach', {
  group = group,
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if client then
      follow(client)
      if kept.ended[event.buf] then
        kept.ended[event.buf][client.name] = nil
      end
    end
  end,
})
api.nvim_create_autocmd('LspNotify', {
  group = group,
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    local method, params = event.data.method, event.data.params
    if not client then
      return
    elseif method == 'textDocument/didOpen' or method == 'textDocument/didChange' then
      sent(follow(client), event.buf, params.textDocument.version)
    elseif method == 'textDocument/didSave' then
      follow(client).at = now()
    end
  end,
})
api.nvim_create_autocmd('LspProgress', {
  group = group,
  callback = function(event)
    local server = kept.servers[event.data.client_id]
    if server then
      server.at = now()
    end
  end,
})
api.nvim_create_autocmd('LspDetach', {
  group = group,
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if client and api.nvim_buf_is_loaded(event.buf) then
      kept.ended[event.buf] = kept.ended[event.buf] or {}
      kept.ended[event.buf][client.name] = true
    end
  end,
})

-- ---- The file on the disk ----

local function on_disk(buf)
  local stat = vim.uv.fs_stat(api.nvim_buf_get_name(buf))
  return stat and ('%d.%d %d'):format(stat.mtime.sec, stat.mtime.nsec, stat.size)
end

api.nvim_create_autocmd({ 'BufReadPost', 'BufWritePost' }, {
  group = group,
  callback = function(event)
    if vim.bo[event.buf].buftype == '' and not vim.bo[event.buf].modified then
      kept.disk[event.buf] = on_disk(event.buf)
    end
  end,
})
-- Neovim read a file again that somebody else changed. Then it tells the servers of a new text and of no save, and
-- one that looks at a save, such as `cargo check` of rust-analyzer, would keep what it said of the old text.
api.nvim_create_autocmd('FileChangedShellPost', {
  group = group,
  callback = function(event)
    local buf = event.buf
    if not api.nvim_buf_is_loaded(buf) or vim.bo[buf].modified then
      return
    end
    for _, client in ipairs(vim.lsp.get_clients({ bufnr = buf })) do
      local save = vim.tbl_get(client.server_capabilities, 'textDocumentSync', 'save')
      if save then
        local text = type(save) == 'table'
          and save.includeText
          and table.concat(api.nvim_buf_get_lines(buf, 0, -1, false), '\n') .. '\n'
        local uri = uri_of(api.nvim_buf_get_name(buf))
        client:notify('textDocument/didSave', { textDocument = { uri = uri }, text = text or nil }, buf)
      end
    end
  end,
})
api.nvim_create_autocmd({ 'BufUnload', 'BufWipeout' }, {
  group = group,
  callback = function(event)
    kept.disk[event.buf], kept.ended[event.buf] = nil, nil
    for _, server in pairs(kept.servers) do
      server.sent[event.buf], server.told[event.buf], server.asked[event.buf] = nil, nil, nil
    end
  end,
})

-- Reads a file again that somebody changed, when that loses nothing. Neovim does it, with all that belongs to it
-- (undo, marks, the servers). Gives how the text stands to the disk: `same`, `newer` (the disk has another text, and
-- this one is not saved), or `gone`.
local function read_again(buf)
  local was, is = kept.disk[buf], on_disk(buf)
  if not was or was == is then
    return 'same'
  elseif not is then
    return 'gone'
  elseif vim.bo[buf].modified then
    return 'newer'
  end
  local views = {}
  for _, win in ipairs(vim.fn.win_findbuf(buf)) do
    views[win] = api.nvim_win_call(win, vim.fn.winsaveview)
  end
  local paused = M.paused_places(buf)
  -- Without it, Neovim would ask the person.
  local autoread = vim.bo[buf].autoread
  vim.bo[buf].autoread = true
  pcall(vim.cmd, 'silent! checktime ' .. buf)
  if kept.disk[buf] ~= is then
    -- Neovim asked the person before, and they kept the text that they had then.
    pcall(api.nvim_buf_call, buf, function()
      vim.cmd('silent! edit')
    end)
  end
  if autoread ~= vim.bo[buf].autoread then
    vim.bo[buf].autoread = autoread
  end
  for win, view in pairs(views) do
    pcall(api.nvim_win_call, win, function()
      vim.fn.winrestview(view)
    end)
  end
  M.put_places(buf, paused)
  -- Neovim tells of the new text only when this is over.
  for _, server in pairs(kept.servers) do
    server.told[buf] = nil
  end
  return kept.disk[buf] == is and 'same' or 'newer'
end

-- ---- Diagnostics ----

-- The codes of an error that only means "ask again".
local AGAIN = { [-32801] = true, [-32802] = true, [-32800] = true }

-- Whether what a server says now can be of a project that it did not read yet.
local function is_busy(client, server)
  return next(client.progress.pending or {}) ~= nil or now() - server.since < STARTS
end

-- Whether Neovim took a request back. Then no answer comes, and nobody says so.
local function is_dropped(client, asked)
  return vim.iter(asked.requests):any(function(id)
    local request = client.requests[id]
    return not request or request.type == 'cancel'
  end)
end

-- Asks a server for the diagnostics of a buffer, once for each `question` of the server of Kea and each version.
-- `state` goes from `asked` to `answered`, `early` (the server was busy, so it is asked again), or `failed`.
local function ask(client, server, buf, question)
  local version = api.nvim_buf_get_changedtick(buf)
  local asked = server.asked[buf]
  if
    asked
    and asked.question >= question
    and asked.version == version
    and not (asked.state == 'early' and not is_busy(client, server))
    and not (asked.state == 'asked' and is_dropped(client, asked))
  then
    return asked.state
  end
  -- A server can have several kinds, each with its own list.
  local kinds = {}
  client:_provider_foreach(PULL, function(kind)
    table.insert(kinds, kind)
  end)
  asked = { question = question, version = version, state = 'asked', left = #kinds, requests = {} }
  server.asked[buf] = asked
  local show = client.handlers[PULL] or vim.lsp.handlers[PULL]
  local function answer(err, result, ctx)
    if server.asked[buf] ~= asked then
      return
    elseif err and AGAIN[err.code] then
      server.asked[buf] = nil
      return
    end
    -- Neovim keeps and shows them, as if it had asked itself.
    if err or type(result) ~= 'table' or not pcall(show, err, result, ctx) then
      asked.state = 'failed'
    end
    asked.left = asked.left - 1
    if asked.left == 0 and asked.state == 'asked' then
      asked.state = is_busy(client, server) and 'early' or 'answered'
    end
  end
  for _, kind in ipairs(kinds) do
    local params = {
      identifier = kind.identifier,
      textDocument = { uri = uri_of(api.nvim_buf_get_name(buf)) },
    }
    local is_sent, id = client:request(PULL, params, answer, buf)
    if not is_sent then
      asked.state = 'failed'
    elseif asked.left > 0 then
      table.insert(asked.requests, id)
    end
  end
  return asked.state
end

-- What the diagnostics of one server are worth for the text of now. `fresh` and `settled` are good, and `starting`,
-- `working`, and `silent` can still change. The rest stays: `failed`, `never_sent`.
local function word_of(client, buf, question)
  if not client.initialized then
    return 'starting'
  end
  local server = follow(client)
  local works = next(client.progress.pending or {}) ~= nil
  local rests = not works and now() - server.at >= REST
  if client:supports_method(PULL, buf) then
    local state = ask(client, server, buf, question)
    if state == 'failed' then
      return 'failed'
    elseif state == 'asked' then
      return works and 'working' or 'silent'
    elseif state == 'early' then
      return 'working'
    elseif not server.ever then
      return 'fresh'
    end
    -- It also sends some by itself, and nobody knows if these are for this text.
    return rests and 'settled' or 'working'
  end
  local version = vim.lsp.util.buf_versions[buf]
  local last = server.last
  local is_told = server.told[buf]
    and server.sent[buf] == version
    -- A change in another file can change this one too. The server got to it when it sent something for that one.
    and (last == buf or not last or not client.attached_buffers[last] or server.told[last])
  if is_told then
    return rests and 'settled' or 'working'
  elseif works then
    return 'working'
  elseif not server.ever and now() - server.since >= NEVER then
    return 'never_sent'
  end
  return 'silent'
end

local waits = { starting = true, working = true, silent = true }

local function is_file(buf)
  return vim.bo[buf].buftype == '' and api.nvim_buf_get_name(buf) ~= ''
end

-- Whether a buffer has one of these names.
local function has_name(buf, names)
  local file = api.nvim_buf_get_name(buf)
  return vim.list_contains(names, file) or vim.list_contains(names, vim.uv.fs_realpath(file))
end

-- Gives a line of a file, as the editor has it, or else the disk.
local function lines_of_files()
  local read = {}
  return function(file, line)
    local buf = buf_of(file)
    if buf and api.nvim_buf_is_loaded(buf) then
      return api.nvim_buf_get_lines(buf, line - 1, line, false)[1] or ''
    end
    if not read[file] then
      local stat = vim.uv.fs_stat(file)
      local can = stat and stat.type == 'file' and stat.size <= MOST_FILE
      local ok, lines = pcall(vim.fn.readfile, can and file or '')
      read[file] = ok and lines or {}
    end
    return read[file][line] or ''
  end
end

local function spot_in(text, line, byte)
  -- Without the line, such as of a file that is gone, the bytes are all that is known.
  if text == '' then
    return { line, byte, byte }
  end
  byte = math.min(byte, #text + 1)
  return { line, vim.str_utfindex(text, 'utf-32', byte - 1, false) + 1, byte }
end

-- The diagnostics of these buffers, the most severe first, and how many there are.
local function list(bufs, most)
  local found = {}
  for buf, name in pairs(bufs) do
    for _, one in ipairs(vim.diagnostic.get(buf)) do
      table.insert(found, { name = name, one = one })
    end
  end
  table.sort(found, function(a, b)
    if a.one.severity ~= b.one.severity then
      return a.one.severity < b.one.severity
    elseif a.name ~= b.name then
      return a.name < b.name
    elseif a.one.lnum ~= b.one.lnum then
      return a.one.lnum < b.one.lnum
    end
    return a.one.col < b.one.col
  end)
  local line_of, rows = lines_of_files(), {}
  for i = 1, math.min(#found, most) do
    local name, one = found[i].name, found[i].one
    local line, last = one.lnum + 1, (one.end_lnum or one.lnum) + 1
    rows[i] = {
      name,
      spot_in(line_of(name, line), line, one.col + 1),
      spot_in(line_of(name, last), last, (one.end_col or one.col) + 1),
      one.severity,
      short(one.message, LONG),
      short(one.source, SHORT),
      short(one.code, SHORT),
    }
  end
  return rows, #found
end

-- What the servers know of the files with these names, or of all. `question` is a number that grows with each
-- question of an agent, and stays the same while that one waits. Gives whether an answer can still change, the
-- files, the diagnostics, and how many there are. While something can change, the list is empty, but for the `last`
-- time.
function M.diagnose(question, names, most, last)
  local files, bufs, can_change = {}, {}, false
  -- All of them before the first question: a change in one file can be an error in another one.
  local disks = {}
  for _, buf in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_loaded(buf) and is_file(buf) then
      disks[buf] = read_again(buf)
    end
  end
  for _, buf in ipairs(api.nvim_list_bufs()) do
    if is_file(buf) and (names == vim.NIL or has_name(buf, names)) then
      local file = api.nvim_buf_get_name(buf)
      if disks[buf] then
        local servers = {}
        for _, client in ipairs(vim.lsp.get_clients({ bufnr = buf, _uninitialized = true })) do
          local word = word_of(client, buf, question)
          can_change = can_change or waits[word] == true
          table.insert(servers, { short(client.name, SHORT), word })
        end
        for name in pairs(kept.ended[buf] or {}) do
          table.insert(servers, { short(name, SHORT), 'ended' })
        end
        table.insert(files, { file, true, M.is_unsaved(buf), disks[buf], servers })
        bufs[buf] = file
      elseif next(vim.diagnostic.count(buf)) then
        -- A server told of it by itself.
        table.insert(files, { file, false, false, 'same', {} })
        bufs[buf] = file
      end
    end
  end
  if can_change and not last then
    return { true, {}, {}, 0 }
  end
  local rows, all = list(bufs, most)
  return { can_change, files, rows, all }
end

-- ---- Places: definition, references, symbols ----

local methods = {
  definition = 'textDocument/definition',
  references = 'textDocument/references',
  symbols = 'textDocument/documentSymbol',
}

-- What each question waits for, by its number.
local questions = {}

local function begin(kind, buf, line, column)
  local asked = { at = now(), version = api.nvim_buf_get_changedtick(buf), servers = {} }
  local method = methods[kind]
  local params = { textDocument = { uri = uri_of(api.nvim_buf_get_name(buf)) } }
  local text, byte
  if kind ~= 'symbols' then
    text = api.nvim_buf_get_lines(buf, line - 1, line, false)[1]
    if not text then
      error(('the text has only %d lines'):format(api.nvim_buf_line_count(buf)), 0)
    elseif column > vim.str_utfindex(text, 'utf-32') + 1 then
      error(('line %d has only %d characters'):format(line, vim.str_utfindex(text, 'utf-32')), 0)
    end
    byte = vim.str_byteindex(text, 'utf-32', column - 1, false)
  end
  if kind == 'references' then
    params.context = { includeDeclaration = true }
  end
  for _, client in ipairs(vim.lsp.get_clients({ bufnr = buf, _uninitialized = true })) do
    local server = { id = client.id, name = client.name, encoding = client.offset_encoding, state = 'silent' }
    table.insert(asked.servers, server)
    if not client.initialized then
      server.state = 'starting'
    elseif not client:supports_method(method, buf) then
      server.state = 'cannot'
    else
      local own = vim.deepcopy(params)
      if text then
        own.position = { line = line - 1, character = vim.str_utfindex(text, client.offset_encoding, byte, false) }
      end
      local is_sent = client:request(method, own, function(err, result)
        if err and AGAIN[err.code] then
          asked.version = nil
          return
        end
        server.state = err and 'failed' or 'answered'
        server.result = type(result) == 'table' and result or {}
      end, buf)
      if not is_sent then
        server.state = 'failed'
      end
    end
  end
  return asked
end

-- The rows of an answer: the file, both ends, and the text of the line, or of a symbol its name, kind, and what it
-- is in.
local function rows_of(server, kind, file, line_of, rows, most)
  local count = 0
  local function add(name, range, symbol, within)
    count = count + 1
    if #rows >= most then
      return
    end
    local function at(place)
      local text = line_of(name, place.line + 1)
      return spot_in(text, place.line + 1, vim.str_byteindex(text, server.encoding, place.character, false) + 1)
    end
    table.insert(rows, {
      name,
      at(range.start),
      at(range['end']),
      symbol and vim.NIL or short(vim.trim(line_of(name, range.start.line + 1)), SHORT),
      symbol and short(symbol.name, SHORT) or vim.NIL,
      symbol and short(vim.lsp.protocol.SymbolKind[symbol.kind], SHORT) or vim.NIL,
      short(within, SHORT),
    })
  end
  local function walk(symbols, within)
    for _, symbol in ipairs(symbols) do
      if symbol.location then
        add(file_of(symbol.location.uri), symbol.location.range, symbol, symbol.containerName)
      else
        add(file, symbol.selectionRange, symbol, within)
        if type(symbol.children) == 'table' then
          walk(symbol.children, symbol.name)
        end
      end
    end
  end
  local result = server.result
  if kind == 'symbols' then
    walk(result)
  else
    -- One place, or a list of them.
    for _, place in ipairs((result.uri or result.targetUri) and { result } or result) do
      add(file_of(place.uri or place.targetUri), place.range or place.targetSelectionRange)
    end
  end
  return count
end

-- As `diagnose`, for one file: gives whether an answer can still come, the servers with their state, the rows, how
-- many there are, and how the text stands to the disk. nil: the file is not loaded here.
function M.places(question, kind, names, line, column, most, last)
  local buf = vim.iter(api.nvim_list_bufs()):find(function(buf)
    return api.nvim_buf_is_loaded(buf) and is_file(buf) and has_name(buf, names)
  end)
  if not buf then
    return vim.NIL
  end
  for id, old in pairs(questions) do
    -- Nobody asks again for one whose agent has ended.
    if now() - old.at > 600000 then
      questions[id] = nil
    end
  end
  local disk = read_again(buf)
  local asked = questions[question]
  local is_old = asked and asked.version ~= api.nvim_buf_get_changedtick(buf)
  for _, server in ipairs(asked and asked.servers or {}) do
    local client = vim.lsp.get_client_by_id(server.id)
    if not client then
      server.state = server.state == 'answered' and 'answered' or 'ended'
    elseif server.state == 'starting' and client.initialized then
      is_old = true
    end
  end
  if not asked or is_old then
    asked = begin(kind, buf, line, column)
    questions[question] = asked
  end
  local can_change = vim.iter(asked.servers):any(function(server)
    return waits[server.state] == true
  end)
  if can_change and not last then
    return { true, {}, {}, 0, disk }
  end
  questions[question] = nil
  local servers, rows, all, line_of = {}, {}, 0, lines_of_files()
  for _, server in ipairs(asked.servers) do
    if server.state == 'answered' then
      local ok, count = pcall(rows_of, server, kind, api.nvim_buf_get_name(buf), line_of, rows, most)
      all = all + (ok and count or 0)
      server.state = ok and 'answered' or 'failed'
    end
    table.insert(servers, { short(server.name, SHORT), server.state })
  end
  return { can_change, servers, rows, all, disk }
end
