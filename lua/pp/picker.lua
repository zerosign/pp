-- pp.nvim — picker layer.
--
-- Default: a zero-dependency floating window backed by the pp FFI (cdylib).
-- Every keystroke runs the search in Rust (`pp_search`); Lua only renders the
-- returned matches, so no competing matcher re-filters the results. When the
-- shared library is missing it falls back to `vim.ui.select` — which the user's
-- picker (snacks, telescope-ui-select, fzf-lua's ui-select, ...) or Neovim's
-- built-in provides — and honours `config.options.picker` for a fully custom
-- picker.
--
-- The post-selection `files` picker is chosen by `config.options.files_picker`
-- (built-in `dir` by default; snacks / fzf-lua / telescope / mini.pick opt-in).

local config = require('pp.config')
local projects = require('pp.projects')
local util = require('pp.util')

local M = {}

local ffi, lib
local warned_fallback = false

-- LuaJIT 2.1 extras: table.new pre-allocates, and localized string builtins
-- keep the per-keystroke hot path in compiled traces.
local table_new = require('table.new')
local byte, sub = string.byte, string.sub

-- ---------------------------------------------------------------------------
-- FFI bridge (LuaJIT ffi.load of libpp_nvim.so)
-- ---------------------------------------------------------------------------

local MODES = {
  substring = 0,
  prefix = 1,
  fuzzy = 2,
  subseq = 3,
}

local function resolve_lib_path()
  -- Default: <plugin>/build/libpp_nvim.so — three dirnames up from picker.lua.
  local source = debug.getinfo(1, 'S').source or ''
  local file = source:sub(1, 1) == '@' and source:sub(2) or source
  local base = vim.fs.joinpath(vim.fs.dirname(vim.fs.dirname(vim.fs.dirname(file))), 'build')
  -- First readable candidate wins; a nil configured path is simply skipped.
  -- The dll name must match what cargo emits for the cdylib (pp_nvim.dll,
  -- no `lib` prefix) — the same name build_native() installs.
  local candidates = {
    config.options.lib_path,
    vim.fs.joinpath(base, 'libpp_nvim.so'),
    vim.fs.joinpath(base, 'libpp_nvim.dylib'),
    vim.fs.joinpath(base, 'pp_nvim.dll'),
  }
  for i = 1, #candidates do
    local path = candidates[i]
    if path and util.is_file(path) then
      return path
    end
  end
  return nil
end

local function load_lib()
  if lib then
    return true
  end

  if not ffi then
    local ok, result = pcall(require, 'ffi')
    if not ok then
      return false
    end
    ffi = result
  end

  local path = resolve_lib_path()

  if not path then
    return false
  end

  ffi.cdef([[
    void *pp_search(const char *query, int mode, unsigned int distance, int limit);
    void pp_string_free(void *ptr);
    int pp_refresh(void);
  ]])

  local ok, handle = pcall(ffi.load, path)
  if not ok then
    util.notify(
      'pp.nvim: failed to load ' .. path .. ': ' .. tostring(handle),
      vim.log.levels.ERROR
    )
    return false
  end
  lib = handle
  return true
end

--- Split newline-separated FFI output into a list of lines.
---
--- Byte-scan rather than string.gmatch: the pattern-matching engine is a C
--- call that would stitch (abort) the JIT trace on every keystroke, whereas
--- string.byte / string.sub compile to native IR. `size_hint` pre-allocates
--- the result table so it never grows dynamically.
local function split_lines(text, size_hint)
  local lines = table_new(size_hint, 0)
  local line_start = 1
  for i = 1, #text do
    if byte(text, i) == 10 then -- '\n'
      if i > line_start then
        lines[#lines + 1] = sub(text, line_start, i - 1)
      end
      line_start = i + 1
    end
  end
  if line_start <= #text then
    lines[#lines + 1] = sub(text, line_start)
  end
  return lines
end

--- Search through the shared library. Returns a list of paths, or nil when
--- the library failed (callers fall back or show an error).
local function search(query, mode, limit)
  if not load_lib() then
    return nil
  end
  local ptr = lib.pp_search(query, MODES[mode] or 0, config.options.fuzzy_distance, limit or -1)
  -- A NULL pointer return arrives as Lua nil (library error), so one guard
  -- covers both cases; ffi.string and the free cannot throw on a valid ptr.
  if ptr == nil then
    return nil
  end
  local text = ffi.string(ptr)
  lib.pp_string_free(ptr)
  return split_lines(text, config.options.max_results)
end

-- ---------------------------------------------------------------------------
-- Floating picker (FFI-backed)
-- ---------------------------------------------------------------------------

local MODE_ORDER = { 'substring', 'fuzzy', 'prefix', 'subseq' }
-- Human-readable mode names for the footer — no raw `[substring]` jargon.
local MODE_LABELS = {
  substring = 'contains',
  prefix = 'starts with',
  fuzzy = 'fuzzy',
  subseq = 'in order',
}
-- Footer hints (rendered on the float border, outside the editable buffer).
local HINTS = '↑↓/jk select · Enter open · Esc close · C-f mode'

local NS = vim.api.nvim_create_namespace('pp-selection')
local NS_PROMPT = vim.api.nvim_create_namespace('pp-prompt')

-- One clearable group owns every autocmd the picker registers, so teardown is
-- deterministic. The buffer-scoped TextChanged hooks die with the buffer, but
-- the window-scoped WinClosed hook does not; clearing the group in reset_state
-- frees both in one shot, and `clear = true` makes re-load idempotent.
local AUG = vim.api.nvim_create_augroup('pp_picker', { clear = true })
local HL_AUG = vim.api.nvim_create_augroup('pp_highlights', { clear = true })

-- Themeable highlight groups (`default = true` so colorschemes take precedence).
-- Re-applied on `ColorScheme` because `:colorscheme` clears highlights.
local function setup_highlights()
  vim.api.nvim_set_hl(0, 'PpNormal', { link = 'NormalFloat', default = true })
  vim.api.nvim_set_hl(0, 'PpBorder', { link = 'FloatBorder', default = true })
  vim.api.nvim_set_hl(0, 'PpTitle', { link = 'FloatTitle', default = true })
  vim.api.nvim_set_hl(0, 'PpFooter', { link = 'FloatFooter', default = true })
  vim.api.nvim_set_hl(0, 'PpPrompt', { link = 'Comment', default = true })
  vim.api.nvim_set_hl(0, 'PpSelection', { link = 'Visual', default = true })
  vim.api.nvim_set_hl(0, 'PpMuted', { link = 'Comment', default = true })
end

setup_highlights()
vim.api.nvim_create_autocmd('ColorScheme', {
  group = HL_AUG,
  callback = setup_highlights,
})

local state = {
  buf = nil,
  win = nil,
  prompt = nil,
  items = nil, -- optional scoped project list (e.g. active workspace profile)
  results = {},
  cursor = 1,
  offset = 1, -- index of the first result row currently rendered in the window
  mode = 'substring',
  timer = nil,
  on_select = nil,
}

local function next_mode(current)
  for i, m in ipairs(MODE_ORDER) do
    if m == current then
      return MODE_ORDER[i % #MODE_ORDER + 1]
    end
  end
  return MODE_ORDER[1]
end

--- Free the picker's per-session resources (debounce timer, scratch buffer,
--- state) without touching the window. Split out from `close_float` because a
--- `WinClosed` handler runs while the window is already gone, so closing it
--- again would be both redundant and invalid.
local function reset_state()
  if state.timer then
    state.timer:stop()
    state.timer:close()
    state.timer = nil
  end
  -- Drop the picker's autocmds deterministically. The buffer-scoped
  -- TextChanged hooks would die with the buffer anyway; the window-scoped
  -- WinClosed hook would otherwise linger until its window closed.
  vim.api.nvim_clear_autocmds({ group = AUG })
  if state.buf and vim.api.nvim_buf_is_valid(state.buf) then
    vim.api.nvim_buf_delete(state.buf, { force = true })
  end
  state.win, state.buf = nil, nil
  state.items = nil
  state.results, state.cursor, state.offset = {}, 1, 1
end

local function close_float()
  if state.win and vim.api.nvim_win_is_valid(state.win) then
    vim.api.nvim_win_close(state.win, true)
  end
  reset_state()
end

local function current_query()
  -- The prompt is inline virtual text, not part of the buffer, so the query
  -- is simply the whole first line and can never contain the prompt.
  local line = vim.api.nvim_buf_get_lines(state.buf, 0, 1, false)[1] or ''
  return line
end

--- Number of result rows that fit in the float window. The first buffer row
--- is the query line; the mode hints live in the float footer (window border),
--- so they don't consume a row.
local function visible_count()
  if not state.win or not vim.api.nvim_win_is_valid(state.win) then
    return 12
  end
  return math.max(1, vim.api.nvim_win_get_height(state.win) - 2)
end

--- Keep cursor and offset inside the current result list: clamp the cursor to
--- the list length and pull the viewport back when the list shrinks.
local function clamp_view()
  local n = #state.results
  if n == 0 then
    state.cursor, state.offset = 1, 1
    return
  end
  state.cursor = math.max(1, math.min(state.cursor, n))
  local vis = visible_count()
  state.offset = math.max(1, math.min(state.offset, n - vis + 1))
end

--- Render only the visible slice of results (a viewport), each prefixed with a
--- selection marker (`>` for the selected row). The selection row is
--- highlighted and, because the viewport is exactly window-sized, the highlight
--- can never land off-screen.
local function render()
  local results = state.results
  local n = #results
  local vis = visible_count()
  -- Pre-allocated so rendering never grows the table dynamically.
  local view = table_new(vis, 0)
  if n == 0 then
    view[1] = '  (no matches)'
  else
    local cursor, offset = state.cursor, state.offset
    local last = math.min(offset + vis - 1, n)
    for i = offset, last do
      view[i - offset + 1] = ((i == cursor) and '> ' or '  ') .. results[i]
    end
  end
  -- Pad with empty rows so the window bottom edge stays stable.
  for i = #view + 1, vis do
    view[i] = ''
  end
  vim.api.nvim_buf_set_lines(state.buf, 1, -1, false, view)
  vim.api.nvim_buf_clear_namespace(state.buf, NS, 1, -1)
  if n > 0 then
    local row = 1 + (state.cursor - state.offset)
    vim.api.nvim_buf_set_extmark(state.buf, NS, row, 0, {
      end_row = row,
      end_col = #results[state.cursor] + 2,
      hl_group = 'PpSelection',
    })
  else
    vim.api.nvim_buf_set_extmark(state.buf, NS, 1, 0, {
      end_row = 1,
      end_col = #view[1],
      hl_group = 'PpMuted',
    })
  end
end

--- Filter an explicit scoped list of project paths in Lua, mirroring the Rust
--- `SearchMode::score` ranking (Exact basename -> Prefix basename -> Other).
local function filter_scoped_items(items, query, mode, limit)
  if query == '' then
    local out = {}
    local max_n = (limit and limit > 0) and math.min(#items, limit) or #items
    for i = 1, max_n do
      out[i] = items[i]
    end
    return out
  end

  local q = query:lower()
  local exact, prefix, other = {}, {}, {}
  for i = 1, #items do
    local repo = items[i]
    local base = vim.fs.basename(repo):lower()
    local matched
    if mode == 'prefix' then
      matched = base:sub(1, #q) == q
    elseif mode == 'subseq' then
      local pos = 1
      matched = true
      for c = 1, #q do
        local ch = q:byte(c)
        local found = false
        while pos <= #base do
          local b = base:byte(pos)
          pos = pos + 1
          if b == ch then
            found = true
            break
          end
        end
        if not found then
          matched = false
          break
        end
      end
    else
      -- substring / fuzzy fallback over scoped list
      matched = repo:lower():find(q, 1, true) ~= nil
    end

    if matched then
      if base == q then
        exact[#exact + 1] = repo
      elseif base:sub(1, #q) == q then
        prefix[#prefix + 1] = repo
      else
        other[#other + 1] = repo
      end
    end
  end

  local out = {}
  local max_n = (limit and limit > 0) and limit or math.huge
  for _, list in ipairs({ exact, prefix, other }) do
    for i = 1, #list do
      if #out >= max_n then
        return out
      end
      out[#out + 1] = list[i]
    end
  end
  return out
end

local function do_search()
  if not state.win or not vim.api.nvim_win_is_valid(state.win) then
    return
  end
  local query = current_query()
  local mode = state.mode
  if query == '' then
    mode = 'substring' -- empty query lists everything
  end
  local results
  if state.items then
    results = filter_scoped_items(state.items, query, mode, config.options.max_results)
  else
    results = search(query, mode, config.options.max_results)
  end
  if results == nil then
    state.results = {}
    vim.api.nvim_buf_set_lines(state.buf, 1, -1, false, { '  (search error)' })
    vim.api.nvim_buf_clear_namespace(state.buf, NS, 1, -1)
    return
  end
  state.results = results
  clamp_view()
  render()
end

-- Hoisted so the per-keystroke timer start reuses one closure instead of
-- allocating a fresh one each time (FNEW would abort the JIT trace).
local debounced_search = vim.schedule_wrap(do_search)

local function schedule_search()
  if not state.timer then
    state.timer = vim.uv.new_timer()
  end
  state.timer:stop()
  state.timer:start(config.options.debounce_ms, 0, debounced_search)
end

local function move_selection(delta)
  local n = #state.results
  if n == 0 then
    return
  end
  state.cursor = ((state.cursor - 1 + delta + n) % n) + 1
  local vis = visible_count()
  if state.cursor < state.offset then
    state.offset = state.cursor
  elseif state.cursor > state.offset + vis - 1 then
    state.offset = state.cursor - vis + 1
  end
  render()
end

--- Footer text: key hints, plus the current match mode (in plain words) when
--- it is not the configured default — so the default UI stays clean.
local function footer_text()
  local mode = state.mode
  if mode == config.options.default_mode then
    return HINTS
  end
  return 'match: ' .. (MODE_LABELS[mode] or mode) .. ' · ' .. HINTS
end

local function cycle_mode()
  state.mode = next_mode(state.mode)
  vim.api.nvim_win_set_config(state.win, { footer = footer_text() })
  schedule_search()
end

local function accept()
  local path = state.results[state.cursor]
  local on_select = state.on_select
  close_float()

  if path then
    on_select(path)
  end
end

-- Hoisted action closures so open_float never allocates fresh closures per open.
local function move_next()
  move_selection(1)
end

local function move_prev()
  move_selection(-1)
end

local function move_page_down()
  move_selection(visible_count())
end

local function move_page_up()
  move_selection(-visible_count())
end

local function noop() end

local function open_float(opts)
  -- Re-entrancy guard: if a picker is already open (double keypress, a
  -- programmatic `pick`, or one left behind when its window was closed by
  -- something other than accept/cancel), tear it down first so its window,
  -- buffer, autocmds and debounce timer can never be stranded.
  close_float()

  local width = math.min(math.floor(vim.o.columns * 0.6), 100)
  local height = 14
  local row = math.max(1, math.floor((vim.o.lines - height) / 2))
  local col = math.floor((vim.o.columns - width) / 2)

  local mode = opts.mode or config.options.default_mode
  state.mode = MODES[mode] and mode or 'substring'
  state.items = opts.items
  state.on_select = opts.on_select
  state.prompt = opts.prompt or config.options.prompt

  local buf = vim.api.nvim_create_buf(false, true)

  -- The float is a plugin-owned, insert-only results pane that is rewritten by
  -- API on every keystroke; undo is meaningless in it. Left at the default
  -- (1000), nvim maintains a per-buffer undo header (and its extmark-undo log)
  -- for the buffer's whole lifetime, so every write allocates an undo save.
  -- Buffer-local -1 opts out entirely, dropping that per-keystroke work.
  vim.bo[buf].undolevels = -1

  local border = config.options.border
  if border == nil then
    local winborder = vim.o.winborder
    border = (winborder and winborder ~= '') and winborder or 'rounded'
  end

  local win = vim.api.nvim_open_win(buf, true, {
    relative = 'editor',
    width = width,
    height = height,
    row = row,
    col = col,
    style = 'minimal',
    border = border,
    footer = footer_text(),
    footer_pos = 'left',
  })

  vim.wo[win].winhighlight =
    'NormalFloat:PpNormal,FloatBorder:PpBorder,FloatTitle:PpTitle,FloatFooter:PpFooter'
  if config.options.winblend ~= nil then
    vim.wo[win].winblend = config.options.winblend
  end

  state.buf, state.win = buf, win

  -- Closing the float by anything other than accept/cancel (an external
  -- `:close`, a `WinClosed`-driven autocmd, a config reload, ...) must still
  -- free the timer and scratch buffer; otherwise every such close would strand
  -- a hidden buffer + autocmds and leak a little on each picker open.
  vim.api.nvim_create_autocmd('WinClosed', {
    group = AUG,
    pattern = tostring(win),
    once = true,
    callback = function()
      if state.win == win then
        reset_state()
      end
    end,
  })

  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { '' })

  -- Disable built-in ins-autocompletion (0.12+), blink.cmp, and nvim-cmp so no
  -- popup opens over the results while typing. Check package.loaded['cmp']
  -- instead of pcall(require) so we never scan package.path on disk.
  vim.bo[buf].autocomplete = false
  vim.b[buf].completion = false -- blink.cmp
  local cmp = package.loaded['cmp']
  if type(cmp) == 'table' and cmp.setup and cmp.setup.buffer then
    cmp.setup.buffer({ enabled = false }) -- nvim-cmp
  end

  -- The prompt is inline virtual text: it renders ahead of the query but is
  -- not part of the buffer, so it can never be deleted or edited.
  -- right_gravity = false keeps it anchored at col 0: with the default (true)
  -- every keystroke pushes the extmark right and the prompt trails the query.
  vim.api.nvim_buf_set_extmark(buf, NS_PROMPT, 0, 0, {
    virt_text = { { state.prompt, 'PpPrompt' } },
    virt_text_pos = 'inline',
    right_gravity = false,
  })

  vim.api.nvim_create_autocmd({ 'TextChangedI', 'TextChanged' }, {
    group = AUG,
    buffer = buf,
    callback = schedule_search,
  })

  local actions = {
    ['<CR>'] = accept,
    ['<Esc>'] = close_float,
    ['<C-c>'] = close_float,
    ['<C-f>'] = cycle_mode,
    ['<C-n>'] = move_next,
    ['<C-p>'] = move_prev,
    ['<Down>'] = move_next,
    ['<Up>'] = move_prev,
    ['<PageDown>'] = move_page_down,
    ['<PageUp>'] = move_page_up,
  }
  local map_opts = { buffer = buf, nowait = true }
  for lhs, fn in pairs(actions) do
    vim.keymap.set({ 'i', 'n' }, lhs, fn, map_opts)
  end
  -- The float is insert-only. Escaping to normal mode (<C-o>, <C-\><C-n>)
  -- would allow line ops (dd, x, p...) to delete the query row, which pulls
  -- result text up into the editable query line and corrupts the picker.
  -- Swallow the escape hatches; the normal-mode maps above stay as a safety net.
  vim.keymap.set('i', '<C-o>', noop, map_opts)
  vim.keymap.set('i', '<C-\\><C-n>', noop, map_opts)

  vim.keymap.set('n', 'j', move_next, map_opts)
  vim.keymap.set('n', 'k', move_prev, map_opts)
  vim.keymap.set('n', 'q', close_float, map_opts)

  -- `nvim_win_set_cursor` clamps to the last character; `startinsert!`
  -- behaves like `a` (append after the cursor). The cursor sits at the start
  -- of the query line (column 0) which renders just past the virtual prompt.
  vim.api.nvim_win_set_cursor(win, { 1, 0 })
  vim.cmd('startinsert!')

  vim.schedule(do_search)
end

-- ---------------------------------------------------------------------------
-- ---------------------------------------------------------------------------
-- Configurable / auto-detecting fallback pickers
-- ---------------------------------------------------------------------------

local function resolve_files_picker()
  local custom = config.options.files_picker or config.options.picker
  if type(custom) == 'function' then
    return custom
  end
  if type(custom) == 'table' and type(custom.files) == 'function' then
    return function(opts)
      custom.files(opts)
    end
  end

  local provider = type(custom) == 'string' and custom or 'dir'

  if provider == 'none' then
    return nil
  end

  if provider == 'fzf-lua' or provider == 'auto' then
    local ok, fzf = pcall(require, 'fzf-lua')
    if ok then
      return function(opts)
        fzf.files(opts)
      end
    elseif provider == 'fzf-lua' then
      util.notify('pp.nvim: fzf-lua is required for files_picker = "fzf-lua"', vim.log.levels.ERROR)
      return nil
    end
  end

  if provider == 'snacks' or provider == 'auto' then
    local ok, snacks = pcall(require, 'snacks')
    if ok and snacks.picker then
      return function(opts)
        snacks.picker.files({ cwd = opts.cwd })
      end
    elseif provider == 'snacks' then
      util.notify('pp.nvim: snacks.nvim is required for files_picker = "snacks"', vim.log.levels.ERROR)
      return nil
    end
  end

  if provider == 'telescope' or provider == 'auto' then
    local ok, builtin = pcall(require, 'telescope.builtin')
    if ok then
      return function(opts)
        builtin.find_files({ cwd = opts.cwd })
      end
    elseif provider == 'telescope' then
      util.notify('pp.nvim: telescope is required for files_picker = "telescope"', vim.log.levels.ERROR)
      return nil
    end
  end

  if provider == 'mini.pick' or provider == 'auto' then
    local ok, mini = pcall(require, 'mini.pick')
    if ok then
      return function(opts)
        mini.builtin.files({}, { source = { cwd = opts.cwd } })
      end
    elseif provider == 'mini.pick' then
      util.notify('pp.nvim: mini.pick is required for files_picker = "mini.pick"', vim.log.levels.ERROR)
      return nil
    end
  end

  if provider == 'dir' or provider == 'auto' then
    return function(opts)
      vim.cmd.edit({ opts.cwd, magic = { file = false } })
    end
  end

  return nil
end

local function pick_custom(opts)
  local function handle_list(list)
    if #list == 0 then
      util.notify('No projects found. Run `:PpIndex` to build the index.', vim.log.levels.WARN)
      return
    end
    local custom = config.options.picker
    if type(custom) == 'function' then
      custom(list, opts)
      return
    end
    if type(custom) == 'table' and type(custom.pick) == 'function' then
      custom.pick(list, opts)
      return
    end
    vim.ui.select(list, { prompt = opts.prompt or config.options.prompt }, function(choice)
      if choice then
        opts.on_select(choice)
      end
    end)
  end

  if opts.items then
    handle_list(opts.items)
  else
    projects.list(handle_list)
  end
end

-- ---------------------------------------------------------------------------
-- Public API
-- ---------------------------------------------------------------------------

--- Reload the FFI in-memory repository cache immediately if the cdylib is loaded.
function M.refresh()
  if lib then
    lib.pp_refresh()
  end
end

--- The picker function used for the post-selection `files` step.
--- Called as `fn({ cwd = path, prompt = prompt })`.
function M.get_files()
  return resolve_files_picker()
end

--- Open the project picker. `opts`: `prompt`, `mode`, `items`, `on_select(path)`.
function M.pick(opts)
  if config.options.picker then
    pick_custom(opts)
    return
  end
  if opts.items or load_lib() then
    open_float(opts)
    return
  end
  if not warned_fallback then
    warned_fallback = true
    util.notify(
      'pp.nvim: FFI library not found; falling back to vim.ui.select. '
        .. 'Run `:PpBuild` to build it.',
      vim.log.levels.WARN
    )
  end
  pick_custom(opts)
end

-- Testing seam for headless tests (nvim without a UI does not dispatch
-- keymaps, so the float's actions are exercised directly here). Not part of
-- the public API.
M._debug = {
  state = state,
  cycle_mode = cycle_mode,
  move_selection = move_selection,
  accept = accept,
  cancel = close_float,
  do_search = do_search,
  render = render,
  clamp_view = clamp_view,
}

return M
