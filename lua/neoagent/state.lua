local config = require("neoagent.config")

local M = {}

M.VERBOSITY_ORDER = { "low", "normal", "high" }

M.state = {
  initialized = false,
  launch_cwd = nil,
  tabpage = nil,
  transcript_buf = nil,
  transcript_win = nil,
  composer_buf = nil,
  composer_win = nil,
  header_buf = nil,
  header_win = nil,

  provider = "agy",
  model = "auto",
  auth_mode = "subscription",
  thinking_level = "High",
  verbosity = "normal",

  session = nil, -- { id, provider, external_id, model, cwd, title, auth_mode }
  providers_info = {},
  clipboard_caps = {},
  has_mmdc = false,

  -- Conversation turns:
  -- { id, role, text, thinking, tools = { {call_id, name, title, input_summary, input_full, output, diff, status, duration_ms} }, attachments = {}, usage = {} }
  turns = {},
  streaming_turn_id = nil,

  -- Pending composer attachments (e.g. pasted images)
  pending_attachments = {},

  -- Interactive foldable & copyable regions populated on every render pass:
  -- fold_overrides[fold_id] = true (expanded) | false (collapsed)
  fold_overrides = {},
  -- rendered_folds = { { id, start_line, end_line, expanded, kind, label } }
  rendered_folds = {},
  -- rendered_blocks = { { id, kind="table"|"mermaid"|"image"|"code"|"turn"|"tool", start_line, end_line, title, raw, html, gfm, image_path, width, height } }
  rendered_blocks = {},
  -- Cached async render results keyed by content hash
  table_cache = {},
  mermaid_cache = {},

  -- Token stats
  tokens = { input = 0, output = 0, cached = 0 },
  status_text = "Ready",
  spinner_idx = 1,

  -- Discovered ~/.agents/skills + <cwd>/.agents/skills
  skills = {},
  skills_dir = nil,

  -- Active structured todo list emitted by models/providers (agy plan, codex plan, deepseek update_todos)
  todos = {},
}

function M.reset_session(session, messages)
  M.state.session = session
  M.state.provider = session.provider or M.state.provider
  M.state.model = session.model or M.state.model
  M.state.auth_mode = session.auth_mode or M.state.auth_mode
  M.state.turns = {}
  M.state.todos = {}
  M.state.streaming_turn_id = nil
  M.state.fold_overrides = {}
  M.state.tokens = { input = 0, output = 0, cached = 0 }
  M.state.status_text = "Ready"

  if messages then
    for _, m in ipairs(messages) do
      table.insert(M.state.turns, {
        id = m.turn_id or m.id,
        role = m.role,
        text = m.content or "",
        thinking = m.thinking or "",
        tools = m.tool_calls or {},
        attachments = m.attachments or {},
      })
    end
  end
end

function M.cycle_verbosity()
  local cur = M.state.verbosity or config.options.verbosity or "normal"
  local idx = 1
  for i, v in ipairs(M.VERBOSITY_ORDER) do
    if v == cur then
      idx = i
      break
    end
  end
  local next_v = M.VERBOSITY_ORDER[(idx % #M.VERBOSITY_ORDER) + 1]
  M.state.verbosity = next_v
  -- Clear manual overrides when switching global verbosity so the new mode takes immediate effect
  M.state.fold_overrides = {}
  return next_v
end

function M.set_verbosity(level)
  for _, v in ipairs(M.VERBOSITY_ORDER) do
    if v == level then
      M.state.verbosity = level
      M.state.fold_overrides = {}
      return true
    end
  end
  return false
end

function M.is_fold_expanded(fold_id, kind)
  local override = M.state.fold_overrides[fold_id]
  if override ~= nil then
    return override
  end
  local v = M.state.verbosity
  if v == "high" then
    return true
  elseif v == "low" then
    return false
  else
    -- normal: diffs expanded? No, keep tool calls/thinking compactly collapsed with `+` until expanded,
    -- while keeping replies & tables/diagrams cleanly visible.
    if kind == "tool_group" or kind == "tool" or kind == "thinking" then
      return false
    end
    return true
  end
end

function M.toggle_fold_at_line(lnum)
  for _, f in ipairs(M.state.rendered_folds) do
    if lnum >= f.start_line and lnum <= f.end_line then
      local cur = M.is_fold_expanded(f.id, f.kind)
      M.state.fold_overrides[f.id] = not cur
      return true, f
    end
  end
  return false, nil
end

function M.find_block_at_line(lnum)
  -- Prefer most specific (smallest line span) block covering lnum
  local best = nil
  local best_span = math.huge
  for _, b in ipairs(M.state.rendered_blocks) do
    if lnum >= b.start_line and lnum <= b.end_line then
      local span = b.end_line - b.start_line
      if span < best_span then
        best = b
        best_span = span
      end
    end
  end
  return best
end

function M.find_turn(turn_id, role)
  for i = #M.state.turns, 1, -1 do
    local t = M.state.turns[i]
    if t.id == turn_id and (not role or t.role == role) then
      return t
    end
  end
  return nil
end

function M.short_session_id()
  local s = M.state.session
  if not s or not s.id then
    return "--------"
  end
  return s.id:sub(1, 8)
end

return M
