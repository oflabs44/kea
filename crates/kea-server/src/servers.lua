-- What the language servers of this Neovim know, for agents. It runs after `editor.lua`, and its functions are in
-- `kea_editor` too.
--
-- Neovim keeps the diagnostics (`vim.diagnostic`). What it does not keep is for which text a server sent them, so
-- this follows each server:
-- - `kept.servers`: by the ID of the client, see `follow`. It outlives the server of Kea, as all in `kea_kept`.
-- - `kept.ended`: by buffer, the names of the servers that ended while they had it.
-- - `kept.disk`: by buffer, what its file was when Neovim read or wrote it last.
-- - `kept.cut`: by buffer, where its windows were (`wanted`) when its text became too short for that, and where their
--   cursors went (`cursors`).
-- - `kept.named`: the files that an agent asked about, see `tell`.
-- - `kept.failed`: by name, `ran` for a server that had a file, and `told` when the person knows that it ended.
-- - `kept.quit`: by name, how it ended (`how`) and the words of its program (`details`).
--
-- Nothing here waits. The server of Kea asks again until it has an answer, and the person goes on meanwhile.
local M = _G.kea_editor
local kept = _G.kea_kept
local api = vim.api
kept.servers = kept.servers or {}
kept.ended = kept.ended or {}
kept.disk = kept.disk or {}
kept.cut = kept.cut or {}
kept.named = kept.named or {}
kept.failed = kept.failed or {}
kept.quit = kept.quit or {}

local PUBLISH = 'textDocument/publishDiagnostics'
local PULL = 'textDocument/diagnostic'
local WATCHED = 'workspace/didChangeWatchedFiles'
-- How long a server must send nothing before its diagnostics count as all of them. Many send them in parts:
-- lua-language-server says only after half a second that it still works.
local REST = 700
-- How long nobody changed a text before a server is asked with one of `COMMANDS`. It does nothing else meanwhile.
local QUIET = 300
-- After this time, one that never sent any most likely has none, such as a server that only completes.
local NEVER = 10000
-- The bytes of a text, and of a short one such as a code. A server can send anything.
local LONG, SHORT = 2000, 200
-- A message of a compiler can be longer, as long as all of a list together have room in one answer.
local LONGEST, ROOM = 32768, 1048576
-- The most files in `kept.named`. All of them are looked at for each question.
local MOST_NAMED = 1000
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

-- Neovim sent the server a new text of a file, or told it of one on the disk. A change there can be an error in any
-- other file, so what it told of those is old too. gopls sends the ones of another package a second later.
local function has_change(server)
  server.told = {}
  server.changes = server.changes + 1
  server.changed = now()
  server.at = now()
end

local function sent(server, buf, version, is_change)
  server.sent[buf] = version
  server.told[buf] = nil
  server.at = now()
  if is_change then
    has_change(server)
  end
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
-- - `changes`: how many changes of a text it got, and `changed`: when the last. `at`: when one of both said
--   something last.
-- - `ever`: it sent diagnostics by itself, for any file. `since`: when this began.
-- - `asked`: by buffer, the last question for diagnostics, see `ask`.
-- - `files`: by name, what a file of `kept.named` was when the server heard of it last. `began`: the time of day of
--   `since`.
local function follow(client)
  if kept.servers[client.id] then
    return kept.servers[client.id]
  end
  for id in pairs(kept.servers) do
    if not vim.lsp.get_client_by_id(id) then
      kept.servers[id] = nil
    end
  end
  local server = { sent = {}, told = {}, asked = {}, changes = 0, changed = 0, at = now(), ever = false, since = now() }
  server.files, server.began = {}, os.time()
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
      kept.failed[client.name] = 'ran'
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
      sent(follow(client), event.buf, params.textDocument.version, method == 'textDocument/didChange')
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

-- ---- A server that ends by itself ----

