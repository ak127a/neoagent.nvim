local config = require("neoagent.config")
local state_mod = require("neoagent.state")
local rpc = require("neoagent.rpc")
local renderer = require("neoagent.renderer")
local graphics = require("neoagent.graphics")
local jump = require("neoagent.jump")
local sessions = require("neoagent.sessions")
local integrations = require("neoagent.integrations")
local skills = require("neoagent.skills")
local todos = require("neoagent.todos")

local M = {}

local render_scheduled = false
local handlers_registered = false

local function schedule_render()
  if render_scheduled then
    return
  end
  render_scheduled = true
  vim.defer_fn(function()
    render_scheduled = false
    renderer.render()
    M.refresh_chrome()
  end, 16)
end

function M.refresh_chrome()
  local st = state_mod.state
  if st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
    local tok = ""
    if config.options.ui.show_tokens and (st.tokens.input > 0 or st.tokens.output > 0) then
      tok = string.format(" · %din/%dout", st.tokens.input, st.tokens.output)
    end
    local cwd_short = vim.fn.fnamemodify(st.launch_cwd or vim.fn.getcwd(), ":t")
    local bar = string.format(
      "  ◆ %s (%s) · %s · %s  %%=  v:%s · id:%s%s · %s  ",
      st.provider,
      st.auth_mode,
      st.model,
      cwd_short,
      st.verbosity,
      state_mod.short_session_id(),
      tok,
      st.status_text or "Ready"
    )
    pcall(function()
      vim.wo[st.transcript_win].winbar = bar
    end)
  end

  if st.composer_win and vim.api.nvim_win_is_valid(st.composer_win) then
    local att_str = ""
    if #st.pending_attachments > 0 then
      local chips = {}
      for i, a in ipairs(st.pending_attachments) do
        local d = (a.width and a.height) and string.format(" %dx%d", a.width, a.height) or ""
        table.insert(chips, string.format("[img:%d%s]", i, d))
      end
      att_str = "  " .. table.concat(chips, " ")
    end
    local hint = config.options.ui.show_hints
        and "  <CR>/<C-s> send · $ skill · <C-v> paste-img · <C-k> transcript · gt todos"
      or ""
    local bar = string.format("  ▸ Prompt%s%%=%s  ", att_str, hint)
    pcall(function()
      vim.wo[st.composer_win].winbar = bar
      vim.wo[st.composer_win].statusline = todos.format_bottom_bar()
    end)
  end
end

function M.refresh()
  renderer.render()
  M.refresh_chrome()
end

local function show_permission_modal(params)
  local req_id = params.request_id
  local title = params.title or "Permission Request"
  local desc = params.description or ""
  local cmd = params.command
  local diff = params.diff

  local lines = {
    "",
    "  " .. title .. " (" .. tostring(params.provider or "agent") .. ")",
    "  " .. string.rep("─", 56),
  }
  if cmd and cmd ~= "" then
    table.insert(lines, "  Command: " .. cmd)
  end
  if desc ~= "" and desc ~= cmd then
    for _, l in ipairs(vim.split(desc, "\n", { plain = true })) do
      table.insert(lines, "  " .. l)
    end
  end
  if diff and diff ~= "" then
    table.insert(lines, "")
    for i, dl in ipairs(vim.split(diff, "\n", { plain = true })) do
      if i > 20 then
        table.insert(lines, "  … (diff truncated)")
        break
      end
      table.insert(lines, "  " .. dl)
    end
  end
  table.insert(lines, "")
  table.insert(lines, "  [a] Allow once    [s] Allow for session    [d / <Esc>] Deny")

  local ui = vim.api.nvim_list_uis()[1]
  local ew = ui and ui.width or vim.o.columns
  local eh = ui and ui.height or vim.o.lines
  local w = math.min(82, math.max(62, math.floor(ew * 0.65)))
  local h = math.min(24, math.max(8, #lines + 1))

  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = w,
    height = h,
    row = math.max(1, math.floor((eh - h) / 2)),
    col = math.max(1, math.floor((ew - w) / 2)),
    style = "minimal",
    border = config.options.ui.border or "rounded",
    title = " Approve Action ",
    title_pos = "center",
    zindex = 90,
  })

  local responded = false
  local function respond(decision)
    if responded then
      return
    end
    responded = true
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
    rpc.request("permission/respond", {
      request_id = req_id,
      decision = decision,
    }, function() end)
  end

  vim.keymap.set("n", "a", function() respond("allow") end, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "y", function() respond("allow") end, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "s", function() respond("allow_session") end, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "d", function() respond("deny") end, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "n", function() respond("deny") end, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "<Esc>", function() respond("deny") end, { buffer = buf, silent = true, nowait = true })
