-- pp.nvim — data layer: talks to the `pp` CLI (memory-mapped rkyv cache).
--
-- Mirrors the Rust `pp` lib surface (get_repos / scan_repos / reindex / clear),
-- so this module is the Lua counterpart of the core crate. No UI here.

local config = require('pp.config')
local util = require('pp.util')

local M = {}

--- Run `pp <args>`. `on_success(stdout)` is called on exit 0; failures notify.
local function run(args, on_success)
  local argv = vim.list_extend({ config.options.binary }, args)
  vim.system(
    argv,
    { text = true },
    vim.schedule_wrap(function(obj)
      if obj.code ~= 0 then
        local err = (obj.stderr or ''):gsub('%s+$', '')
        if err == '' then
          err = 'is `pp` on your PATH? Build and install it first (see the README).'
        end
        util.notify(
          string.format('pp %s failed (%d): %s', table.concat(args, ' '), obj.code, err),
          vim.log.levels.ERROR
        )
        return
      end
      if on_success then
        on_success(obj.stdout or '')
      end
    end)
  )
end

local function lines(stdout)
  return vim.split(stdout or '', '\n', { plain = true, trimempty = true })
end

--- Cached project list; calls `cb(list)`.
function M.list(cb)
  run({ 'list' }, function(stdout)
    cb(lines(stdout))
  end)
end

--- Rebuild the index (progress is printed by pp itself to stderr).
function M.reindex()
  util.notify('Rebuilding pp index...')
  run({ 'index' }, function()
    local ok, picker = pcall(require, 'pp.picker')
    if ok and picker.refresh then
      picker.refresh()
    end
    util.notify('pp index rebuilt')
  end)
end

--- Clear the index; the next lookup rebuilds automatically.
function M.clear()
  run({ 'clear' }, function()
    local ok, picker = pcall(require, 'pp.picker')
    if ok and picker.refresh then
      picker.refresh()
    end
    util.notify('pp index cleared')
  end)
end

return M