-- What the program `name` wrote to its error output a moment ago: its first line. Neovim has that only in its log.
local function first_words(name, log)
  local file = io.open(log, 'r')
  if not file then
    return nil
  end
  file:seek('set', math.max(0, file:seek('end') - 16384))
  local rows = file:read('a')
  file:close()
  local since = os.date('%Y-%m-%d %H:%M:%S', os.time() - 10)
  local wrote = '\t"' .. vim.pesc(name) .. '"\t"stderr"\t(["\'])(.*)%1$'
  for row in vim.gsplit(rows, '\n', { plain = true }) do
    local at = row:match('^%[ERROR%]%[(.-)%]')
    local _, words = row:match(wrote)
    if words and at and at >= since then
      words = words:gsub('\\27%[[%d;]*m', ''):gsub('^[\\nrt%s]+', ''):match('^(.-)\\n') or words
      return short(vim.trim((words:gsub('\\(["\'\\])', '%1'))), SHORT)
    end
  end
end

-- The login shell was too slow when this Neovim began. Each of `news` is a name, the value that Neovim got, and the right
-- one. What the setup or the person changed since stays, and in the PATH only Kea's part changes.
function M.environment_there(news)
  for _, one in ipairs(news) do
    local name, old, new = one[1], one[2] ~= vim.NIL and one[2] or nil, one[3]
    local now = vim.env[name]
    if name:find('^XDG_%u+_HOME$') then
      -- Neovim has its files there already, and must not look for them in another place in the middle.
    elseif now == old then
      vim.env[name] = new
    elseif name == 'PATH' and now and old and not now:find(new, 1, true) then
      local from, to = now:find(old, 1, true)
      if from then
        vim.env.PATH = now:sub(1, from - 1) .. new .. now:sub(to + 1)
      end
    end
  end
  M.tools_there()
  -- As `vim.lsp.enable()` does it for the files that are open. One that runs already goes on.
  pcall(vim.cmd, 'silent! doautoall nvim.lsp.enable FileType')
end

-- For `K` on a word that has no manual page: also why no language server knows it.
local function nothing_known()
  local language = M.language(vim.bo.filetype)
  local says = { title = 'Nothing is known about this word' }
  for _, config in ipairs(vim.lsp.get_configs({ enabled = true, filetype = vim.bo.filetype })) do
    local program = type(config.cmd) == 'table' and config.cmd[1]
    if kept.failed[config.name] == 'told' then
      local why = kept.quit[config.name]
      says.text, says.details = ('The %s helper %s.'):format(language, why.how), why.details
    elseif program and vim.fn.executable(program) == 0 then
      says.text = ('The %s helper does not start.'):format(language)
      says.details = ('%s: %s is not on the PATH of your login shell.'):format(config.name, program)
    end
  end
  return says
end

-- Only Neovim's own drops the title that a plugin gives.
local function drops_title(tells)
  return vim.startswith(debug.getinfo(tells, 'S').source, 'vim/')
end

-- Neovim says it at each file, with a code and the path of its log. Once is enough, until the server runs again.
-- This can run again, and a plugin can have put its own there meanwhile.
if vim.notify ~= kept.tells then
  kept.notify = vim.notify
end
kept.tells = function(text, level, more)
  local name, log = tostring(text):match('^Client (.-) quit with exit code .* Check log for errors: (.*)$')
  if M.pressed() == 'K' and tostring(text):find('^man%.lua: no manual entry') then
    return M.note(nothing_known())
  elseif not name and type(more) == 'table' and type(more.title) == 'string' and drops_title(kept.notify) then
    local levels = { [vim.log.levels.WARN] = 'warning', [vim.log.levels.ERROR] = 'error' }
    return M.note({ title = more.title, text = tostring(text), level = levels[level] })
  elseif not name then
    return kept.notify(text, level, more)
  elseif kept.failed[name] == 'told' then
    return
  end
  local how = kept.failed[name] == 'ran' and 'stopped' or 'does not start'
  kept.failed[name] = 'told'
  local config = vim.lsp.config[name] or {}
  local cmd = config.cmd
  local why = type(cmd) == 'table' and first_words(cmd[1], log)
  local language = config.filetypes and M.language(config.filetypes[1]) or name
  local details = type(why) == 'string' and why .. '\n' .. text or text
  kept.quit[name] = { how = how, details = details }
  return M.note({ title = ('The %s helper %s'):format(language, how), details = details, level = 'warning' })
