-- Light or dark, as the window is, for a setup or a plugin that chooses its colours by it. `...`: whether it is light.
-- What the person set stays: only the script of a file has a number above 0. Neovim asks its own terminal the same way.
local about = vim.api.nvim_get_option_info2('background', {})
if not about.was_set or about.last_set_sid == -8 then
  local background = ... and 'light' or 'dark'
  -- Each time that it is set, Neovim makes all highlights again.
  if vim.o.background ~= background then
    vim.o.background = background
  end
end
