local config = require("neoagent.config")
local state_mod = require("neoagent.state")

local M = {}

local KIND_ICON = {
  turn = "▸",
  tool = "⚙",
  table = "⊞",
  mermaid = "◇",
  image = "▣",
  code = "⌘",
}

--- OpenCode-inspired jump palette: lists every turn, tool, table, diagram, image, and code block.
function M.open_picker()
  local st = state_mod.state
  local blocks = st.rendered_blocks or {}
  if #blocks == 0 then
    vim.notify("NeoAgent: nothing to jump to yet", vim.log.levels.INFO)
    return
  end

  local sorted = vim.deepcopy(blocks)
  table.sort(sorted, function(a, b)
    if a.start_line == b.start_line then
      return (a.end_line - a.start_line) > (b.end_line - b.start_line)
    end
    return a.start_line < b.start_line
  end)

  local lines = {}
  for _, b in ipairs(sorted) do
    local icon = KIND_ICON[b.kind] or "•"
    local label = b.title or b.kind
    table.insert(lines, string.format(" L%-4d %s  %s", b.start_line, icon, label))
  end

  local ui = vim.api.nvim_list_uis()[1]
  local editor_w = ui and ui.width or vim.o.columns
  local editor_h = ui and ui.height or vim.o.lines
  local width = math.min(76, math.max(46, math.floor(editor_w * 0.6)))
  local height = math.min(18, math.max(4, #lines))
  local row = math.max(1, math.floor((editor_h - height) / 2))
  local col = math.max(1, math.floor((editor_w - width) / 2))

  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = row,
    col = col,
    style = "minimal",
    border = config.options.ui.border or "rounded",
    title = " Jump to section (/, j/k, <CR>) ",
    title_pos = "center",
    zindex = 70,
  })
  vim.wo[win].cursorline = true

  local function close()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
  end

  local function select_current()
    local idx = vim.api.nvim_win_get_cursor(win)[1]
    local target = sorted[idx]
    close()
    if target and st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
      vim.api.nvim_set_current_win(st.transcript_win)
      vim.api.nvim_win_set_cursor(st.transcript_win, { target.start_line, 0 })
      vim.cmd("normal! zz")
    end
  end

  vim.keymap.set("n", "<CR>", select_current, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "<LeftMouse>", select_current, { buffer = buf, silent = true })
  vim.keymap.set("n", "q", close, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "<Esc>", close, { buffer = buf, silent = true, nowait = true })
end

--- Vim-native jump motion: jump to next/previous block matching allowed kinds.
function M.jump_relative(kinds, direction)
  local st = state_mod.state
  if not st.transcript_win or not vim.api.nvim_win_is_valid(st.transcript_win) then
    return
  end
  local cur_line = vim.api.nvim_win_get_cursor(st.transcript_win)[1]
  local kind_set = {}
  for _, k in ipairs(kinds) do
    kind_set[k] = true
  end

  local targets = {}
  for _, b in ipairs(st.rendered_blocks or {}) do
    if kind_set[b.kind] then
      table.insert(targets, b.start_line)
    end
  end
  table.sort(targets)
  if #targets == 0 then
    return
  end

  if direction > 0 then
    for _, l in ipairs(targets) do
      if l > cur_line then
        vim.api.nvim_win_set_cursor(st.transcript_win, { l, 0 })
        vim.cmd("normal! zz")
        return
      end
    end
    vim.api.nvim_win_set_cursor(st.transcript_win, { targets[1], 0 })
  else
    for i = #targets, 1, -1 do
      if targets[i] < cur_line then
        vim.api.nvim_win_set_cursor(st.transcript_win, { targets[i], 0 })
        vim.cmd("normal! zz")
        return
      end
    end
    vim.api.nvim_win_set_cursor(st.transcript_win, { targets[#targets], 0 })
  end
  vim.cmd("normal! zz")
end

return M
