-- pp.nvim — configuration: defaults + user overrides.
--
-- Consumed by every other module via `require('pp.config').options`.
-- Users configure pp.nvim through `require('pp').setup(opts)` (see init.lua).

local M = {}

M.defaults = {
  binary = 'pp', -- binary name (must be on PATH) or absolute path
  prompt = 'Workspace Project > ',
  files_prompt = '%s Files> ', -- %s is substituted with the project basename
  open_files = true, -- open files picker after switching project
  picker = nil, -- custom project picker: table { pick = fn, files = fn } or function/provider string
  files_picker = 'dir', -- default to built-in Neovim directory viewer ('dir'). Optional plugins: 'fzf-lua', 'snacks', 'telescope', 'mini.pick', 'auto', 'none'

  -- Project root markers (mirrors crates/pp/src/lib.rs default_project_markers)
  project_markers = { '.git', 'go.mod', 'Cargo.toml', 'package.json' },

  -- FFI float picker options
  lib_path = nil, -- nil -> <plugin>/build/libpp_nvim.so
  border = nil, -- float border style (nil -> vim.o.winborder if set, else 'rounded')
  winblend = nil, -- optional float transparency (0..100)
  default_mode = 'substring', -- substring | fuzzy | prefix | subseq (see `:PpSearch`)
  fuzzy_distance = 2, -- max edits for fuzzy mode
  max_results = 200, -- results rendered per keystroke
  debounce_ms = 25, -- keystroke debounce before searching
}

--- Effective config after setup() has run.
M.options = vim.deepcopy(M.defaults)

--- Merge user opts over the defaults. Safe to call more than once.
function M.setup(opts)
  M.options = vim.tbl_deep_extend('force', vim.deepcopy(M.defaults), opts or {})
end

return M
