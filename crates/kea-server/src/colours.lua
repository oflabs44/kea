-- The finer colours: those of a parser, for languages that Neovim brings none for. Kea offers them once, and gets them
-- only after a yes of the person (`colours.rs`). It runs after `editor.lua`, and again for a server that starts later.
local channel = ...
local M, kept, api, uv = _G.kea_editor, _G.kea_kept, vim.api, vim.uv
local group = api.nvim_create_augroup('kea_colours', {})
local own = vim.fn.stdpath('data') .. '/colours'

-- By file type: the name for a person, its parser, and the others that it needs for what can be inside of it.
local KINDS = {
  css = { 'CSS', 'css' },
  go = { 'Go', 'go' },
  html = { 'HTML', 'html', 'css', 'javascript' },
  javascript = { 'JavaScript', 'javascript' },
  javascriptreact = { 'JavaScript', 'javascript' },
  json = { 'JSON', 'json' },
  jsonc = { 'JSON', 'json' },
  php = { 'PHP', 'php', 'html', 'css', 'javascript' },
  python = { 'Python', 'python' },
  rust = { 'Rust', 'rust' },
  sh = { 'Bash', 'bash' },
  svelte = { 'Svelte', 'svelte', 'html', 'css', 'typescript', 'javascript' },
  toml = { 'TOML', 'toml' },
  typescript = { 'TypeScript', 'typescript', 'tsx', 'javascript' },
  typescriptreact = { 'TypeScript', 'tsx', 'typescript', 'javascript' },
  yaml = { 'YAML', 'yaml' },
}
for kind, language in pairs(KINDS) do
  vim.treesitter.language.register(language[2], kind)
end
-- In a longer file, each key waits for the parser of Svelte while a tag is not finished.
local MOST_SVELTE = 1000

-- By name: what this Neovim waits for. One from an older server does not come any more.
local lost = kept.colours or {}
kept.colours = {}
local function failed(name, why)
  why.title, why.level = ('The finer colours for %s did not come'):format(name), 'warning'
  M.note(why, 'kea_finer_' .. name)
end
for name in pairs(lost) do
  failed(name, { text = "Kea's server stopped meanwhile." })
end

-- The person has a setup of their own for it.
local function has_plugin()
  return #api.nvim_get_runtime_file('lua/nvim-treesitter/*.lua', false) > 0
end
local function is_theirs(buf)
  return has_plugin() or vim.treesitter.highlighter.active[buf] ~= nil
end

local function is_there(kind)
  return uv.fs_stat(own .. '/queries/' .. kind[2]) ~= nil
end

local function is_too_long(buf)
  return vim.bo[buf].filetype == 'svelte' and api.nvim_buf_line_count(buf) > MOST_SVELTE
end

-- Neovim's own indent looks at the older colours, so they stay on below the new ones. Only `ON` in capitals does that:
-- with `on` there are none, and no error.
local function start(buf)
  local kind = KINDS[vim.bo[buf].filetype]
  if kind and is_there(kind) and not is_theirs(buf) and not is_too_long(buf) then
    if pcall(vim.treesitter.start, buf, kind[2]) then
      vim.bo[buf].syntax = 'ON'
    end
  end
end

-- New ones came. Neovim keeps in mind that there were none, until this option is set again.
function M.colours_there()
  if not has_plugin() then
    vim.opt.rtp:remove(own)
    vim.opt.rtp:append(own)
  end
  for _, buf in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_loaded(buf) then
      start(buf)
    end
  end
  M.check_offers()
end
M.colours_there()
api.nvim_create_autocmd('FileType', {
  group = group,
  callback = function(event)
    start(event.buf)
  end,
})

-- What this machine does not have of the tools, or nil.
local function missing()
  for _, tool in ipairs({ 'curl', 'tar', vim.env.CC or 'cc' }) do
    if vim.fn.executable(tool) == 0 then
      return tool
    end
  end
  local ok, done = pcall(vim.system, { 'tree-sitter', '--version' })
  local version = ok and vim.version.parse(done:wait(2000).stdout or '')
  return not (version and vim.version.ge(version, '0.26.1')) and 'tree-sitter 0.26.1 or newer' or nil
end

