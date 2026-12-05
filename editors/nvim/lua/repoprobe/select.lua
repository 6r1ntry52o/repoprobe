local status = require("repoprobe.status")

local M = {}

local function missing(value)
  return value == nil or value == vim.NIL
end

function M.repo_items(status_value)
  local items = {}
  for _, repo in ipairs((status_value and status_value.repos) or {}) do
    table.insert(items, { label = repo.path, value = repo.id, repo = repo })
  end
  return items
end

local function pattern_description(pattern, job)
  if job and job.kind == "index" then return "… 索引 " .. status.job_progress(job) end
  if missing(pattern.db) then return "- DB 無し" end
  if missing(pattern.index) then return "- 索引 無し" end
  return pattern.index.state == "stale" and "! 索引 古い" or "✓ 索引 済"
end

function M.pattern_items(repo, jobs, now)
  local items = {}
  for _, unit in ipairs((repo and repo.units) or {}) do
    local patterns = vim.deepcopy(unit.patterns or {})
    table.sort(patterns, function(left, right)
      if left.configuration:lower() == right.configuration:lower() then
        return left.platform:lower() < right.platform:lower()
      end
      return left.configuration:lower() < right.configuration:lower()
    end)
    for _, pattern in ipairs(patterns) do
      if pattern.policy ~= "hidden" and pattern.policy ~= "excluded" then
        local job
        for _, candidate in ipairs(jobs or {}) do
          if candidate.repo == repo.id and candidate.unit == unit.path
              and candidate.profile == pattern.profile
              and (candidate.state == "queued" or candidate.state == "running") then
            job = candidate
            break
          end
        end
        table.insert(items, {
          label = (pattern.active and "▶ " or "  ")
            .. require("repoprobe.path").basename(unit.path) .. "  " .. pattern.profile,
          description = pattern_description(pattern, job),
          value = { repo = repo.id, unit = unit.path, profile = pattern.profile },
        })
      end
    end
  end
  return items
end

function M.choose(items, prompt, callback)
  if #items == 0 then
    callback(nil)
    return
  end
  vim.ui.select(items, {
    prompt = prompt,
    format_item = function(item)
      return item.label .. (item.description and ("  " .. item.description) or "")
    end,
  }, function(item) callback(item and item.value or nil) end)
end

return M