end

local function ensure_notification_handlers()
  if handlers_registered then
    return
  end
  handlers_registered = true

  rpc.on_notification(function(method, params)
    local st = state_mod.state
    if not st.session or (params.session_id and params.session_id ~= st.session.id) then
      if method ~= "provider/notice" then
        return
      end
    end

    if method == "turn/started" then
      st.streaming_turn_id = params.turn_id
      st.status_text = "Streaming…"
      local existing = state_mod.find_turn(params.turn_id, "assistant")
      if not existing then
        table.insert(st.turns, {
          id = params.turn_id,
          role = "assistant",
          text = "",
          thinking = "",
          tools = {},
          attachments = {},
        })
      end
      schedule_render()
    elseif method == "turn/delta" then
      local t = state_mod.find_turn(params.turn_id, "assistant")
      if not t then
        t = { id = params.turn_id, role = "assistant", text = "", thinking = "", tools = {}, attachments = {} }
        table.insert(st.turns, t)
      end
      if params.kind == "thinking" then
        t.thinking = (t.thinking or "") .. (params.delta or "")
      else
        t.text = (t.text or "") .. (params.delta or "")
      end
      schedule_render()
    elseif method == "tool/started" then
      local t = state_mod.find_turn(params.turn_id, "assistant")
      if t then
        table.insert(t.tools, {
          call_id = params.call_id,
          name = params.name,
          title = params.title or params.name,
          input_summary = params.input_summary or "",
          input_full = params.input_full or "",
          output = "",
          diff = nil,
          status = "running",
          duration_ms = 0,
        })
        st.status_text = "Running " .. tostring(params.title or params.name)
        schedule_render()
      end
    elseif method == "tool/output" then
      local t = state_mod.find_turn(params.turn_id, "assistant")
      if t then
        for _, tc in ipairs(t.tools) do
          if tc.call_id == params.call_id then
            if params.output then
              tc.output = params.output
            end
            if params.diff then
              tc.diff = params.diff
            end
            break
          end
        end
        schedule_render()
      end
    elseif method == "tool/completed" then
      local t = state_mod.find_turn(params.turn_id, "assistant")
      if t then
        for _, tc in ipairs(t.tools) do
          if tc.call_id == params.call_id then
            tc.status = params.status or "ok"
            if params.output then
              tc.output = params.output
            end
            if params.diff then
              tc.diff = params.diff
            end
            tc.duration_ms = params.duration_ms or 0
            break
          end
        end
        st.status_text = "Streaming…"
        schedule_render()
      end
    elseif method == "turn/usage" then
      st.tokens.input = (st.tokens.input or 0) + (params.input_tokens or 0)
      st.tokens.output = (st.tokens.output or 0) + (params.output_tokens or 0)
      st.tokens.cached = (st.tokens.cached or 0) + (params.cached_tokens or 0)
      M.refresh_chrome()
    elseif method == "turn/todos" then
      todos.update(params.items or {})
      M.refresh_chrome()
    elseif method == "skills/invoked" then
      local names = {}
      for _, s in ipairs(params.skills or {}) do
        if s.name then
          table.insert(names, "$" .. s.name)
        end
      end
      if #names > 0 then
        vim.notify("Invoked skill: " .. table.concat(names, ", "), vim.log.levels.INFO)
      end
    elseif method == "turn/completed" then
      st.streaming_turn_id = nil
      if params.status == "error" then
        st.status_text = "Error"
        local err_msg = params.error or "Unknown provider error"
        local t = state_mod.find_turn(params.turn_id, "assistant")
        if t then
          t.text = (t.text or "") .. "\n\n> Error: " .. err_msg
        end
        vim.notify("NeoAgent: " .. err_msg, vim.log.levels.ERROR)
      elseif params.status == "cancelled" then
        st.status_text = "Cancelled"
      else
        st.status_text = "Ready"
      end
      renderer.render()
      M.refresh_chrome()
    elseif method == "permission/request" then
      st.status_text = "Waiting for approval…"
      M.refresh_chrome()
      show_permission_modal(params)
    elseif method == "provider/notice" then
      local lvl = params.level == "error" and vim.log.levels.ERROR
        or (params.level == "warn" and vim.log.levels.WARN or vim.log.levels.INFO)
      vim.notify("[" .. tostring(params.provider or "neoagent") .. "] " .. tostring(params.message or ""), lvl)
    end
  end)
