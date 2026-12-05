local M = {}

function M.run(cmd, args, callback, opts)
  opts = opts or {}
  local command = vim.list_extend({ cmd }, args or {})
  vim.system(command, { text = true }, vim.schedule_wrap(function(result)
    local decoded
    local message = vim.trim(result.stderr ~= "" and result.stderr or result.stdout or "")
    if opts.json and (result.stdout or "") ~= "" then
      local ok, value = pcall(vim.json.decode, result.stdout)
      if ok then
        decoded = value
        if result.code ~= 0 and type(value) == "table" then
          message = value.message or value.error or message
        end
      elseif result.code == 0 then
        callback(false, nil, "CLI の JSON を読めませんでした: " .. tostring(value), result.code)
        return
      end
    end
    callback(result.code == 0, decoded or result.stdout or "", message, result.code)
  end))
end

return M
