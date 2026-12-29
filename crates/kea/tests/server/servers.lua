-- Language servers for the tests, in the Neovim itself. Each `bad` in a text is an error. The ending of a file says
-- which one it gets:
local kinds = {
  -- It is asked.
  pull = { pulls = true },
  -- It sends by itself, and only some of it at first.
  push = { sends = 20 },
  -- As vtsls: it empties the list of a file that closes, and says nothing when it stays empty.
  thrifty = { sends = 300, thrifty = true },
  -- As vtsls, and it can be asked with a command. What it sends comes in parts, far from each other.
  asked = { sends = 300, rest = 1500, thrifty = true, command = true },
  -- As gopls: a change in one file is an error in another one, and that comes late.
  linked = { sends = 20, others = 900 },
  -- As gopls: a file on the disk that has `breaks`, or that is gone, is an error in the open ones. It only knows
  -- of it when it is told.
  told = { sends = 20, reads = true },
  -- The same, and it registered for some files.
  globs = { sends = 20, reads = true, globs = '**/lib.*' },
  -- It says that it works, and takes long.
  late = { sends = 1200, works = true },
  -- The same, and it sends nothing before the file `go` is there.
  held = { sends = 20, works = true, held = true },
  -- It never says anything.
  mute = {},
  -- It ends at the first change.
  ends = { sends = 20, ends = true },
  -- It says that it knows symbols, and never answers.
  dead = { dead = true },
  -- Asked, and it sends more by itself.
  both = { pulls = true, sends = 20 },
}

local function found(text)
  local list = {}
  for i, line in ipairs(vim.split(text, '\n')) do
    local from = 1
    while true do
      local first, last = line:find('bad', from, true)
      if not first then
        break
      end
      local at = vim.str_utfindex(line, 'utf-16', first - 1)
      table.insert(list, {
        range = { start = { line = i - 1, character = at }, ['end'] = { line = i - 1, character = at + 3 } },
        severity = 1,
        message = 'this is bad',
        source = 'test',
        code = 'B1',
      })
      from = last + 1
    end
  end
  return list
end