end
vim.notify = kept.tells

-- ---- The file on the disk ----

-- What the file is now, to see whether it changed.
local function on_disk(file)
  local stat = vim.uv.fs_stat(file)
  return stat and ('%d.%d %d'):format(stat.mtime.sec, stat.mtime.nsec, stat.size)
end
function M.on_disk(buf)
  return on_disk(api.nvim_buf_get_name(buf))
end

api.nvim_create_autocmd({ 'BufReadPost', 'BufWritePost' }, {
  group = group,
  callback = function(event)
    if vim.bo[event.buf].buftype == '' and not vim.bo[event.buf].modified then
      kept.disk[event.buf] = M.on_disk(event.buf)
    end
  end,
})
-- Neovim read a file again that somebody else changed. Then it tells the servers of a new text and of no save, and
-- one that looks at a save, such as `cargo check` of rust-analyzer, would keep what it said of the old text.
local function tell_saved(buf)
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
end
api.nvim_create_autocmd('FileChangedShellPost', {
  group = group,
  callback = function(event)
    tell_saved(event.buf)
  end,
})
api.nvim_create_autocmd({ 'BufUnload', 'BufWipeout' }, {
  group = group,
  callback = function(event)
    kept.disk[event.buf], kept.ended[event.buf], kept.cut[event.buf] = nil, nil, nil
    for _, server in pairs(kept.servers) do
      server.sent[event.buf], server.told[event.buf], server.asked[event.buf] = nil, nil, nil
    end
  end,
})

-- Whether Neovim asks something in the middle of a command, such as `:s///c`. That goes on with the text that it began
-- with, and would write an old line into a new text.
local function is_asking()
  return vim.fn.mode(1):find('^r') ~= nil or vim.list_contains({ '@', '-' }, vim.fn.getcmdtype())
end

-- Whether Neovim can read it now. If not, to read it again would empty the text.
function M.can_read(buf)
  return vim.uv.fs_access(api.nvim_buf_get_name(buf), 'R') == true
end

-- Takes the file in the place of the text, also when that is not saved. An undo brings the text back.
function M.read_over(buf)
  pcall(api.nvim_buf_call, buf, function()
    vim.cmd('silent! edit!')
  end)
  tell_saved(buf)
end

-- Where the windows of a buffer are.
local function places_in(buf)
  local views = {}
  for _, win in ipairs(vim.fn.win_findbuf(buf)) do
    views[win] = api.nvim_win_call(win, vim.fn.winsaveview)
  end
  return { views = views, paused = M.paused_places(buf) }
end

-- Without the rows in view, which Neovim can still change when it draws.
local function cursors_of(places)
  local at = vim.tbl_map(function(view)
    return { view.lnum, view.col }
  end, places.views)
  return { at, places.paused }
end

-- Puts them back after the file was read again. Whoever writes a file empties it first, and Neovim can read it before
-- all of it is there. So a place that the text is too short for is kept for the next time, until somebody moves.
local function put_back(buf, wanted)
  local lines, is_cut = api.nvim_buf_line_count(buf), false
  for win, view in pairs(wanted.views) do
    is_cut = is_cut or view.lnum > lines
    pcall(api.nvim_win_call, win, function()
      vim.fn.winrestview(view)
    end)
  end
  M.put_places(buf, wanted.paused)
  kept.cut[buf] = is_cut and { wanted = wanted, cursors = cursors_of(places_in(buf)) } or nil
end

