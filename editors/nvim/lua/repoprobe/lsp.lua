local M = {}

local function finish_after_exit(client, config, buffers)
  local timer = (vim.uv or vim.loop).new_timer()
  timer:start(10, 10, vim.schedule_wrap(function()
    if vim.lsp.get_client_by_id(client.id) then return end
    timer:stop()
    timer:close()
    for _, bufnr in ipairs(buffers) do
      if vim.api.nvim_buf_is_valid(bufnr) then
        local ok, message = pcall(vim.lsp.start, vim.deepcopy(config), { bufnr = bufnr })
        if not ok then
          vim.notify("repoprobe: clangd を再起動できませんでした: " .. tostring(message), vim.log.levels.ERROR)
        end
      end
    end
  end))
end

function M.restart_clangd()
  for _, client in ipairs(vim.lsp.get_clients({ name = "clangd" })) do
    local config = vim.deepcopy(client.config)
    local buffers = vim.tbl_keys(client.attached_buffers)
    client:stop()
    finish_after_exit(client, config, buffers)
  end
end

return M
