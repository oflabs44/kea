-- The list of a folder, as oil.nvim makes it: a text with a name in each line. Kea gives it the look of its own lists.
-- Where no oil is, this does nothing. A server that starts later runs it again in the same Neovim.
local api = vim.api
local group = api.nvim_create_augroup('kea_files', { clear = true })
local marks = api.nvim_create_namespace('kea_files')

-- The room before a name, where the window draws the sign of the file (`FILE` in `editor.rs` of the app).
local ROOM = (' '):rep(3)

-- With an icon plugin, oil has a column with its icons, and those stay.
local function has_icons()
  return vim.iter(require('oil.columns').get_supported_columns('oil://')):any(function(column)
    return (type(column) == 'table' and column[1] or column) == 'icon'
  end)
end

-- Says where a name begins and what it is. The window hears it as the `url` of the first letter, and has the signs. So a
-- sign follows the name while somebody types it.
local function mark(buf, row, line, is_typed)
  local entry = require('oil').get_entry_on_line(buf, row + 1)
  local name = entry and (entry.parsed_name or entry.name) or ''
  -- Before the name is the number that oil gives it, which nobody sees, and other columns of oil.
  local from = #(line:match('^/%d+ ') or '')
  from = name ~= '' and line:find(name, from + 1, true) or from + 1
  local ends = from + #name
  local is_folder = name ~= '' and line:sub(ends, ends) == '/'
  api.nvim_buf_set_extmark(buf, marks, row, from - 1, {
    virt_text = { { ROOM } },
    virt_text_pos = 'inline',
    right_gravity = false,
    end_col = name ~= '' and from + vim.str_utf_end(line, from) or nil,
    url = name ~= '' and 'kea-file:' .. name .. (is_folder and '/' or '') or nil,
  })
  -- The sign says that it is a folder. Who types there must see all of the text.
  if is_folder and not is_typed then
    api.nvim_buf_set_extmark(buf, marks, row, ends - 1, { end_col = ends, conceal = '' })
  end
end

-- What each list was when its lines got their marks, and which lines have them.
local done = {}
api.nvim_set_decoration_provider(marks, {
  on_win = function(_, win, buf, first, last)
    if vim.bo[buf].filetype ~= 'oil' or has_icons() then
      return false
    end
    local is_here = win == api.nvim_get_current_win() and api.nvim_get_mode().mode:find('^[iR]')
    local typed = is_here and api.nvim_win_get_cursor(win)[1] - 1
    local now = ('%d %s'):format(api.nvim_buf_get_changedtick(buf), typed)
    if not done[buf] or done[buf].now ~= now then
      done[buf] = { now = now }
      api.nvim_buf_clear_namespace(buf, marks, 0, -1)
    end
    for i, line in ipairs(api.nvim_buf_get_lines(buf, first, last + 1, false)) do
      local row = first + i - 1
      if not done[buf][row] then
        done[buf][row] = true
        mark(buf, row, line, row == typed)
      end
    end
    return false
  end,
})
api.nvim_create_autocmd('BufWipeout', {
  group = group,
  callback = function(event)
    done[event.buf] = nil
  end,
})
-- The line that somebody types in shows more.
api.nvim_create_autocmd('ModeChanged', {
  group = group,
  callback = function(event)
    if vim.bo[event.buf].filetype == 'oil' then
      api.nvim__redraw({ buf = event.buf, valid = false })
    end
  end,
})

local first_words = {
  CREATE = 'Create', MOVE = 'Move', COPY = 'Copy', DELETE = 'Delete for good:', PURGE = 'Delete for good:',
  TRASH = 'Move to the trash:', RESTORE = 'Restore', CHMOD = 'Change the permissions to', CHANGE = 'Change',
}
-- So many lines fit into a question.
local MOST = 7

-- What oil does with the files when somebody saves the list, in Kea's form and not in a window of its own.
local function ask(actions, does)
  local util, says, is_lost = require('oil.util'), {}, false
  for _, action in ipairs(actions) do
    local adapter = util.get_adapter_for_action(action)
    local line = action.type == 'change' and require('oil.columns').render_change_action(adapter, action)
      or adapter.render_action(action)
    local word, rest = vim.trim(line:gsub('\n', '')):match('^(%u+) (.*)$')
    is_lost = is_lost or word == 'DELETE' or word == 'PURGE'
    if action.type == 'move' and vim.fs.dirname(action.src_url) == vim.fs.dirname(action.dest_url) then
      word = 'Rename'
    end
    table.insert(says, (first_words[word] or word or '') .. ' ' .. (rest or line):gsub(' %-> ', ' to ', 1))
  end
  local text = #says == 1 and says[1] .. '?' or ('Make these %d changes?\n%s'):format(#says, table.concat(says, '\n', 1, math.min(#says, MOST)))
  local choices = '&Yes\n&No'
  if #says > MOST then
    text, choices = text .. ('\nand %d more'):format(#says - MOST), choices .. '\n&Show all'
  end
  -- What cannot come back needs more than an Enter.
  local chosen = vim.fn.confirm(text, choices, is_lost and 2 or 1)
  does(chosen == 1)
  if chosen == 3 then
    kea_editor.page({ { table.concat(says, '\n') } })
  end
end

-- The keys of the list, in the list that Kea has for messages.
local function show_keys()
  local keys, pieces = {}, {}
  for _, map in ipairs(api.nvim_buf_get_keymap(0, 'n')) do
    if map.desc then
      keys[map.desc] = keys[map.desc] or {}
      table.insert(keys[map.desc], map.lhs)
    end
  end
  for desc, all in vim.spairs(keys) do
    table.insert(pieces, { ('%-12s'):format(table.concat(all, ' ')), 'Special' })
    table.insert(pieces, { desc .. '\n' })
  end
  kea_editor.page(pieces)
end

local function dress()
  kea_editor.keep_names()
  local confirmation, keys = require('oil.mutator.confirmation'), require('oil.keymap_util')
  confirmation.kea_own = confirmation.kea_own or confirmation.show
  confirmation.show = function(actions, should_ask, does)
    local is_free = should_ask == nil and require('oil.config').skip_confirm_for_simple_edits
    if should_ask == false or #actions == 0 or is_free then
      return confirmation.kea_own(actions, should_ask, does)
    end
    vim.schedule(function()
      ask(actions, does)
    end)
  end
  keys.show_help = show_keys
end
api.nvim_create_autocmd('FileType', { group = group, pattern = 'oil', callback = dress })
if package.loaded.oil then
  dress()
end
