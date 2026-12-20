-- Build the native FFI cdylib after `vim.pack` installs or updates `pp`.
-- Clear cached `pp.*` modules so `:packupdate` runs the newly updated code.
for name in pairs(package.loaded) do
  if name == 'pp' or vim.startswith(name, 'pp.') then
    package.loaded[name] = nil
  end
end

require('pp').build_native()
