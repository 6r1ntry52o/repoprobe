local cli = require("repoprobe.cli")
local lsp = require("repoprobe.lsp")
local path = require("repoprobe.path")
local select = require("repoprobe.select")
local status = require("repoprobe.status")

local M = {
  config = { cmd = "repoprobe", restart = nil, auto_fix = true },
  status = nil,
  jobs = {},
}

local augroup
local timer
local polling = false
local refreshing = false
local refresh_pending = false
local last_refresh = 0
local interval = 1000

local function notify(message, level)
  if type(message) == "string" and message ~= "" then
    vim.notify("repoprobe: " .. message, level or vim.log.levels.INFO)
  end
end

local function active(jobs)
  for _, job in ipairs(jobs or {}) do
    if job.state == "queued" or job.state == "running" then return true end
  end
  return false
end

local function replace_jobs(jobs)
  M.jobs = jobs or {}
  if M.status then M.status.jobs = M.jobs end
end

local function stop_timer()
  if timer then
    timer:stop()
    timer:close()
    timer = nil
  end
end

local poll
poll = function()
  if polling then return end
  polling = true
  cli.run(M.config.cmd, { "jobs", "--json" }, function(ok, jobs, message)
    polling = false
    if not ok then
      notify(message, vim.log.levels.ERROR)
      return
    end
    replace_jobs(jobs)
    if active(jobs) then
      return
    end
    stop_timer()
    M.refresh()
  end, { json = true })
end

local function sync_timer()
  if not active(M.jobs) then
    stop_timer()
    return
  end
  if timer then return end
  timer = (vim.uv or vim.loop).new_timer()
  timer:start(interval, interval, vim.schedule_wrap(poll))
end

function M.statusline()
  return M.status and status.line(M.status, nil, M.jobs) or ""
end

local fixed = {}

-- The automatic upkeep, once per repository and session: `repoprobe fix` in the background
-- (database, mirror, index) for the repository of the current buffer.
local function auto_fix()
  if not M.config.auto_fix or not M.status then return end
  local repo = require("repoprobe.path").repository(M.status)
  if not repo or fixed[repo.id] then return end
  fixed[repo.id] = true
  cli.run(M.config.cmd, { "fix", "--repo", repo.path, "--trigger", "open", "--detach" }, function() end)
end

local function finish_refresh(ok, value, message)
  refreshing = false
  if ok then
    local parsed_ok, parsed = pcall(status.parse, value)
    if parsed_ok then
      M.status = parsed
      replace_jobs(parsed.jobs or {})
      sync_timer()
      auto_fix()
    else
      notify(parsed, vim.log.levels.ERROR)
    end
  else
    notify(message, vim.log.levels.ERROR)
  end
  if refresh_pending then
    refresh_pending = false
    M.refresh()
  end
end

function M.refresh()
  local now = (vim.uv or vim.loop).now()
  local wait = interval - (now - last_refresh)
  if refreshing then
    refresh_pending = true
    return
  end
  if wait > 0 then
    if not refresh_pending then
      refresh_pending = true
      vim.defer_fn(function()
        refresh_pending = false
        M.refresh()
      end, wait)
    end
    return
  end
  refreshing = true
  last_refresh = now
  cli.run(M.config.cmd, { "status", "--json" }, finish_refresh, { json = true })
end

local function merge_job(job)
  local found = false
  for index, old in ipairs(M.jobs) do
    if old.id == job.id then M.jobs[index] = job; found = true; break end
  end
  if not found then table.insert(M.jobs, job) end
  if M.status then M.status.jobs = M.jobs end
  sync_timer()
end

local function restart()
  if M.config.restart then M.config.restart() else lsp.restart_clangd() end
end

local function execute(operation, ref)
  local args = { operation, ref.repo, ref.unit, ref.profile, "--json" }
  if operation == "switch" then table.insert(args, 5, "--prepare") end
  cli.run(M.config.cmd, args, function(ok, value, message)
    if not ok then
      notify(message, vim.log.levels.ERROR)
      return
    end
    if operation == "switch" then
      replace_jobs(value.jobs or M.jobs)
      if value.published == false and value.message then notify(value.message) end
      restart()
    elseif type(value) == "table" and value.id then
      merge_job(value)
    end
    sync_timer()
    M.refresh()
  end, { json = true })
end

