-- Runs after your config, so an explicit `require("oodi").setup({...})` there wins.
if vim.g.oodi then
  require("oodi").setup()
end