local function start(kind)
  return function(dispatchers)
    local texts, closed, id = {}, false, 0
    local had = {}
    -- What a file on the disk adds to each text.
    local broken = ''
    local function send(uri, list)
      local is_new = not kind.thrifty or #list > 0 or had[uri]
      had[uri] = #list > 0
      if not closed and is_new then
        dispatchers.notification('textDocument/publishDiagnostics', { uri = uri, diagnostics = list })
      end
    end
    local function works(how)
      dispatchers.notification('$/progress', { token = 'work', value = { kind = how, title = 'work' } })
    end
    local function changed(uri, text)
      texts[uri] = text
      if not kind.sends then
        return
      end
      if kind.works then
        vim.schedule(function()
          works('begin')
        end)
      end
      local function sends()
        if texts[uri] ~= text then
          return
        end
        if kind.held and not vim.uv.fs_stat(vim.env.HOME .. '/go') then
          vim.defer_fn(sends, 20)
          return
        end
        send(uri, vim.list_slice(found(text .. broken), 1, 1))
        vim.defer_fn(function()
          if texts[uri] == text then
            send(uri, found(text .. broken))
            if kind.works then
              works('end')
            end
          end
        end, kind.rest or 100)
      end
      vim.defer_fn(sends, kind.sends)
      vim.defer_fn(function()
        for other, its in pairs(kind.others and texts or {}) do
          if other ~= uri and texts[uri] == text then
            send(other, found(text:find('breaks') and its .. 'bad' or its))
          end
        end
      end, kind.others or 0)
    end
    local answers = {
      initialize = function()
        return {
          capabilities = {
            textDocumentSync = { openClose = true, change = 1, save = true },
            diagnosticProvider = kind.pulls and { interFileDependencies = true, workspaceDiagnostics = false } or nil,
            executeCommandProvider = kind.command and { commands = { 'typescript.tsserverRequest' } } or nil,
            definitionProvider = kind.pulls,
            referencesProvider = kind.pulls,
            documentSymbolProvider = kind.pulls,
            workspaceSymbolProvider = kind.pulls or kind.dead or kind.works,
          },
        }
      end,
      ['textDocument/diagnostic'] = function(params)
        return { kind = 'full', items = found(texts[params.textDocument.uri]) }
      end,
      ['workspace/executeCommand'] = function(params)
        local what, of = unpack(params.arguments)
        local list = what == 'semanticDiagnosticsSync' and found(texts[vim.uri_from_fname(of.file)]) or {}
        return {
          body = vim.tbl_map(function(one)
            local at = one.range.start
            return { start = { line = at.line + 1, offset = at.character + 1 }, code = 'B1', category = 'error' }
          end, list),
        }
      end,
      ['textDocument/definition'] = function(params)
        local range = { start = { line = 0, character = 3 }, ['end'] = { line = 0, character = 6 } }
        return { uri = params.textDocument.uri, range = range }
      end,
      ['textDocument/references'] = function(params)
        local uri = params.textDocument.uri
        return vim.tbl_map(function(one)
          return { uri = uri, range = one.range }
        end, found(texts[uri]))
      end,
      ['textDocument/documentSymbol'] = function(params)
        local range = found(texts[params.textDocument.uri])[1].range
        local child = { name = 'inner', kind = 12, range = range, selectionRange = range }
        return { { name = 'Outer', kind = 5, range = range, selectionRange = range, children = { child } } }
      end,
    }
    -- 6000 names of 20 files that nobody opened, for `secret` in that folder. Those of `slow` come late.
    answers['workspace/symbol'] = function(params)
      local all = {}
      for i = 1, params.query:find('many') and 6000 or 1 do
        local range = { start = { line = i, character = 2 }, ['end'] = { line = i, character = 4 } }
        local folder = params.query == 'secret' and '/secret/lib' or '/lib'
        local uri = vim.uri_from_fname(vim.fn.getcwd() .. folder .. i % 20 .. '.pull')
        table.insert(all, { name = params.query .. 'Name' .. i, kind = 12, location = { uri = uri, range = range } })
      end
      return all
    end
    return {
      request = function(method, params, callback, replied)
        id = id + 1
        local this = id
        if kind.dead and method == 'workspace/symbol' then
          return true, this
        end
        vim.defer_fn(function()
          if replied then
            replied(this)
          end
          callback(nil, answers[method] and answers[method](params) or vim.NIL, this)
        end, method == 'workspace/symbol' and params.query:find('^slow') and 1500 or 20)
        return true, this
      end,
      notify = function(method, params)
        if method == '$/cancelRequest' then
          _G.cancelled = (_G.cancelled or 0) + 1
        end
        if method:find('^textDocument/') then
          _G.heard = (_G.heard or '') .. method:sub(#'textDocument/did' + 1) .. ' '
        end
        if method == 'textDocument/didOpen' then
          changed(params.textDocument.uri, params.textDocument.text)
        elseif method == 'textDocument/didChange' then
          if kind.ends then
            closed = true
            vim.schedule(function()
              dispatchers.on_exit(0, 0)
            end)
          else
            changed(params.textDocument.uri, params.contentChanges[1].text)
          end
        end
        if method == 'initialized' and kind.globs then
          local options = { watchers = { { globPattern = kind.globs } } }
          local one = { id = 'files', method = 'workspace/didChangeWatchedFiles', registerOptions = options }
          vim.schedule(function()
            dispatchers.server_request('client/registerCapability', { registrations = { one } })
          end)
        elseif method == 'workspace/didChangeWatchedFiles' and kind.reads then
          for _, change in ipairs(params.changes) do
            local file = io.open(vim.uri_to_fname(change.uri))
            broken = (not file or file:read('*a'):find('breaks')) and 'bad' or ''
            if file then
              file:close()
            end
            vim.defer_fn(function()
              for uri, text in pairs(texts) do
                send(uri, found(text .. broken))
              end
            end, 100)
          end
        end
        if method == 'textDocument/didClose' and kind.thrifty then
          vim.schedule(function()
            had[params.textDocument.uri] = true
            send(params.textDocument.uri, {})
          end)
        end
        return not closed
      end,
      is_closing = function()
        return closed
      end,
      terminate = function()
        closed = true
      end,
    }
  end
end

for name, kind in pairs(kinds) do
  vim.filetype.add({ extension = { [name] = name } })
  local root = kind.reads and function(buf, is)
    is(vim.fs.dirname(vim.api.nvim_buf_get_name(buf)))
  end
  vim.lsp.config(name, { cmd = start(kind), filetypes = { name }, root_dir = root or nil })
  vim.lsp.enable(name)
end
vim.o.signcolumn = 'yes'