local function current_pattern()
  local repo = path.repository(M.status)
  if not repo then
    notify("今のファイルは登録したリポジトリにありません", vim.log.levels.ERROR)
    return
  end
  local unit, pattern = status.active(repo)
  if not unit or not pattern then
    notify("今のパターンがありません", vim.log.levels.ERROR)
    return
  end
  return { repo = repo.id, unit = unit.path, profile = pattern.profile }
end

local function switch_pattern()
  local repo = path.repository(M.status)
  if not repo then
    notify("今のファイルは登録したリポジトリにありません", vim.log.levels.ERROR)
    return
  end
  select.choose(select.pattern_items(repo, M.jobs), "パターンを選ぶ", function(ref)
    if ref then execute("switch", ref) end
  end)
end

local function list_jobs()
  cli.run(M.config.cmd, { "jobs", "--json" }, function(ok, jobs, message)
    if not ok then notify(message, vim.log.levels.ERROR); return end
    replace_jobs(jobs)
    sync_timer()
    if #jobs == 0 then notify("最近のジョブはありません"); return end
    local lines = { "ジョブ:" }
    for _, job in ipairs(jobs) do
      local detail = job.state == "queued" and "待ち"
        or (job.state == "running" and status.job_progress(job))
        or (job.state == "succeeded" and "✓")
        or (job.state == "failed" and ("✕ " .. (job.error or "")))
        or "中止"
      table.insert(lines, string.format("%s  %s  %s  %s", job.repo, job.unit, job.profile, detail))
    end
    vim.notify(table.concat(lines, "\n"), vim.log.levels.INFO)
  end, { json = true })
end

local function cancel_job()
  cli.run(M.config.cmd, { "jobs", "--json" }, function(ok, jobs, message)
    if not ok then notify(message, vim.log.levels.ERROR); return end
    replace_jobs(jobs)
    sync_timer()
    local choices = {}
    for _, job in ipairs(jobs) do
      if job.state == "queued" or job.state == "running" then
        table.insert(choices, {
          label = string.format("%s  %s  %s  %s", job.repo, job.unit, job.profile, job.kind),
          value = job.id,
        })
      end
    end
    if #choices == 0 then notify("止められるジョブはありません"); return end
    select.choose(choices, "ジョブを中止", function(id)
      if id then
        cli.run(M.config.cmd, { "cancel", id, "--json" }, function(cancel_ok, _, cancel_message)
          if not cancel_ok then notify(cancel_message, vim.log.levels.ERROR); return end
          M.refresh()
        end, { json = true })
      end
    end)
  end, { json = true })
end

function M.command(args)
  local operation = args[1]
  if operation == "switch" then switch_pattern(); return end
  if vim.tbl_contains({ "db", "build", "index" }, operation) then
    local ref = current_pattern()
    if ref then execute(operation, ref) end
    return
  end
  if operation == "jobs" then list_jobs(); return end
  if operation == "cancel" then cancel_job(); return end
  notify("使い方: Repoprobe switch|db|build|index|jobs|cancel", vim.log.levels.ERROR)
end

function M.complete(arglead, cmdline, cursorpos)
  local before = vim.trim(cmdline:sub(1, cursorpos))
  if before:find("%s") and vim.trim(before:sub(before:find("%s") + 1)) ~= arglead then return {} end
  return vim.tbl_filter(function(item) return item:sub(1, #arglead) == arglead end,
    { "switch", "db", "build", "index", "jobs", "cancel" })
end

function M.setup(opts)
  opts = opts or {}
  M.config = vim.tbl_deep_extend("force", M.config, opts)
  assert(type(M.config.cmd) == "string" and M.config.cmd ~= "", "repoprobe.cmd must be a string")
  assert(M.config.restart == nil or type(M.config.restart) == "function", "repoprobe.restart must be a function")
  assert(type(M.config.auto_fix) == "boolean", "repoprobe.auto_fix must be a boolean")
  augroup = augroup or vim.api.nvim_create_augroup("repoprobe", { clear = true })
  vim.api.nvim_create_autocmd({ "BufEnter", "DirChanged" }, { group = augroup, callback = M.refresh })
  vim.api.nvim_create_user_command("Repoprobe", function(command) M.command(command.fargs) end, {
    nargs = 1,
    complete = M.complete,
  })
  M.refresh()
end

return M