local function about(kind)
  return {
    title = ('Finer colours for %s'):format(kind[1]),
    text = 'Kea can get them from github.com and compile them here.',
    details = ('Kea gets the parser for %s, compiles it, and puts it into %s.'):format(
      kind[1],
      vim.fn.fnamemodify(own, ':~')
    ),
  }
end

-- The name of a language for a person.
function M.language(filetype)
  return KINDS[filetype] and KINDS[filetype][1] or (filetype:gsub('^%l', string.upper))
end

-- Why there is nothing to get for this buffer, or nil.
local function why_not(buf)
  local kind = KINDS[vim.bo[buf].filetype]
  if is_theirs(buf) then
    return 'this file has finer colours already, or your setup has nvim-treesitter for them'
  elseif not kind then
    return 'Kea knows no finer colours for this kind of file'
  elseif kept.colours[kind[1]] then
    return ('the finer colours for %s are on their way'):format(kind[1])
  elseif is_too_long(buf) then
    return ('a %s file of more than %d lines keeps the simple colours, or each key would wait'):format(kind[1], MOST_SVELTE)
  end
  local tool = missing()
  return tool
    and ('the finer colours for %s need %s, which is not on the PATH of your login shell'):format(kind[1], tool)
end

-- What Kea says of a language is one note, and the next one takes its place.
local function say(name, title)
  M.note({ title = title }, 'kea_finer_' .. name)
end
local function offer(buf)
  local kind = KINDS[vim.bo[buf].filetype]
  M.offer('kea_colours_' .. buf, about(kind), function()
    return api.nvim_buf_is_loaded(buf) and not is_there(kind)
  end)
end

-- The person said yes, to the offer or in the command panel. 0 is the buffer that they are in.
function M.colours_get(buf)
  if not api.nvim_buf_is_valid(buf) then
    return
  end
  buf = buf == 0 and api.nvim_get_current_buf() or buf
  local why = why_not(buf)
  if why then
    local text = why:gsub('^%l', string.upper) .. '.'
    return M.note({ title = 'Nothing to get for this file', text = text, level = 'warning' }, 'kea_finer_')
  end
  local kind = KINDS[vim.bo[buf].filetype]
  kept.colours[kind[1]] = true
  local says = ('Getting the finer colours for %s\u{2026}'):format(kind[1])
  M.works('colours ' .. kind[1], says)
  say(kind[1], says)
  pcall(vim.rpcnotify, channel, 'kea_colours', unpack(kind))
end

function M.colours_done(name, why)
  kept.colours[name] = nil
  M.works('colours ' .. name, nil)
  if why == vim.NIL then
    say(name, ('%s has finer colours now'):format(name))
  else
    failed(name, { text = 'You can try again from the command panel.', details = why })
  end
end

-- Offers them to the person, or says why there is nothing to offer.
function M.colours_ask(pane)
  local win = assert(M.shown()[pane], 'the pane shows no file now')
  local buf = api.nvim_win_get_buf(win)
  local why = why_not(buf)
  if not why then
    offer(buf)
  end
  return why
end

-- One note for each language on this machine, when the hands rest in such a file. The server asks for it when a person is
-- at a window. The file `offered/<name>` says that it was there, and only one Neovim can make it.
local cannot = false -- Without a tool, there is no note until the next Neovim.
function M.colours_offer(buf)
  local kind = api.nvim_get_current_buf() == buf and KINDS[vim.bo[buf].filetype]
  cannot = cannot or missing() ~= nil
  if not kind or cannot then
    return
  end
  vim.fn.mkdir(own .. '/offered', 'p')
  local mark = uv.fs_open(own .. '/offered/' .. kind[1], 'wx', 420)
  if mark then
    uv.fs_close(mark)
    offer(buf)
  end
end
api.nvim_create_autocmd('CursorHold', {
  group = group,
  callback = function(event)
    local kind = KINDS[vim.bo[event.buf].filetype]
    local is_new = kind and not cannot and not is_there(kind) and not kept.colours[kind[1]] and not is_theirs(event.buf)
    if is_new and not is_too_long(event.buf) and not uv.fs_stat(own .. '/offered/' .. kind[1]) then
      pcall(vim.rpcnotify, channel, 'kea_rests', event.buf)
    end
  end,
})
