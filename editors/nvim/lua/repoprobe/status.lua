local path = require("repoprobe.path")

local M = {}

local function missing(value)
  return value == nil or value == vim.NIL
end

function M.parse(text)
  local value = text
  if type(text) == "string" then
    local ok, decoded = pcall(vim.json.decode, text)
    if not ok then error("invalid status JSON: " .. tostring(decoded)) end
    value = decoded
  end
  if type(value) ~= "table" or value.format_version ~= 1 then
    error("unsupported format_version: " .. tostring(value and value.format_version))
  end
  if type(value.generated_at) ~= "string" or type(value.repos) ~= "table"
      or type(value.workspaces) ~= "table" or type(value.orphans) ~= "table" then
    error("invalid status object")
  end
  return value
end

function M.active(repo)
  for _, unit in ipairs((repo and repo.units) or {}) do
    for _, pattern in ipairs(unit.patterns or {}) do
      if pattern.active then return unit, pattern end
    end
  end
end

local function active_job(jobs, repo_id)
  for _, job in ipairs(jobs or {}) do
    if job.repo == repo_id and (job.state == "queued" or job.state == "running") then return job end
  end
end

local function elapsed(job, now)
  local start = job.started_at or job.created_at
  if not start then return "0:00" end
  local y, m, d, h, min, sec = start:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)T(%d%d):(%d%d):(%d%d)")
  if not y then return "0:00" end
  local epoch = os.time({ year = y, month = m, day = d, hour = h, min = min, sec = sec })
  local seconds = math.max(0, (now and math.floor(now / 1000) or os.time()) - epoch)
  return string.format("%d:%02d", math.floor(seconds / 60), seconds % 60)
end

function M.job_progress(job, now)
  if job.state == "queued" then return "待ち" end
  local percentage = job.progress and job.progress.percentage
  return percentage and (tostring(math.floor(percentage)) .. "%") or elapsed(job, now)
end

function M.line(status_value, query, jobs, now)
  local repo = path.repository(status_value, query)
  if not repo then return "" end
  local job = active_job(jobs or (status_value and status_value.jobs), repo.id)
  if job then
    local kind = job.kind == "db" and "DB" or job.kind == "build" and "ビルド" or "索引"
    return "… " .. kind .. " " .. M.job_progress(job, now)
  end
  local unit, pattern = M.active(repo)
  if not unit or not pattern then return "" end
  local index = pattern.index
  local mark = missing(index) and "-索引" or index.state == "stale" and "!索引" or "✓索引"
  local unit_name = path.basename(unit.path):gsub("%.slnx?$", "")
  return string.format("%s %s %s", unit_name, pattern.profile, mark)
end

return M