end

local function handle_transcript_click_or_enter(is_mouse)
  local st = state_mod.state
  if is_mouse then
    local mouse = vim.fn.getmousepos()
    if mouse and mouse.winid == st.transcript_win and mouse.line and mouse.line > 0 then
      pcall(vim.api.nvim_win_set_cursor, st.transcript_win, { mouse.line, math.max(0, (mouse.column or 1) - 1) })
    end
  end
  if not st.transcript_win or not vim.api.nvim_win_is_valid(st.transcript_win) then
    return
  end
  local lnum = vim.api.nvim_win_get_cursor(st.transcript_win)[1]
  local line_text = vim.api.nvim_buf_get_lines(st.transcript_buf, lnum - 1, lnum, false)[1] or ""

  -- 1. Clicked/pressed <CR> on a foldable `+` / `−` header line
  for _, f in ipairs(st.rendered_folds or {}) do
    if lnum == f.start_line then
      state_mod.toggle_fold_at_line(lnum)
      renderer.render()
      return
    end
  end

  -- 2. Clicked on a `[gy: copy ...]` action header
  if is_mouse and line_text:find("gy:", 1, true) then
    local blk = state_mod.find_block_at_line(lnum)
    if blk then
      integrations.copy_block(blk, true)
      return
    end
  end

  -- 3. Clicked or pressed <CR> on an Image or Mermaid diagram -> open enlarged popup!
  local blk = state_mod.find_block_at_line(lnum)
  if blk and (blk.kind == "image" or blk.kind == "mermaid") then
    graphics.open_image_popup(blk)
    return
  end

  -- 4. Otherwise if inside a fold body, toggle fold on <CR>
  if not is_mouse then
    local toggled = state_mod.toggle_fold_at_line(lnum)
    if toggled then
      renderer.render()
    end
  end
end

function M.send_from_composer()
  local st = state_mod.state
  if not st.composer_buf or not vim.api.nvim_buf_is_valid(st.composer_buf) then
    return
  end
  local lines = vim.api.nvim_buf_get_lines(st.composer_buf, 0, -1, false)
  local text = vim.trim(table.concat(lines, "\n"))
  local attachments = vim.deepcopy(st.pending_attachments)

  if text == "" and #attachments == 0 then
    return
  end

  -- Clear composer and attachments immediately for snappy feel
  vim.api.nvim_buf_set_lines(st.composer_buf, 0, -1, false, { "" })
  st.pending_attachments = {}
  M.refresh_chrome()

  -- Support quick inline slash commands right inside composer
  if text:sub(1, 1) == "/" then
    local cmd, arg = text:match("^/(%S+)%s*(.*)$")
    if cmd == "verbosity" then
      if arg ~= "" then
        state_mod.set_verbosity(arg)
      else
        state_mod.cycle_verbosity()
      end
      M.refresh()
      return
    elseif cmd == "jump" then
      jump.open_picker()
      return
    elseif cmd == "skills" then
      skills.open_picker({ replace_dollar = false, return_insert = true })
      return
    elseif cmd == "todos" then
      todos.toggle_popup()
      return
    elseif cmd == "resume" then
      sessions.open_resume_picker(true)
      return
    elseif cmd == "copy-id" or cmd == "id" then
      sessions.copy_session_id()
      return
    elseif cmd == "provider" then
      sessions.switch_provider(arg)
      return
    elseif cmd == "model" then
      sessions.switch_model(arg)
      return
    elseif cmd == "git" or cmd == "neogit" then
      integrations.open_neogit()
      return
    end
  end

  M.send_prompt(text, attachments)
end