-- Reads a file again that somebody changed, when that loses nothing. This is the only place that does it: for the
-- questions of agents, and as soon as the file changes (`editor.lua`). Neovim does it, with all that belongs to it
-- (undo, marks, the servers). Gives how the text stands to the disk: `same`, `newer` (the disk has another text, and
-- this one is not saved), or `gone`.
function M.read_again(buf)
  local was, is = kept.disk[buf], M.on_disk(buf)
  if not was or was == is then
    return 'same'
  elseif not is then
    return 'gone'
  elseif vim.bo[buf].modified or not M.can_read(buf) or is_asking() then
    return 'newer'
  end
  local places, cut = places_in(buf), kept.cut[buf]
  if cut and vim.deep_equal(cursors_of(places), cut.cursors) then
    places = cut.wanted
  end
  -- Without it, Neovim would ask the person.
  local autoread = vim.bo[buf].autoread
  vim.bo[buf].autoread = true
  pcall(vim.cmd, 'silent! checktime ' .. buf)
  if kept.disk[buf] ~= is then
    -- Neovim asked the person before, and they kept the text that they had then.
    M.read_over(buf)
  end
  if autoread ~= vim.bo[buf].autoread then
    vim.bo[buf].autoread = autoread
  end
  put_back(buf, places)
  if kept.disk[buf] ~= is then
    return 'newer'
  end
  -- Neovim tells of the new text only when this is over.
  for _, server in pairs(kept.servers) do
    if server.sent[buf] then
      sent(server, buf, 0, true)
    end
  end
  return 'same'
end

-- ---- Changed files that this Neovim does not have open ----

-- What happened to a file, as the protocol numbers it.
local CREATED, CHANGED, DELETED = 1, 2, 3

local function is_match(pattern, name)
  local ok, glob = pcall(vim.glob.to_lpeg, pattern)
  return ok and name ~= nil and glob:match(name) ~= nil
end

-- Whether a server wants to hear this of a file. Neovim keeps what a server registered for, also on Linux, where it
-- watches nothing and says so, and most servers then register nothing. Those hear of the files of their own kind in
-- their folders.
local function wants(client, file, what)
  local folders = vim.tbl_map(function(folder)
    return file_of(folder.uri)
  end, client.workspace_folders or {})
  local registered = client.registrations[WATCHED] or {}
  if #registered == 0 then
    local kinds = client.config.filetypes
    return (not kinds or vim.list_contains(kinds, vim.filetype.match({ filename = file })))
      and vim.iter(folders):any(function(folder)
        return vim.fs.relpath(folder, file) ~= nil
      end)
  end
  return vim.iter(registered):any(function(one)
    return vim.iter(one.registerOptions.watchers):any(function(watcher)
      local pattern = watcher.globPattern
      if bit.band(watcher.kind or 7, bit.lshift(1, what - 1)) == 0 then
        return false
      elseif type(pattern) == 'table' then
        local base = type(pattern.baseUri) == 'table' and pattern.baseUri.uri or pattern.baseUri
        return is_match(pattern.pattern, vim.fs.relpath(file_of(base), file))
      end
      return is_match(pattern, file)
        or vim.iter(folders):any(function(folder)
          return is_match(pattern, vim.fs.relpath(folder, file))
        end)
    end)
  end)
end

-- Tells the servers of each file that an agent asked about, now or before, and that changed since they heard of it.
-- On Linux, Neovim tells them only of files that it has open, and gopls and lua_ls do not look at the disk
-- themselves. One that is asked about for the first time counts as changed when that was after the server began.
local function tell(names)
  if names ~= vim.NIL then
    if vim.tbl_count(kept.named) >= MOST_NAMED then
      kept.named = {}
    end
    for _, name in ipairs(names) do
      kept.named[name] = true
    end
  end
  for file in pairs(kept.named) do
    local is, stat, buf = on_disk(file) or 'gone', vim.uv.fs_stat(file), buf_of(file)
    for _, client in ipairs(vim.lsp.get_clients()) do
      local server = follow(client)
      server.files = server.files or {}
      local was = server.files[file]
      server.files[file] = is
      local since = (server.began or 0) - 10
      local is_new = was ~= is and (was or not stat or stat.ctime.sec >= since)
      -- One that has the file open hears of its text.
      if is_new and not (buf and client.attached_buffers[buf]) then
        local is_created = was == 'gone' or not was and stat and stat.birthtime.sec >= since
        local what = not stat and DELETED or is_created and CREATED or CHANGED
        local ok, wanted = pcall(wants, client, file, what)
        if ok and wanted then
          client:notify(WATCHED, { changes = { { uri = uri_of(file), type = what } } })
          has_change(server)
        end
      end
    end
  end
