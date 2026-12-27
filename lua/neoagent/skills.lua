local config = require("neoagent.config")
local state_mod = require("neoagent.state")
local rpc = require("neoagent.rpc")

local M = {}

local picker_state = { win = nil, buf = nil }

function M.refresh(cb)
  local cwd = state_mod.state.launch_cwd or vim.fn.getcwd()
  rpc.request("skills/list", { cwd = cwd }, function(err, res)
    if not err and res then
      state_mod.state.skills = res.skills or {}
      state_mod.state.skills_dir = res.skills_dir
    end
    if cb then
      cb(err, state_mod.state.skills or {})
    end
  end)
end

function M.close_picker()
  if picker_state.win and vim.api.nvim_win_is_valid(picker_state.win) then
    pcall(vim.api.nvim_win_close, picker_state.win, true)
  end
  picker_state.win = nil
  picker_state.buf = nil
end

local function insert_skill_token(skill_name, replace_dollar)
  local st = state_mod.state
  local cbuf = st.composer_buf
  local cwin = st.composer_win
  if not cbuf or not vim.api.nvim_buf_is_valid(cbuf) or not cwin or not vim.api.nvim_win_is_valid(cwin) then
    return
  end

  vim.api.nvim_set_current_win(cwin)
  local pos = vim.api.nvim_win_get_cursor(cwin)
  local row = pos[1]
  local col = pos[2]
  local line = vim.api.nvim_buf_get_lines(cbuf, row - 1, row, false)[1] or ""

  -- Determine where to insert `$skill_name ` without doubling a typed `$`
  local before = line:sub(1, col)
  local after = line:sub(col + 1)
  if replace_dollar then
    -- Strip trailing `$` or `$partial` right before cursor
    before = before:gsub("%$[A-Za-z0-9._-]*$", "")
  end

  local token = "$" .. skill_name .. " "
  local new_line = before .. token .. after
  vim.api.nvim_buf_set_lines(cbuf, row - 1, row, false, { new_line })
  vim.api.nvim_win_set_cursor(cwin, { row, #before + #token })
  vim.cmd("startinsert")
end

--- Open floating `$skill` picker listing skills discovered in `~/.agents/skills` and `<cwd>/.agents/skills`.
function M.open_picker(opts)
  opts = opts or {}
  M.close_picker()

  local function show(skills)
    if not skills or #skills == 0 then
      if not opts.silent_empty then
        vim.notify(
          "NeoAgent: no skills found in ~/.agents/skills (or .agents/skills). Add <name>/SKILL.md to invoke with $name.",
          vim.log.levels.INFO
        )
      end
      return
    end

    local lines = {}
    for _, s in ipairs(skills) do
      local tag = s.scope == "project" and "[proj]" or "[user]"
      local desc = (s.description or ""):gsub("\n", " ")
      table.insert(lines, string.format(" $%-22s %s  %s", s.name, tag, desc))
    end

    local ui_info = vim.api.nvim_list_uis()[1]
    local ew = ui_info and ui_info.width or vim.o.columns
    local eh = ui_info and ui_info.height or vim.o.lines
    local width = math.min(86, math.max(54, math.floor(ew * 0.68)))
    local height = math.min(14, math.max(3, #lines))

    local buf = vim.api.nvim_create_buf(false, true)
    vim.bo[buf].bufhidden = "wipe"
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modifiable = false

    local win = vim.api.nvim_open_win(buf, true, {
      relative = "editor",
      width = width,
      height = height,
      row = math.max(1, math.floor((eh - height) / 2)),
      col = math.max(1, math.floor((ew - width) / 2)),
      style = "minimal",
      border = config.options.ui.border or "rounded",
      title = " Skills (~/.agents/skills) · <CR> insert $skill · q/<Esc> cancel ",
      title_pos = "center",
      zindex = 75,
    })
    vim.wo[win].cursorline = true

    picker_state.win = win
    picker_state.buf = buf

    local function cancel()
      M.close_picker()
      local cwin = state_mod.state.composer_win
      if opts.return_insert and cwin and vim.api.nvim_win_is_valid(cwin) then
        vim.api.nvim_set_current_win(cwin)
        vim.cmd("startinsert")
      end
    end

    local function accept()
      local idx = vim.api.nvim_win_get_cursor(win)[1]
      local target = skills[idx]
      M.close_picker()
      if target then
        insert_skill_token(target.name, opts.replace_dollar ~= false)
      end
    end

    vim.keymap.set("n", "<CR>", accept, { buffer = buf, silent = true, nowait = true })
    vim.keymap.set("n", "<LeftMouse>", accept, { buffer = buf, silent = true })
    vim.keymap.set("n", "q", cancel, { buffer = buf, silent = true, nowait = true })
    vim.keymap.set("n", "<Esc>", cancel, { buffer = buf, silent = true, nowait = true })
  end

  -- Refresh from disk so newly created ~/.agents/skills entries show up immediately
  M.refresh(function(_, skills)
    show(skills)
  end)
end

--- Called on Insert-mode text changes in the composer: if the user just typed a standalone `$`
--- (at start of line or after whitespace) and skills exist, opens the `$skill` picker.
function M.maybe_trigger_dollar_picker()
  if not (config.options.skills and config.options.skills.auto_popup) then
    return
  end
  local st = state_mod.state
  if not st.composer_win or vim.api.nvim_get_current_win() ~= st.composer_win then
    return
  end
  if not st.skills or #st.skills == 0 then
    return
  end
  local pos = vim.api.nvim_win_get_cursor(st.composer_win)
  local line = vim.api.nvim_buf_get_lines(st.composer_buf, pos[1] - 1, pos[1], false)[1] or ""
  local before = line:sub(1, pos[2])
  if before:match("^%$$") or before:match("%s%$$") then
    vim.cmd("stopinsert")
    M.open_picker({ replace_dollar = true, return_insert = true, silent_empty = true })
  end
end

return M