function M.send_prompt(text, attachments)
  local st = state_mod.state
  local function dispatch(session)
    local optimistic_turn = "local_" .. tostring(vim.loop.hrtime())
    table.insert(st.turns, {
      id = optimistic_turn,
      role = "user",
      text = text,
      thinking = "",
      tools = {},
      attachments = attachments or {},
    })
    st.status_text = "Sending…"
    renderer.render()
    M.refresh_chrome()

    local pconf = (config.options.providers or {})[session.provider] or {}
    rpc.request("session/prompt", {
      session_id = session.id,
      text = text,
      attachments = attachments or {},
      model = st.model,
      thinking_level = pconf.thinking_level or st.thinking_level,
    }, function(err)
      if err then
        st.status_text = "Error"
        M.refresh_chrome()
        vim.notify("NeoAgent send error: " .. tostring(err), vim.log.levels.ERROR)
      end
    end)
  end

  if st.session and st.session.id then
    dispatch(st.session)
  else
    local pconf = (config.options.providers or {})[st.provider] or {}
    rpc.request("session/create", {
      provider = st.provider,
      model = pconf.model or st.model,
      auth_mode = pconf.auth_mode or st.auth_mode,
      cwd = st.launch_cwd or vim.fn.getcwd(),
    }, function(err, session)
      if err or not session then
        vim.notify("NeoAgent: failed to create session: " .. tostring(err), vim.log.levels.ERROR)
        return
      end
      st.session = session
      dispatch(session)
    end)
  end
end

function M.cancel_turn()
  local st = state_mod.state
  if st.session and st.session.id and st.streaming_turn_id then
    rpc.request("session/cancel", { session_id = st.session.id }, function() end)
    st.status_text = "Cancelling…"
    M.refresh_chrome()
  end
end

local function setup_transcript_keymaps(buf)
  local km = config.options.keymaps
  local map = function(mode, lhs, rhs, desc)
    if lhs and lhs ~= "" then
      vim.keymap.set(mode, lhs, rhs, { buffer = buf, silent = true, nowait = true, desc = desc })
    end
  end

  -- Notice: we intentionally NEVER map `<leader>gg` so user's existing Neogit map works natively!
  map("n", km.toggle_fold, function()
    local lnum = vim.api.nvim_win_get_cursor(0)[1]
    if state_mod.toggle_fold_at_line(lnum) then
      renderer.render()
    end
  end, "NeoAgent: toggle fold (+ / −)")

  map("n", km.open_popup, function()
    handle_transcript_click_or_enter(false)
  end, "NeoAgent: expand fold or zoom image/diagram")

  map("n", "<LeftMouse>", function()
    handle_transcript_click_or_enter(true)
  end, "NeoAgent: click + fold, copy pill, or zoom image")

  map("n", km.copy_block_rich, function()
    local lnum = vim.api.nvim_win_get_cursor(0)[1]
    integrations.copy_block(state_mod.find_block_at_line(lnum), true)
  end, "NeoAgent: copy block (Slack table / PNG / code)")

  map("n", km.copy_block_raw, function()
    local lnum = vim.api.nvim_win_get_cursor(0)[1]
    integrations.copy_block(state_mod.find_block_at_line(lnum), false)
  end, "NeoAgent: copy raw Markdown / source")

  map("n", km.copy_session_id, function()
    sessions.copy_session_id()
  end, "NeoAgent: copy session ID")

  map("n", km.cycle_verbosity, function()
    local v = state_mod.cycle_verbosity()
    M.refresh()
    vim.notify("NeoAgent verbosity: " .. v, vim.log.levels.INFO)
  end, "NeoAgent: cycle verbosity (low/normal/high)")

  map("n", km.jump_picker, function()
    jump.open_picker()
  end, "NeoAgent: jump to section")

  map("n", km.skills_picker, function()
    skills.open_picker({ replace_dollar = false, return_insert = true })
  end, "NeoAgent: pick $skill from ~/.agents/skills")

  map("n", km.toggle_todos, function()
    todos.toggle_popup()
  end, "NeoAgent: expand/close todo list popup")

  map("n", km.resume_session, function()
    sessions.open_resume_picker(true)
  end, "NeoAgent: resume session")

  map("n", km.switch_provider, function()
    sessions.switch_provider()
  end, "NeoAgent: switch provider")

  map("n", km.switch_model, function()
    sessions.switch_model()
  end, "NeoAgent: switch model")

  map("n", km.next_turn, function() jump.jump_relative({ "turn" }, 1) end, "Next turn")
  map("n", km.prev_turn, function() jump.jump_relative({ "turn" }, -1) end, "Previous turn")
  map("n", km.next_tool, function() jump.jump_relative({ "tool" }, 1) end, "Next tool call")
  map("n", km.prev_tool, function() jump.jump_relative({ "tool" }, -1) end, "Previous tool call")
  map("n", km.next_block, function() jump.jump_relative({ "table", "mermaid", "image", "code" }, 1) end, "Next rich block")
  map("n", km.prev_block, function() jump.jump_relative({ "table", "mermaid", "image", "code" }, -1) end, "Previous rich block")

  map("n", km.cancel, M.cancel_turn, "NeoAgent: cancel streaming")

  map("n", km.focus_composer, function()
    local cwin = state_mod.state.composer_win
    if cwin and vim.api.nvim_win_is_valid(cwin) then
      vim.api.nvim_set_current_win(cwin)
      vim.cmd("startinsert")
    end
  end, "NeoAgent: focus prompt in Insert mode")

  map("n", km.paste_image, function()
    integrations.paste_image_attachment(function()
      M.refresh_chrome()
    end)
  end, "NeoAgent: paste clipboard image")