end

-- Whether a server can still send something of a file that is not open: one that heard of it a moment ago.
local function is_awaited(file)
  return vim.iter(vim.lsp.get_clients()):any(function(client)
    local server = follow(client)
    local rests = not next(client.progress.pending or {}) and now() - server.at >= REST
    return not rests and wants(client, file, CHANGED)
  end)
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

-- Servers that only send by themselves, and still have a command to ask them. vtsls sends nothing when a clean file
-- stays clean, and the errors of types long after those of the syntax. By the name of the command:
-- - `questions`: the arguments of each request for a file.
-- - `word`: what an answer is worth. gopls hears of a changed file that is not open only when an agent asked about
--   it, see `tell`. tsserver watches the disk itself.
-- - `is_sent`: gives whether Neovim has all that the answers name. Without it, the server sends before it answers.
local COMMANDS = {
  ['typescript.tsserverRequest'] = {
    word = 'fresh',
    questions = function(file)
      return {
        { 'syntacticDiagnosticsSync', { file = file } },
        { 'semanticDiagnosticsSync', { file = file } },
      }
    end,
    is_sent = function(client, buf, answers)
      local want, have = {}, {}
      for _, answer in ipairs(answers) do
        for _, one in ipairs(answer.body) do
          if one.category == 'error' or one.category == 'warning' then
            table.insert(want, ('%d:%d:%s'):format(one.start.line - 1, one.start.offset - 1, one.code))
          end
        end
      end
      local own = vim.lsp.diagnostic.get_namespace(client.id)
      local least = { min = vim.diagnostic.severity.WARN }
      for _, one in ipairs(vim.diagnostic.get(buf, { namespace = own, severity = least })) do
        local place = one.user_data.lsp.range.start
        table.insert(have, ('%d:%d:%s'):format(place.line, place.character, one.code))
      end
      table.sort(want)
      table.sort(have)
      return vim.deep_equal(want, have)
    end,
  },
  ['gopls.diagnose_files'] = {
    word = 'settled',
    questions = function(file)
      return { { { Files = { uri_of(file) } } } }
    end,
  },
}

local function command_of(client)
  local names = vim.tbl_get(client.server_capabilities, 'executeCommandProvider', 'commands') or {}
  for name, command in pairs(COMMANDS) do
    if vim.list_contains(names, name) then
      return name, command
    end
  end
end

-- What to send a server to ask it: the method and the parameters of each request.
local function requests_for(client, buf)
  local file, all = api.nvim_buf_get_name(buf), {}
  if client:supports_method(PULL, buf) then
    -- A server can have several kinds, each with its own list.
    client:_provider_foreach(PULL, function(kind)
      table.insert(all, { PULL, { identifier = kind.identifier, textDocument = { uri = uri_of(file) } } })
    end)
    return all
  end
  local name, command = command_of(client)
  for _, arguments in ipairs(command.questions(file)) do
    table.insert(all, { 'workspace/executeCommand', { command = name, arguments = arguments } })
  end
  return all
end

