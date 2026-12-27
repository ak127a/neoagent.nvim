local config = require("neoagent.config")
local state_mod = require("neoagent.state")
local rpc = require("neoagent.rpc")

local M = {}

function M.copy_session_id()
  local s = state_mod.state.session
  if not s or not s.id then
    vim.notify("NeoAgent: no active session", vim.log.levels.WARN)
    return
  end
  local sid = s.external_id or s.id
  pcall(vim.fn.setreg, "+", sid)
  pcall(vim.fn.setreg, '"', sid)
  rpc.request("clipboard/copy_rich", { kind = "text", content = sid }, function() end)
  vim.notify("Copied session ID: " .. sid, vim.log.levels.INFO)
end

function M.resume_by_id(session_id, provider, on_done)
  local cwd = state_mod.state.launch_cwd or vim.fn.getcwd()
  rpc.request("session/resume", {
    session_id = session_id,
    provider = provider or state_mod.state.provider,
    cwd = cwd,
  }, function(err, res)
    if err or not res then
      vim.notify("NeoAgent: failed to resume session: " .. tostring(err), vim.log.levels.ERROR)
      return
    end
    state_mod.reset_session(res.session, res.messages or {})
    local ui = require("neoagent.ui")
    ui.refresh()
    vim.notify(
      string.format("Resumed %s session %s", res.session.provider, res.session.id:sub(1, 8)),
      vim.log.levels.INFO
    )
    if on_done then
      on_done(res.session)
    end
  end)
end

function M.open_resume_picker(include_remote)
  local cwd = state_mod.state.launch_cwd or vim.fn.getcwd()
  rpc.request("session/list", {
    provider = "all",
    cwd = cwd,
    include_remote = include_remote == true,
  }, function(err, res)
    if err or not res then
      vim.notify("NeoAgent: could not list sessions: " .. tostring(err), vim.log.levels.ERROR)
      return
    end
    local sessions = res.sessions or {}
    if #sessions == 0 then
      vim.notify("NeoAgent: no saved sessions for this folder yet", vim.log.levels.INFO)
      return
    end

    local lines = {}
    for _, s in ipairs(sessions) do
      local sid = (s.id or ""):sub(1, 8)
      local ts = (s.updated_at or ""):sub(1, 16):gsub("T", " ")
      table.insert(
        lines,
        string.format(" %s  %-8s  %-16s  %s", sid, s.provider or "?", ts, s.title or "Untitled")
      )
    end

    local ui_info = vim.api.nvim_list_uis()[1]
    local editor_w = ui_info and ui_info.width or vim.o.columns
    local editor_h = ui_info and ui_info.height or vim.o.lines
    local width = math.min(92, math.max(58, math.floor(editor_w * 0.72)))
    local height = math.min(18, math.max(4, #lines))

    local buf = vim.api.nvim_create_buf(false, true)
    vim.bo[buf].bufhidden = "wipe"
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modifiable = false

    local win = vim.api.nvim_open_win(buf, true, {
      relative = "editor",
      width = width,
      height = height,
      row = math.max(1, math.floor((editor_h - height) / 2)),
      col = math.max(1, math.floor((editor_w - width) / 2)),
      style = "minimal",
      border = config.options.ui.border or "rounded",
      title = " Resume Session (<CR> open · y copy ID · q close) ",
      title_pos = "center",
      zindex = 70,
    })
    vim.wo[win].cursorline = true

    local function close()
      if vim.api.nvim_win_is_valid(win) then
        vim.api.nvim_win_close(win, true)
      end
    end

    vim.keymap.set("n", "<CR>", function()
      local idx = vim.api.nvim_win_get_cursor(win)[1]
      local target = sessions[idx]
      close()
      if target then
        M.resume_by_id(target.id, target.provider)
      end
    end, { buffer = buf, silent = true, nowait = true })

    vim.keymap.set("n", "y", function()
      local idx = vim.api.nvim_win_get_cursor(win)[1]
      local target = sessions[idx]
      if target then
        local sid = target.external_id or target.id
        pcall(vim.fn.setreg, "+", sid)
        rpc.request("clipboard/copy_rich", { kind = "text", content = sid }, function() end)
        vim.notify("Copied session ID: " .. sid, vim.log.levels.INFO)
      end
    end, { buffer = buf, silent = true, nowait = true })

    vim.keymap.set("n", "q", close, { buffer = buf, silent = true, nowait = true })
    vim.keymap.set("n", "<Esc>", close, { buffer = buf, silent = true, nowait = true })
  end)
end

function M.switch_provider(provider_name)
  local valid = { agy = true, codex = true, deepseek = true }
  local function apply(p)
    if not valid[p] then
      vim.notify("NeoAgent: supported providers are agy, codex, deepseek", vim.log.levels.ERROR)
      return
    end
    local pconf = (config.options.providers or {})[p] or {}
    local cwd = state_mod.state.launch_cwd or vim.fn.getcwd()
    rpc.request("session/create", {
      provider = p,
      model = pconf.model,
      auth_mode = pconf.auth_mode,
      cwd = cwd,
    }, function(err, session)
      if err or not session then
        vim.notify("NeoAgent: failed to switch provider: " .. tostring(err), vim.log.levels.ERROR)
        return
      end
      state_mod.reset_session(session, {})
      require("neoagent.ui").refresh()
      vim.notify(
        string.format("Switched to %s (%s · %s)", p, session.auth_mode, session.model),
        vim.log.levels.INFO
      )
    end)
  end

  if provider_name and provider_name ~= "" then
    apply(provider_name)
    return
  end

  local choices = {
    { id = "agy", label = "agy      — Google Antigravity / Gemini (official `agy acp`, subscription or API key)" },
    { id = "codex", label = "codex    — OpenAI Codex / ChatGPT Plan (official `codex app-server`)" },
    { id = "deepseek", label = "deepseek — DeepSeek API (`DEEPSEEK_API_KEY` + local workspace tools)" },
  }
  vim.ui.select(choices, {
    prompt = "Select Provider:",
    format_item = function(item)
      return item.label
    end,
  }, function(choice)
    if choice then
      apply(choice.id)
    end
  end)
end

function M.switch_model(model_name)
  local st = state_mod.state
  local function apply(m)
    st.model = m
    if st.session and st.session.id then
      st.session.model = m
      rpc.request("session/set_model", { session_id = st.session.id, model = m }, function() end)
    end
    require("neoagent.ui").refresh_chrome()
    vim.notify("Model set to " .. m, vim.log.levels.INFO)
  end

  if model_name and model_name ~= "" then
    apply(model_name)
    return
  end

  rpc.request("provider/models", {
    provider = st.provider,
    cwd = st.launch_cwd or vim.fn.getcwd(),
  }, function(err, res)
    local models = (not err and res and res.models) or {}
    if #models == 0 then
      vim.notify("NeoAgent: no models returned for " .. tostring(st.provider), vim.log.levels.WARN)
      return
    end
    vim.ui.select(models, { prompt = "Select Model (" .. st.provider .. "):" }, function(choice)
      if choice then
        apply(choice)
      end
    end)
  end)
end

return M