end

local function setup_composer_keymaps(buf)
  local km = config.options.keymaps
  local map = function(mode, lhs, rhs, desc)
    if lhs and lhs ~= "" then
      vim.keymap.set(mode, lhs, rhs, { buffer = buf, silent = true, desc = desc })
    end
  end

  map("n", km.send_normal, M.send_from_composer, "NeoAgent: send prompt")
  map({ "i", "n" }, km.send_insert, function()
    vim.cmd("stopinsert")
    M.send_from_composer()
  end, "NeoAgent: send prompt")

  map({ "i", "n" }, km.paste_image, function()
    integrations.paste_image_attachment(function()
      M.refresh_chrome()
    end)
  end, "NeoAgent: paste image from clipboard")

  map({ "n", "i" }, km.focus_transcript, function()
    vim.cmd("stopinsert")
    local twin = state_mod.state.transcript_win
    if twin and vim.api.nvim_win_is_valid(twin) then
      vim.api.nvim_set_current_win(twin)
    end
  end, "NeoAgent: jump to transcript (Normal mode)")

  map("n", km.cancel, M.cancel_turn, "NeoAgent: cancel streaming")
  map("n", km.jump_picker, jump.open_picker, "NeoAgent: jump picker")
  map("n", km.skills_picker, function()
    skills.open_picker({ replace_dollar = false, return_insert = true })
  end, "NeoAgent: pick $skill from ~/.agents/skills")
  map("n", km.toggle_todos, todos.toggle_popup, "NeoAgent: expand/close todo list popup")
  map("i", km.toggle_todos_insert, function()
    vim.cmd("stopinsert")
    todos.toggle_popup()
  end, "NeoAgent: expand/close todo list popup")
  map("n", km.cycle_verbosity, function()
    local v = state_mod.cycle_verbosity()
    M.refresh()
    vim.notify("NeoAgent verbosity: " .. v, vim.log.levels.INFO)
  end, "NeoAgent: cycle verbosity")
  map("n", km.copy_session_id, sessions.copy_session_id, "NeoAgent: copy session ID")
  map("n", km.resume_session, function() sessions.open_resume_picker(true) end, "NeoAgent: resume session")
  map("n", km.switch_provider, function() sessions.switch_provider() end, "NeoAgent: switch provider")
  map("n", km.switch_model, function() sessions.switch_model() end, "NeoAgent: switch model")
end

