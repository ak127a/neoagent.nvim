local config = require("neoagent.config")
local state_mod = require("neoagent.state")
local rpc = require("neoagent.rpc")
local ui = require("neoagent.ui")
local jump = require("neoagent.jump")
local sessions = require("neoagent.sessions")
local integrations = require("neoagent.integrations")
local graphics = require("neoagent.graphics")
local skills = require("neoagent.skills")
local todos = require("neoagent.todos")

local M = {}

function M.setup(opts)
  config.setup(opts)
  state_mod.state.verbosity = config.options.verbosity or "normal"
  state_mod.state.provider = config.options.provider or "agy"
end

function M.open(opts)
  ui.open(opts)
end

function M.close()
  ui.close()
end

function M.toggle(opts)
  local st = state_mod.state
  if st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
    ui.close()
  else
    ui.open(opts)
  end
end

function M.resume(session_id)
  if session_id and session_id ~= "" then
    if not (state_mod.state.transcript_win and vim.api.nvim_win_is_valid(state_mod.state.transcript_win)) then
      ui.open({ resume_id = session_id })
    else
      sessions.resume_by_id(session_id)
    end
  else
    sessions.open_resume_picker(true)
  end
end

function M.jump()
  jump.open_picker()
end

function M.skills()
  skills.open_picker({ replace_dollar = false, return_insert = true })
end

function M.todos()
  todos.toggle_popup()
end

function M.verbosity(level)
  if level and level ~= "" then
    if not state_mod.set_verbosity(level) then
      vim.notify("NeoAgent: verbosity must be low, normal, or high", vim.log.levels.ERROR)
      return
    end
  else
    state_mod.cycle_verbosity()
  end
  ui.refresh()
  vim.notify("NeoAgent verbosity: " .. state_mod.state.verbosity, vim.log.levels.INFO)
end

function M.copy_session_id()
  sessions.copy_session_id()
end

function M.paste_image()
  integrations.paste_image_attachment(function()
    ui.refresh_chrome()
  end)
end

function M.switch_provider(provider)
  sessions.switch_provider(provider)
end

function M.switch_model(model)
  sessions.switch_model(model)
end

function M.open_neogit()
  integrations.open_neogit()
end

function M.status()
  rpc.request("initialize", { cwd = state_mod.state.launch_cwd or vim.fn.getcwd() }, function(err, info)
    if err or not info then
      vim.notify("NeoAgent core unavailable: " .. tostring(err), vim.log.levels.ERROR)
      return
    end
    local cap = graphics.detect()
    local lines = {
      "NeoAgent Status",
      "───────────────",
      "Core version : " .. tostring(info.version),
      "Graphics     : " .. (cap.supported and ("Kitty protocol (" .. cap.reason .. ")") or ("Disabled (" .. cap.reason .. ")")),
      "Clipboard    : " .. tostring(info.clipboard and info.clipboard.backend or "unknown"),
      "Mermaid CLI  : " .. (info.mermaid_cli and "installed (PNG + Unicode)" or "not found (using fast Rust Unicode fallback)"),
      "Skills dir   : " .. tostring(info.skills_dir or "~/.agents/skills") .. " (" .. tostring(info.skills_count or 0) .. " discovered)",
      "",
      "Providers:",
    }
    for _, p in ipairs(info.providers or {}) do
      table.insert(
        lines,
        string.format(
          "  %-9s [%s] %s — %s",
          p.id,
          p.auth_ready and "ready" or "setup needed",
          p.protocol,
          p.status_detail
        )
      )
    end
    vim.notify(table.concat(lines, "\n"), vim.log.levels.INFO)
  end)
end

return M
