-- Gets parsers for the finer colours, in a Neovim of its own (`colours.rs`): `nvim --clean --headless -l <this> rust …`.
-- It downloads and compiles, so nothing here runs without a yes of the person.
--
-- One commit of nvim-treesitter, which names one commit for each parser. So everybody gets the same, also tomorrow. A
-- newer one here is for the next languages that somebody gets; the others stay as they are.
local PLUGIN = 'a2f694478be07f89c2d03cc17858a8745a400c4b'
local uv, fs = vim.uv, vim.fs
local own = vim.fn.stdpath('data') .. '/colours'
local plugin, new = own .. '/nvim-treesitter-' .. PLUGIN, own .. '/new'

-- The server holds the other end. When it stops or has waited long enough, this goes with all that it started.
local server = assert(uv.new_pipe())
server:open(0)
server:read_start(function(_, data)
  if not data then
    uv.kill(0, 'sigkill')
  end
end)

local function run(...)
  local done = vim.system({ ... }, { text = true }):wait()
  assert(done.code == 0, done.stderr)
end

local ok, why = pcall(function(...)
  -- Of one that was stopped in the middle.
  fs.rm(new, { recursive = true, force = true })
  vim.fn.mkdir(new, 'p')
  if not uv.fs_stat(plugin) then
    local from = ('https://github.com/nvim-treesitter/nvim-treesitter/archive/%s.tar.gz'):format(PLUGIN)
    run('curl', '-fsSL', '--retry', '3', from, '-o', new .. '/plugin.tar.gz')
    run('tar', '-xzf', new .. '/plugin.tar.gz', '-C', new)
    assert(uv.fs_rename(new .. '/' .. fs.basename(plugin), plugin))
  end
  vim.opt.rtp:prepend(plugin)
  require('nvim-treesitter').setup({ install_dir = new })
  local wanted = vim.tbl_filter(function(language)
    return not uv.fs_stat(own .. '/queries/' .. language)
  end, { ... })
  -- The time limit is the one of the server.
  local is_done = require('nvim-treesitter').install(wanted, { max_jobs = 2 }):wait(2 ^ 30)
  assert(is_done, vim.fn.execute('messages'):match('error: ([^\n]+)') or 'a parser did not come')
  -- Only whole ones, and the queries last: with them, a language is there (`colours.lua`).
  for _, kind in ipairs({ 'parser', 'queries' }) do
    vim.fn.mkdir(own .. '/' .. kind, 'p')
    for name in fs.dir(new .. '/' .. kind) do
      assert(uv.fs_rename(new .. '/' .. kind .. '/' .. name, own .. '/' .. kind .. '/' .. name))
    end
  end
end, unpack(arg))
pcall(fs.rm, new, { recursive = true, force = true })
if not ok then
  io.stderr:write('\nKEA ', (tostring(why):gsub('^[^\n]-%.lua:%d+: ', ''):match('[^\n]+')) or 'no reason', '\n')
end
os.exit(ok and 0 or 1)
