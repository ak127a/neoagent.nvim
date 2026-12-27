local config = require("neoagent.config")

local M = {}

local job_id = nil
local next_req_id = 1
local pending = {}
local notification_handlers = {}
local stdout_buf = ""

function M.on_notification(fn)
  table.insert(notification_handlers, fn)
end

function M.is_running()
  return job_id ~= nil and vim.fn.jobwait({ job_id }, 0)[1] == -1
end

local function handle_line(line)
  if not line or line == "" then
    return
  end
  local ok, msg = pcall(vim.json.decode, line)
  if not ok or type(msg) ~= "table" then
    return
  end

  if msg.method then
    for _, handler in ipairs(notification_handlers) do
      vim.schedule(function()
        pcall(handler, msg.method, msg.params or {})
      end)
    end
    return
  end

  if msg.id ~= nil then
    local cb = pending[msg.id]
    pending[msg.id] = nil
    if cb then
      vim.schedule(function()
        if msg.error then
          cb(msg.error.message or "RPC error", nil)
        else
          cb(nil, msg.result)
        end
      end)
    end
  end
end

function M.start(on_ready)
  if M.is_running() then
    if on_ready then
      on_ready(nil)
    end
    return true
  end

  local bin = config.find_core_bin()
  if not bin then
    local msg = "neoagent-core binary not found. Run `./build.sh` inside neoagent.nvim to build it."
    if on_ready then
      on_ready(msg)
    end
    return false
  end

  stdout_buf = ""
  job_id = vim.fn.jobstart({ bin }, {
    rpc = false,
    on_stdout = function(_, data)
      if not data then
        return
      end
      for i, chunk in ipairs(data) do
        if i == 1 then
          stdout_buf = stdout_buf .. chunk
        else
          handle_line(stdout_buf)
          stdout_buf = chunk
        end
      end
    end,
    on_stderr = function(_, data)
      if not data then
        return
      end
      local joined = table.concat(data, "\n"):gsub("^%s+", ""):gsub("%s+$", "")
      if joined ~= "" and vim.env.NEOAGENT_DEBUG == "1" then
        vim.schedule(function()
          vim.notify("[neoagent-core] " .. joined, vim.log.levels.DEBUG)
        end)
      end
    end,
    on_exit = function(_, code)
      job_id = nil
      for id, cb in pairs(pending) do
        pending[id] = nil
        vim.schedule(function()
          cb("neoagent-core exited (code " .. tostring(code) .. ")", nil)
        end)
      end
    end,
  })

  if job_id <= 0 then
    job_id = nil
    if on_ready then
      on_ready("failed to start neoagent-core process")
    end
    return false
  end

  if on_ready then
    on_ready(nil)
  end
  return true
end

function M.stop()
  if M.is_running() then
    vim.fn.jobstop(job_id)
  end
  job_id = nil
end

function M.request(method, params, cb)
  if not M.is_running() then
    local ok = M.start()
    if not ok then
      if cb then
        cb("neoagent-core is not running (run ./build.sh first)", nil)
      end
      return
    end
  end

  local id = next_req_id
  next_req_id = next_req_id + 1
  if cb then
    pending[id] = cb
  end

  local payload = vim.json.encode({
    jsonrpc = "2.0",
    id = id,
    method = method,
    params = params or vim.empty_dict(),
  })
  vim.fn.chansend(job_id, payload .. "\n")
end

--- Synchronous request helper (used in tests or quick table/clipboard ops with timeout)
function M.request_sync(method, params, timeout_ms)
  local done = false
  local err_out = nil
  local res_out = nil
  M.request(method, params, function(err, res)
    err_out = err
    res_out = res
    done = true
  end)
  local ok = vim.wait(timeout_ms or 5000, function()
    return done
  end, 10)
  if not ok then
    return "RPC timeout for " .. method, nil
  end
  return err_out, res_out
end

return M