function M.open(opts)
  opts = opts or {}
  local st = state_mod.state

  -- If already open in a valid tab/window, focus it
  if st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
    vim.api.nvim_set_current_win(st.transcript_win)
    integrations.sync_neogit_cwd()
    return
  end

  st.launch_cwd = opts.cwd or vim.fn.getcwd()
  st.provider = opts.provider or config.options.provider or "agy"
  local pconf = (config.options.providers or {})[st.provider] or {}
  st.model = opts.model or pconf.model or "auto"
  st.auth_mode = opts.auth_mode or pconf.auth_mode or "subscription"
  st.thinking_level = pconf.thinking_level or "High"
  st.verbosity = opts.verbosity or config.options.verbosity or "normal"

  ensure_notification_handlers()

  -- Create clean dedicated tabpage (or vsplit)
  if (opts.layout or config.options.ui.layout) == "vsplit" then
    vim.cmd("botright vsplit")
  else
    vim.cmd("tabnew")
  end
  st.tabpage = vim.api.nvim_get_current_tabpage()
  integrations.sync_neogit_cwd()

  -- Transcript buffer
  local tbuf = vim.api.nvim_create_buf(false, true)
  vim.bo[tbuf].buftype = "nofile"
  vim.bo[tbuf].bufhidden = "hide"
  vim.bo[tbuf].swapfile = false
  vim.bo[tbuf].filetype = "neoagent_transcript"
  vim.bo[tbuf].modifiable = false

  local twin = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(twin, tbuf)
  vim.wo[twin].wrap = true
  vim.wo[twin].linebreak = true
  vim.wo[twin].number = false
  vim.wo[twin].relativenumber = false
  vim.wo[twin].signcolumn = "no"
  vim.wo[twin].foldcolumn = "0"
  vim.wo[twin].cursorline = false

  -- Bottom minimal composer split
  local comp_h = config.options.ui.composer_height or 5
  vim.cmd("belowright " .. comp_h .. "split")
  local cbuf = vim.api.nvim_create_buf(false, true)
  vim.bo[cbuf].buftype = "nofile"
  vim.bo[cbuf].bufhidden = "hide"
  vim.bo[cbuf].swapfile = false
  vim.bo[cbuf].filetype = "neoagent_composer"
  vim.bo[cbuf].modifiable = true

  local cwin = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(cwin, cbuf)
  vim.wo[cwin].wrap = true
  vim.wo[cwin].linebreak = true
  vim.wo[cwin].number = false
  vim.wo[cwin].relativenumber = false
  vim.wo[cwin].signcolumn = "no"
  vim.wo[cwin].winfixheight = true

  st.transcript_buf = tbuf
  st.transcript_win = twin
  st.composer_buf = cbuf
  st.composer_win = cwin

  setup_transcript_keymaps(tbuf)
  setup_composer_keymaps(cbuf)

  -- Re-sync inline graphics on scroll / resize
  local aug = vim.api.nvim_create_augroup("NeoAgentUI", { clear = true })
  vim.api.nvim_create_autocmd({ "WinScrolled", "VimResized" }, {
    group = aug,
    buffer = tbuf,
    callback = function()
      renderer.refresh_inline_graphics()
    end,
  })
  vim.api.nvim_create_autocmd("BufEnter", {
    group = aug,
    buffer = tbuf,
    callback = function()
      integrations.sync_neogit_cwd()
    end,
  })
  vim.api.nvim_create_autocmd("TextChangedI", {
    group = aug,
    buffer = cbuf,
    callback = function()
      skills.maybe_trigger_dollar_picker()
    end,
  })
  vim.api.nvim_create_autocmd("TabLeave", {
    group = aug,
    callback = function()
      graphics.clear_all()
    end,
  })

  -- Start Rust core daemon and create or resume session
  rpc.start(function(start_err)
    if start_err then
      st.status_text = "Core offline"
      M.refresh()
      vim.notify("NeoAgent: " .. start_err, vim.log.levels.WARN)
      return
    end

    rpc.request("initialize", { cwd = st.launch_cwd }, function(ierr, info)
      if not ierr and info then
        st.providers_info = info.providers or {}
        st.clipboard_caps = info.clipboard or {}
        st.has_mmdc = info.mermaid_cli == true
        st.skills_dir = info.skills_dir
      end
      skills.refresh(function()
        M.refresh_chrome()
      end)
      if opts.resume_id and opts.resume_id ~= "" then
        sessions.resume_by_id(opts.resume_id, st.provider)
      else
        rpc.request("session/create", {
          provider = st.provider,
          model = st.model,
          auth_mode = st.auth_mode,
          cwd = st.launch_cwd,
        }, function(serr, session)
          if not serr and session then
            state_mod.reset_session(session, {})
          end
          M.refresh()
        end)
      end
    end)
  end)

  M.refresh()
  -- Start focused in composer (Normal mode ready, press `i` to type or `<C-k>` to navigate transcript)
  vim.api.nvim_set_current_win(cwin)
end

function M.close()
  graphics.close_popup()
  graphics.clear_all()
  todos.close_popup()
  skills.close_picker()
  local st = state_mod.state
  if st.composer_win and vim.api.nvim_win_is_valid(st.composer_win) then
    pcall(vim.api.nvim_win_close, st.composer_win, true)
  end
  if st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
    pcall(vim.api.nvim_win_close, st.transcript_win, true)
  end
  st.composer_win = nil
  st.transcript_win = nil
end

return M