-- Asks a server for the diagnostics of a buffer, once for each `question` of the server of Kea and each version
-- of all texts.
-- `state` goes from `asked` to `answered`, `early` (the server was busy, so it is asked again), or `failed`.
local function ask(client, server, buf, question)
  local version = api.nvim_buf_get_changedtick(buf)
  local asked = server.asked[buf]
  if
    asked
    and asked.question >= question
    and asked.version == version
    and asked.changes == server.changes
    and not (asked.state == 'early' and not is_busy(client, server))
    and not (asked.state == 'asked' and is_dropped(client, asked))
  then
    return asked.state
  end
  local requests = requests_for(client, buf)
  asked = {
    question = question,
    version = version,
    changes = server.changes,
    state = 'asked',
    left = #requests,
    requests = {},
    answers = {},
  }
  server.asked[buf] = asked
  local show = client.handlers[PULL] or vim.lsp.handlers[PULL]
  local function answer(err, result, ctx)
    if server.asked[buf] ~= asked then
      return
    elseif err and AGAIN[err.code] then
      server.asked[buf] = nil
      return
    end
    if ctx.method ~= PULL then
      asked.state = err and 'failed' or asked.state
      table.insert(asked.answers, result)
    -- Neovim keeps and shows them, as if it had asked itself.
    elseif err or type(result) ~= 'table' or not pcall(show, err, result, ctx) then
      asked.state = 'failed'
    end
    asked.left = asked.left - 1
    if asked.left == 0 and asked.state == 'asked' then
      asked.state = is_busy(client, server) and 'early' or 'answered'
    end
  end
  for _, request in ipairs(requests) do
    local is_sent, id = client:request(request[1], request[2], answer, buf)
    if not is_sent then
      asked.state = 'failed'
    elseif asked.left > 0 then
      table.insert(asked.requests, id)
    end
  end
  return asked.state
end

