local source = debug.getinfo(1, "S").source:sub(2)
local plugin = vim.fs.dirname(vim.fs.dirname(source))
vim.opt.runtimepath:prepend(plugin)

local function eq(actual, expected, label)
  assert(vim.deep_equal(actual, expected),
    label .. ": " .. vim.inspect(actual) .. " ~= " .. vim.inspect(expected))
end

local function unit_tests()
  local path = require("repoprobe.path")
  local status = require("repoprobe.status")
  local select = require("repoprobe.select")
  local fixture = vim.fs.joinpath(vim.fs.dirname(plugin), "vscode", "test", "fixtures", "status.json")
  local file = assert(io.open(fixture, "r"))
  local data = status.parse(file:read("*a"))
  file:close()

  eq(path.normalize("C:\\src\\同名\\"), "c:/src/同名", "path normalization")
  assert(path.contains("C:\\src\\同名", "c:\\SRC\\同名\\main.cpp"), "path prefix")
  eq(path.repository(data, "repo-a").id, "repo-a", "repository by id")
  eq(path.repository(data, "C:\\src\\共有").id, "repo-a", "repository by path")

  vim.api.nvim_buf_set_name(0, "C:\\src\\共有\\src\\main.cpp")
  eq(path.repository(data).id, "repo-a", "repository from current buffer")
  eq(status.line(data), "XX Debug|x64 ✓索引", "statusline")

  local repo = path.repository(data, "repo-a")
  local items = select.pattern_items(repo)
  eq(vim.tbl_map(function(item) return item.label end, items), {
    "▶ XX.sln  Debug|x64",
    "  XX.sln  Debug|x86",
    "  Hidden.sln  Debug|x64",
  }, "pattern order and skipped policies")
  eq(items[1].description, "✓ 索引 済", "ready index mark")
  eq(items[2].description, "- DB 無し", "missing database mark")

  local running = {
    id = "job", kind = "index", repo = "repo-a", unit = "XX.sln",
    profile = "Debug|x64", state = "running",
    started_at = "2026-12-05T22:19:18+09:00",
    progress = { percentage = 37 },
  }
  eq(status.line(data, nil, { running }), "… 索引 37%", "running statusline")
  local stale = vim.deepcopy(data)
  stale.repos[1].units[1].patterns[1].index.state = "stale"
  eq(status.line(stale), "XX Debug|x64 !索引", "stale statusline")
end

local function wait_for(predicate, timeout, what)
  local ok = vim.wait(timeout, predicate, 50)
  assert(ok, "timed out: " .. what)
end

-- The folder lazymsbuild's managed block points clangd at (`CompilationDatabase:` in the block).
local function managed_folder(config_path)
  local file = assert(io.open(config_path, "r"))
  local text = file:read("*a")
  file:close()
  local found = text:match("\n%s*CompilationDatabase:%s*([^\r\n]+)")
  assert(found, "no CompilationDatabase in the managed block of " .. config_path)
  return vim.trim(found)
end

