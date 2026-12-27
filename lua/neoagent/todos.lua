local config = require("neoagent.config")
local state_mod = require("neoagent.state")

local M = {}

local ns = vim.api.nvim_create_namespace("neoagent_todos")
local popup_state = { win = nil, buf = nil }

local function setup_highlights()
  vim.api.nvim_set_hl(0, "NeoAgentTodoDone", { link = "DiagnosticOk", default = true })
  vim.api.nvim_set_hl(0, "NeoAgentTodoActive", { link = "DiagnosticWarn", default = true })
  vim.api.nvim_set_hl(0, "NeoAgentTodoPending", { link = "Comment", default = true })
  vim.api.nvim_set_hl(0, "NeoAgentTodoHeader", { link = "Title", default = true })
end

function M.counts(items)
  local list = items or state_mod.state.todos or {}
  local total = #list
  local done = 0
  local active = nil
  local next_pending = nil

  for _, it in ipairs(list) do
    local st = (it.status or "pending"):lower()
    if st == "completed" or st == "done" then
      done = done + 1
    elseif st == "in_progress" and not active then
      active = it
    elseif not next_pending then
      next_pending = it
    end
  end
  return done, total, active, next_pending
end

--- Update active session's structured todo list (emitted by agy, codex, or deepseek).
function M.update(items)
  state_mod.state.todos = items or {}
  if popup_state.win and vim.api.nvim_win_is_valid(popup_state.win) then
    M.render_popup_contents()
  end
end

--- Minimal bottom-bar statusline string for the composer window.
--- Shows live todo progress + active task + `[gt]` shortcut whenever the model supplies todos.
function M.format_bottom_bar()
  local st = state_mod.state
  local done, total, active, next_pending = M.counts(st.todos)

  if total > 0 then
    local focus_text
    if done == total then
      focus_text = "All tasks completed ✓"
    elseif active then
      focus_text = "▸ " .. tostring(active.content or "")
    elseif next_pending then
      focus_text = "○ " .. tostring(next_pending.content or "")
    else
      focus_text = ""
    end
    if #focus_text > 48 then
      focus_text = focus_text:sub(1, 47) .. "…"
    end
    local safe_focus = focus_text:gsub("%%", "%%%%")
    return string.format("  ☑ Todos %d/%d · %s  %%=  [gt] expand todos  ", done, total, safe_focus)
  end

  local skills_count = #(st.skills or {})
  local skills_pill = skills_count > 0 and string.format(" · $skills:%d", skills_count) or ""
  return string.format("  %s (%s)%s  %%=  [gs] $skills · [gj] jump · [gv] verbosity  ", st.provider, st.auth_mode, skills_pill)
end

function M.close_popup()
  if popup_state.win and vim.api.nvim_win_is_valid(popup_state.win) then
    pcall(vim.api.nvim_win_close, popup_state.win, true)
  end
  popup_state.win = nil
  popup_state.buf = nil
end

function M.render_popup_contents()
  local buf = popup_state.buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end

  setup_highlights()

  local items = state_mod.state.todos or {}
  local done, total = M.counts(items)
  local pct = total > 0 and math.floor((done / total) * 100) or 0
  local bar_w = 24
  local filled = total > 0 and math.floor((done / total) * bar_w) or 0
  local bar = string.rep("█", filled) .. string.rep("░", bar_w - filled)

  local lines = {
    "",
    string.format("  [%s]  %d%%  (%d/%d completed)", bar, pct, done, total),
    "  " .. string.rep("─", 60),
  }
  local hls = {
    { 1, 0, -1, "NeoAgentTodoHeader" },
    { 2, 0, -1, "NeoAgentTodoPending" },
  }

  if #items == 0 then
    table.insert(lines, "  No active todos for this session yet.")
    table.insert(hls, { #lines - 1, 0, -1, "NeoAgentTodoPending" })
  else
    for idx, it in ipairs(items) do
      local status = (it.status or "pending"):lower()
      local icon, hl
      if status == "completed" or status == "done" then
        icon = "✓"
        hl = "NeoAgentTodoDone"
      elseif status == "in_progress" then
        icon = "▸"
        hl = "NeoAgentTodoActive"
      else
        icon = "○"
        hl = "NeoAgentTodoPending"
      end
      local pri = (it.priority == "high") and " [!]" or ""
      local text = string.format("  %s %d. %s%s", icon, idx, tostring(it.content or ""), pri)
      table.insert(lines, text)
      table.insert(hls, { #lines - 1, 2, 2 + #icon, hl })
      if status == "completed" or status == "done" then
        table.insert(hls, { #lines - 1, 2 + #icon, -1, "NeoAgentTodoPending" })
      elseif status == "in_progress" then
        table.insert(hls, { #lines - 1, 2 + #icon, -1, "NeoAgentTodoActive" })
      end
    end
  end

  table.insert(lines, "")
  table.insert(lines, "  [q / <Esc> / gt] close")
  table.insert(hls, { #lines - 1, 0, -1, "NeoAgentTodoPending" })

  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false

  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, h in ipairs(hls) do
    pcall(vim.api.nvim_buf_add_highlight, buf, ns, h[4], h[1], h[2], h[3])
  end
end

function M.open_popup()
  M.close_popup()

  local items = state_mod.state.todos or {}
  local done, total = M.counts(items)
  local ui_info = vim.api.nvim_list_uis()[1]
  local ew = ui_info and ui_info.width or vim.o.columns
  local eh = ui_info and ui_info.height or vim.o.lines
  local width = math.min(72, math.max(54, math.floor(ew * 0.6)))
  local height = math.min(20, math.max(7, #items + 6))

  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].filetype = "neoagent_todos"

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = math.max(1, math.floor((eh - height) / 2)),
    col = math.max(1, math.floor((ew - width) / 2)),
    style = "minimal",
    border = config.options.ui.border or "rounded",
    title = string.format(" Todos (%d/%d) ", done, total),
    title_pos = "center",
    zindex = 75,
  })
  vim.wo[win].cursorline = true

  popup_state.win = win
  popup_state.buf = buf
  M.render_popup_contents()

  local close = function()
    M.close_popup()
  end
  vim.keymap.set("n", "q", close, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "<Esc>", close, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", config.options.keymaps.toggle_todos or "gt", close, { buffer = buf, silent = true, nowait = true })
end

function M.toggle_popup()
  if popup_state.win and vim.api.nvim_win_is_valid(popup_state.win) then
    M.close_popup()
  else
    M.open_popup()
  end
end

return M