-- Whether a text changed that Neovim did not send yet: it waits for a pause in the typing.
local function is_behind(client, server)
  return vim.iter(pairs(client.attached_buffers)):any(function(buf)
    local version = vim.lsp.util.buf_versions[buf]
    return server.sent[buf] and version and server.sent[buf] ~= version
  end)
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
  if is_behind(client, server) then
    return 'working'
  elseif client:supports_method(PULL, buf) then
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
  local _, command = command_of(client)
  if command then
    if now() - server.changed < QUIET then
      return 'working'
    end
    local state = ask(client, server, buf, question)
    if state == 'asked' or state == 'early' then
      return 'working'
    elseif state == 'answered' then
      local ok, is_sent = pcall(command.is_sent or function()
        return true
      end, client, buf, server.asked[buf].answers)
      return ok and is_sent and command.word or 'working'
    end
    -- It cannot do it for this file. What it sends by itself still counts.
  end
  if server.told[buf] and server.sent[buf] == vim.lsp.util.buf_versions[buf] then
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
  local line_of, rows, room = lines_of_files(), {}, ROOM
  for i = 1, math.min(#found, most) do
    local name, one = found[i].name, found[i].one
    local line, last = one.lnum + 1, (one.end_lnum or one.lnum) + 1
    rows[i] = {
      name,
      spot_in(line_of(name, line), line, one.col + 1),
      spot_in(line_of(name, last), last, (one.end_col or one.col) + 1),
      one.severity,
      short(one.message, math.max(LONG, math.min(LONGEST, room))),
      short(one.source, SHORT),
      short(one.code, SHORT),
    }
    room = room - #tostring(one.message)
  end
  return rows, #found
end

-- What the servers know of the files with these names, or of all. `question` is a number that grows with each
-- question of an agent, and stays the same while that one waits. Gives whether an answer can still change, the
-- files, the diagnostics, and how many there are. While something can change, the list is empty, but for the `last`
-- time.
function M.diagnose(question, names, most, last)
  local files, bufs, can_change = {}, {}, false
  tell(names)
  -- All of them before the first question: a change in one file can be an error in another one.
  local disks = {}
  for _, buf in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_loaded(buf) and is_file(buf) then
      disks[buf] = M.read_again(buf)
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
  local is_open = vim.iter(files):any(function(file)
    return file[2]
  end)
  if names ~= vim.NIL and not is_open then
    can_change = vim.iter(names):any(is_awaited)
  end
  if can_change and not last then
    return { true, {}, {}, 0 }
  end
  local rows, all = list(bufs, most)
  return { can_change, files, rows, all }
end

-- ---- Places: definition, references, symbols, and names in the whole project ----

local methods = {
  definition = 'textDocument/definition',
  references = 'textDocument/references',
  symbols = 'textDocument/documentSymbol',
  named = 'workspace/symbol',
}

-- What each question waits for, by its number.
local questions = {}

-- `buf`: nil for `named`, which every server can know, and then `line` is the name.
local function begin(kind, buf, line, column)
  local asked = { at = now(), version = buf and api.nvim_buf_get_changedtick(buf), servers = {} }
  local method = methods[kind]
  local params = buf and { textDocument = { uri = uri_of(api.nvim_buf_get_name(buf)) } } or { query = line }
  local text, byte
  if buf and kind ~= 'symbols' then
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
      local is_sent, id = client:request(method, own, function(err, result)
        if err and AGAIN[err.code] then
          asked.version = -1
          return
        end
        server.state = err and 'failed' or 'answered'
        server.result = type(result) == 'table' and result or {}
      end, buf)
      server.request = id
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
      if text == '' then
        return { place.line + 1, place.character + 1, place.character + 1 }
      end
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
        -- Some say only the file.
        local start = { line = 0, character = 0 }
        local range = symbol.location.range or { start = start, ['end'] = start }
        add(file_of(symbol.location.uri), range, symbol, symbol.containerName)
      else
        add(file, symbol.selectionRange, symbol, within)
        if type(symbol.children) == 'table' then
          walk(symbol.children, symbol.name)
        end
      end
    end
  end
  local result = server.result
  if kind == 'symbols' or kind == 'named' then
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
  local is_named = kind == 'named'
  local buf = not is_named
      and vim.iter(api.nvim_list_bufs()):find(function(buf)
        return api.nvim_buf_is_loaded(buf) and is_file(buf) and has_name(buf, names)
      end)
    or nil
  if not buf and not is_named then
    return vim.NIL
  end
  for id, old in pairs(questions) do
    -- Nobody asks again for one whose agent has ended.
    if now() - old.at > 600000 then
      questions[id] = nil
    end
  end
  tell(is_named and vim.NIL or names)
  local disk = buf and M.read_again(buf) or 'same'
  local asked = questions[question]
  local is_old = asked and asked.version ~= (buf and api.nvim_buf_get_changedtick(buf))
  for _, server in ipairs(asked and asked.servers or {}) do
    local client = vim.lsp.get_client_by_id(server.id)
    if not client then
      server.state = server.state == 'answered' and 'answered' or 'ended'
    elseif server.state == 'starting' and client.initialized then
      is_old = true
    end
  end
  if not asked or is_old then
    asked = begin(kind, buf, is_named and names or line, column)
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
  if is_named then
    -- They can be in thousands of files, and to read those would hold up Neovim.
    line_of = function()
      return ''
    end
  end
  for _, server in ipairs(asked.servers) do
    if server.state == 'answered' then
      local ok, count = pcall(rows_of, server, kind, buf and api.nvim_buf_get_name(buf), line_of, rows, most)
      all = all + (ok and count or 0)
      server.state = ok and 'answered' or 'failed'
      local client = is_named and vim.lsp.get_client_by_id(server.id)
      if ok and client and next(client.progress.pending or {}) then
        server.state = 'working'
      end
    end
    table.insert(servers, { short(server.name, SHORT), server.state })
  end
  return { can_change, servers, rows, all, disk }
end

-- Nobody waits for the answer any more, because somebody typed on. A slow server would else do all of them in turn.
function M.forget(question)
  local asked = questions[question]
  questions[question] = nil
  for _, server in ipairs(asked and asked.servers or {}) do
    local client = vim.lsp.get_client_by_id(server.id)
    if client and server.request and server.state == 'silent' then
      client:cancel_request(server.request)
    end
  end
end

-- Shows the hints of the language servers in the code, or takes them away. `on` is nil or `vim.NIL`: the other one.
function M.turn_hints(on)
  if on == nil or on == vim.NIL then
    on = not vim.lsp.inlay_hint.is_enabled()
  end
  vim.lsp.inlay_hint.enable(on)
  return on
end