local function integration_tests()
  local root = assert(vim.env.REPOPROBE_TEST_ROOT, "REPOPROBE_TEST_ROOT is required")
  local clangd = assert(vim.env.REPOPROBE_CLANGD, "REPOPROBE_CLANGD is required")
  local pattern_a = assert(vim.env.REPOPROBE_TEST_PATTERN_A, "REPOPROBE_TEST_PATTERN_A is required")
  local pattern_b = assert(vim.env.REPOPROBE_TEST_PATTERN_B, "REPOPROBE_TEST_PATTERN_B is required")
  local symbol = assert(vim.env.REPOPROBE_TEST_SYMBOL, "REPOPROBE_TEST_SYMBOL is required")
  local config_path = assert(vim.env.LAZYMSBUILD_CLANGD_CONFIG, "LAZYMSBUILD_CLANGD_CONFIG is required")
  -- vim.fs.find takes literal names, not globs: match the extension with a function.
  local file = vim.fs.find(function(name)
    return name:match("%.cpp$") or name:match("%.cc$") or name:match("%.cxx$") or name:match("%.c$")
      or name:match("%.hpp$") or name:match("%.h$")
  end, { path = root, type = "file", limit = 1 })[1]
  assert(file, "no C/C++ file in REPOPROBE_TEST_ROOT")
  vim.cmd.cd(vim.fn.fnameescape(root))
  vim.cmd.edit(vim.fn.fnameescape(file))

  local repoprobe = require("repoprobe")
  repoprobe.setup({
    cmd = "repoprobe",
    restart = function()
      for _, client in ipairs(vim.lsp.get_clients({ name = "clangd" })) do client:stop() end
      -- Start only when the old client is gone: vim.lsp.start reuses a live client with the same
      -- name and root, which would keep the previous pattern's clangd.
      local deadline = vim.uv.now() + 10000
      local function start_when_gone()
        if #vim.lsp.get_clients({ name = "clangd" }) > 0 and vim.uv.now() < deadline then
          vim.defer_fn(start_when_gone, 20)
          return
        end
        -- What clangd does with the real user config: read the managed block as it is now.
        local compile_dir = managed_folder(config_path)
        vim.lsp.start({
          name = "clangd",
          cmd = { clangd, "--compile-commands-dir=" .. compile_dir, "--background-index" },
          root_dir = root,
        }, { bufnr = vim.api.nvim_get_current_buf() })
      end
      start_when_gone()
    end,
  })
  wait_for(function() return repoprobe.status ~= nil end, 30000, "initial status")

  assert(require("repoprobe.path").repository(repoprobe.status), "current file repository was not found")
  local original_select = vim.ui.select

  local function pick(profile)
    vim.ui.select = function(items, _, callback)
      for _, item in ipairs(items) do
        if item.value and item.value.profile == profile then callback(item); return end
      end
      callback(nil)
    end
    local before = repoprobe.statusline()
    local _, was = require("repoprobe.status").active(require("repoprobe.path").repository(repoprobe.status))
    repoprobe.command({ "switch" })
    wait_for(function()
      local current = require("repoprobe.path").repository(repoprobe.status)
      local _, pattern = require("repoprobe.status").active(current)
      local busy = vim.tbl_contains(vim.tbl_map(function(job) return job.state end, repoprobe.jobs),
        "queued") or vim.tbl_contains(vim.tbl_map(function(job) return job.state end, repoprobe.jobs), "running")
      return pattern and pattern.profile == profile and not busy
    end, 180000, "switch to " .. profile)
    -- The sandbox may already be on this pattern (an earlier run): then the text stays, but shows it.
    if not (was and was.profile == profile) then
      assert(repoprobe.statusline() ~= before, "statusline did not change for " .. profile)
    end
    assert(repoprobe.statusline():find(profile, 1, true), "statusline does not show " .. profile)
  end

  pick(pattern_a)
  wait_for(function()
    return #vim.lsp.get_clients({ name = "clangd", bufnr = vim.api.nvim_get_current_buf() }) > 0
  end, 30000, "clangd start")
  vim.ui.select = original_select

  local function symbol_found()
    local clients = vim.lsp.get_clients({ name = "clangd", bufnr = vim.api.nvim_get_current_buf() })
    if #clients == 0 then return false end
    local replies = vim.lsp.buf_request_sync(
      vim.api.nvim_get_current_buf(), "workspace/symbol", { query = symbol }, 30000
    )
    for _, reply in pairs(replies or {}) do
      for _, item in ipairs(reply.result or {}) do
        if item.name == symbol then return true end
      end
    end
    return false
  end

  -- clangd loads the prepared index a few seconds after it starts.
  wait_for(symbol_found, 60000, "workspace/symbol finds " .. symbol .. " in pattern A")
  pick(pattern_b)
  -- Judge only once the clangd on pattern B's folder answers (no client at all is not an answer).
  local function serving(folder)
    for _, client in ipairs(vim.lsp.get_clients({ name = "clangd", bufnr = vim.api.nvim_get_current_buf() })) do
      if table.concat(client.config.cmd, " "):find(folder, 1, true) then return true end
    end
    return false
  end
  wait_for(function() return serving(managed_folder(config_path)) end, 30000, "clangd on pattern B's folder")
  vim.wait(5000) -- the prepared index loads within a few seconds
  assert(not symbol_found(), "workspace/symbol still finds " .. symbol .. " in pattern B")
end

local ok, message = xpcall(function()
  unit_tests()
  if vim.env.REPOPROBE_TEST_ROOT and vim.env.REPOPROBE_CLANGD then integration_tests() end
end, debug.traceback)

if ok then
  print("repoprobe.nvim: 単体テスト成功"
    .. (vim.env.REPOPROBE_TEST_ROOT and vim.env.REPOPROBE_CLANGD and "・統合テスト成功" or ""))
else
  io.stderr:write("repoprobe.nvim tests failed\n" .. tostring(message) .. "\n")
  vim.cmd("cq 1")
end
