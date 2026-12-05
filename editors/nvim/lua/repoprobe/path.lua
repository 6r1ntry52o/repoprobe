local M = {}

local is_windows = vim.fn.has("win32") == 1 or vim.fn.has("win64") == 1

function M.normalize(value)
  assert(type(value) == "string", "path must be a string")
  local result = value:gsub("\\", "/"):gsub("/+", "/"):gsub("/$", "")
  if is_windows then result = result:lower() end
  return result
end

function M.contains(parent, child)
  local a, b = M.normalize(parent), M.normalize(child)
  return b == a or b:sub(1, #a + 1) == a .. "/"
end

function M.basename(value)
  return (value:gsub("\\", "/"):match("([^/]+)/?$")) or value
end

function M.repository(status, query)
  if not status or type(status.repos) ~= "table" then return nil end
  if query and query ~= "" then
    for _, repo in ipairs(status.repos) do
      if repo.id == query then return repo end
    end
    local normalized = M.normalize(query)
    local exact = vim.tbl_filter(function(repo) return M.normalize(repo.path) == normalized end, status.repos)
    if #exact > 0 then return exact[1] end
    local names = vim.tbl_filter(function(repo)
      local name = M.basename(repo.path)
      return is_windows and name:lower() == query:lower() or name == query
    end, status.repos)
    if #names == 1 then return names[1] end
    return nil, #names > 1 and ("repository name is ambiguous: " .. query)
      or ("repository not found: " .. query)
  end

  local file = vim.api.nvim_buf_get_name(0)
  local best
  for _, repo in ipairs(status.repos) do
    if file ~= "" and M.contains(repo.path, file)
        and (not best or #M.normalize(repo.path) > #M.normalize(best.path)) then
      best = repo
    end
  end
  return best
end

return M
