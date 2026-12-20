-- pp.nvim — plugin entry point: user commands.
-- The logic lives in lua/pp/ (config, projects, picker, init).

local pp = require('pp')
local command = vim.api.nvim_create_user_command

command('PpProject', function()
  pp.switch_project_in_new_tab()
end, { desc = 'Open a pp project in a new tab (tcd + files picker)' })

command('PpSwitch', function()
  pp.switch_project()
end, { desc = 'Switch pp project: set cwd and open its files' })

command('PpSearch', function(a)
  local mode = (a.args or ''):gsub('%s+', '')
  pp.search(mode ~= '' and mode or nil)
end, {
  desc = 'Search pp projects (mode: substring|fuzzy|prefix|subseq)',
  nargs = '?',
})

command('PpIndex', function()
  pp.reindex()
end, { desc = 'Rebuild the pp repository index' })

command('PpClear', function()
  pp.clear()
end, { desc = 'Clear the pp repository index' })

command('PpBuild', function()
  pp.build_native()
end, { desc = 'Build the FFI cdylib with -C target-cpu=native' })

-- Workspace profiles (curated project groups)
command('PpWorkspaceMark', function(a)
  pp.workspace.mark(a.args ~= '' and a.args or nil)
end, { desc = 'Mark (add) project to a workspace profile', nargs = '?' })

command('PpWorkspaceUnmark', function(a)
  pp.workspace.unmark(a.args ~= '' and a.args or nil)
end, { desc = 'Unmark (remove) project from a workspace profile', nargs = '?' })

command('PpWorkspaceCreate', function(a)
  pp.workspace.create(a.args ~= '' and a.args or nil)
end, { desc = 'Create a new workspace profile', nargs = '?' })

command('PpWorkspaceRemove', function(a)
  pp.workspace.remove(a.args ~= '' and a.args or nil)
end, { desc = 'Remove a workspace profile', nargs = '?' })

command('PpWorkspaceList', function()
  pp.workspace.list()
end, { desc = 'List / switch workspace profile' })

command('PpWorkspaceProjects', function()
  pp.workspace.projects()
end, { desc = 'List & open projects in the active workspace profile' })

-- Per-project region bookmarks (collection)
command('PpCollectionAdd', function()
  pp.collection.add()
end, { desc = 'Add visual selection to project collection', range = true })

command('PpCollectionPick', function()
  pp.collection.pick()
end, { desc = 'Pick project bookmarks from collection' })
