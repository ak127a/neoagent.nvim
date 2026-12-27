local config = require("neoagent.config")

local M = {}

local warned_unsupported = false
local detected_cap = nil
local active_image_ids = {}
local next_img_id = 100
local popup_state = { win = nil, buf = nil, img_id = nil }

--- Detect whether the current terminal supports Kitty Graphics Protocol.
--- Supports Kitty, Ghostty, WezTerm, Konsole (22.04+), and optional image.nvim / snacks.image.
function M.detect()
  if detected_cap ~= nil then
    return detected_cap
  end

  local term = (vim.env.TERM or ""):lower()
  local term_prog = (vim.env.TERM_PROGRAM or ""):lower()
  local is_tmux = (vim.env.TMUX or "") ~= ""
  local in_headless = #vim.api.nvim_list_uis() == 0

  local kitty_supported = false
  local reason = "terminal does not advertise Kitty graphics protocol"

  if not config.options.graphics.enabled then
    kitty_supported = false
    reason = "disabled by configuration"
  elseif in_headless then
    kitty_supported = false
    reason = "headless Neovim session"
  elseif (vim.env.KITTY_WINDOW_ID or "") ~= "" or term:find("kitty", 1, true) then
    kitty_supported = true
    reason = "Kitty terminal detected"
  elseif (vim.env.GHOSTTY_RESOURCES_DIR or "") ~= "" or term:find("ghostty", 1, true) or term_prog:find("ghostty", 1, true) then
    kitty_supported = true
    reason = "Ghostty terminal detected"
  elseif (vim.env.WEZTERM_EXECUTABLE or "") ~= "" or term_prog:find("wezterm", 1, true) then
    kitty_supported = true
    reason = "WezTerm detected"
  elseif (vim.env.KONSOLE_VERSION or "") ~= "" then
    kitty_supported = true
    reason = "Konsole detected"
  end

  -- Check if user has image.nvim or snacks.image installed as an optional accelerator
  local has_snacks = pcall(require, "snacks.image")
  local has_image_nvim = pcall(require, "image")

  detected_cap = {
    supported = kitty_supported,
    protocol = kitty_supported and "kitty" or "none",
    in_tmux = is_tmux,
    has_snacks = has_snacks,
    has_image_nvim = has_image_nvim,
    reason = reason,
  }
  return detected_cap
end

--- Warn the user at most once if inline image rendering is unavailable.
--- Image pasting/attaching and OS-viewer popup remain fully functional!
function M.warn_if_unsupported()
  local cap = M.detect()
  if cap.supported or warned_unsupported then
    return cap.supported
  end
  warned_unsupported = true
  if config.options.graphics.warn_once_unsupported and #vim.api.nvim_list_uis() > 0 then
    vim.notify(
      "NeoAgent: inline image rendering disabled ("
        .. cap.reason
        .. "). Use Kitty, Ghostty, or WezTerm for inline images. "
        .. "Pasting images (<C-v>) and opening images in your OS viewer still work.",
      vim.log.levels.WARN
    )
  end
  return false
end

local function write_tty(seq)
  if #vim.api.nvim_list_uis() == 0 then
    return false
  end
  local cap = M.detect()
  local payload = seq
  if cap.in_tmux then
    -- Wrap APC in tmux DCS passthrough (requires `set -g allow-passthrough on`)
    payload = "\27Ptmux;" .. seq:gsub("\27", "\27\27") .. "\27\\"
  end
  if vim.api.nvim_ui_send then
    pcall(vim.api.nvim_ui_send, payload)
    return true
  end
  local ok = pcall(vim.fn.chansend, vim.v.stderr, payload)
  return ok
end

local function base64_encode_file(path)
  local f = io.open(path, "rb")
  if not f then
    return nil
  end
  local data = f:read("*a")
  f:close()
  if not data or #data == 0 then
    return nil
  end
  if vim.base64 and vim.base64.encode then
    return vim.base64.encode(data)
  end
  -- Pure Lua base64 fallback for Neovim 0.9
  local b = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
  return (
    (data:gsub(".", function(x)
      local r, byte = "", x:byte()
      for i = 8, 1, -1 do
        r = r .. (byte % 2 ^ i - byte % 2 ^ (i - 1) > 0 and "1" or "0")
      end
      return r
    end) .. "0000"):gsub("%d%d%d?%d?%d?%d?", function(x)
      if #x < 6 then
        return ""
      end
      local c = 0
      for i = 1, 6 do
        c = c + (x:sub(i, i) == "1" and 2 ^ (6 - i) or 0)
      end
      return b:sub(c + 1, c + 1)
    end) .. ({ "", "==", "=" })[#data % 3 + 1]
  )
end

--- Clear all Kitty graphics placements created by NeoAgent.
function M.clear_all()
  local cap = M.detect()
  if not cap.supported then
    active_image_ids = {}
    return
  end
  for _, id in ipairs(active_image_ids) do
    write_tty(string.format("\27_Ga=d,d=I,i=%d,q=2\27\\", id))
  end
  active_image_ids = {}
end

--- Transmit & display a PNG image at exact terminal cell coordinates (1-indexed row/col).
function M.place_image(path, row, col, cols, rows)
  if not M.warn_if_unsupported() then
    return nil
  end
  if not path or vim.fn.filereadable(path) == 0 then
    return nil
  end
  local b64 = base64_encode_file(path)
  if not b64 then
    return nil
  end

  local id = next_img_id
  next_img_id = next_img_id + 1
  table.insert(active_image_ids, id)

  -- Move cursor to (row, col), transmit PNG chunks via Kitty Graphics Protocol, restore cursor
  local chunk_size = 4096
  local total = #b64
  local offset = 1
  local first = true

  write_tty(string.format("\27[s\27[%d;%dH", math.max(1, row), math.max(1, col)))
  while offset <= total do
    local chunk = b64:sub(offset, offset + chunk_size - 1)
    local more = (offset + chunk_size <= total) and 1 or 0
    if first then
      write_tty(
        string.format(
          "\27_Ga=T,f=100,i=%d,c=%d,r=%d,C=1,q=2,m=%d;%s\27\\",
          id,
          math.max(4, cols),
          math.max(2, rows),
          more,
          chunk
        )
      )
      first = false
    else
      write_tty(string.format("\27_Gm=%d,q=2;%s\27\\", more, chunk))
    end
    offset = offset + chunk_size
  end
  write_tty("\27[u")
  return id
end

--- Open an image in the system's native viewer (macOS `open`, Linux `xdg-open`).
function M.open_in_os_viewer(path)
  if not path or vim.fn.filereadable(path) == 0 then
    vim.notify("NeoAgent: image file not found: " .. tostring(path), vim.log.levels.ERROR)
    return
  end
  local cmd
  if vim.fn.has("mac") == 1 or vim.fn.has("macunix") == 1 then
    cmd = { "open", path }
  else
    cmd = { "xdg-open", path }
  end
  vim.fn.jobstart(cmd, { detach = true })
  vim.notify("Opened image in OS viewer", vim.log.levels.INFO)
end

function M.close_popup()
  if popup_state.img_id and M.detect().supported then
    write_tty(string.format("\27_Ga=d,d=I,i=%d,q=2\27\\", popup_state.img_id))
  end
  popup_state.img_id = nil
  if popup_state.win and vim.api.nvim_win_is_valid(popup_state.win) then
    pcall(vim.api.nvim_win_close, popup_state.win, true)
  end
  popup_state.win = nil
  popup_state.buf = nil
end

--- Open a large centered floating popup preview when the user clicks an image (or presses <CR>).
function M.open_image_popup(block)
  if not block then
    return
  end
  M.close_popup()

  local path = block.image_path
  local cap = M.detect()

  if not cap.supported and config.options.graphics.open_os_viewer_fallback and path then
    M.warn_if_unsupported()
    M.open_in_os_viewer(path)
    return
  end

  local ui = vim.api.nvim_list_uis()[1]
  local editor_w = ui and ui.width or vim.o.columns
  local editor_h = ui and ui.height or vim.o.lines
  local win_w = math.max(48, math.floor(editor_w * (config.options.graphics.popup_width_ratio or 0.85)))
  local win_h = math.max(16, math.floor(editor_h * (config.options.graphics.popup_height_ratio or 0.85)))
  local row = math.max(1, math.floor((editor_h - win_h) / 2))
  local col = math.max(1, math.floor((editor_w - win_w) / 2))

  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].filetype = "neoagent_popup"

  local title = block.title or "Image Preview"
  local dims = ""
  if block.width and block.height then
    dims = string.format(" (%dx%d)", block.width, block.height)
  end

  local lines = {}
  if cap.supported and path and vim.fn.filereadable(path) == 1 then
    -- Reserve clean canvas lines for the enlarged Kitty image
    for _ = 1, win_h - 2 do
      table.insert(lines, "")
    end
    table.insert(lines, "  " .. title .. dims .. "   [q/<Esc>] close   [y] copy image   [o] OS viewer")
  else
    M.warn_if_unsupported()
    table.insert(lines, "")
    table.insert(lines, "  " .. title .. dims)
    table.insert(lines, "  " .. string.rep("─", math.min(win_w - 4, 68)))
    table.insert(lines, "  File: " .. tostring(path or "(no PNG rendered — install @mermaid-js/mermaid-cli `mmdc`)"))
    table.insert(lines, "")
    if block.ascii_lines and #block.ascii_lines > 0 then
      for _, l in ipairs(block.ascii_lines) do
        table.insert(lines, "  " .. l)
      end
      table.insert(lines, "")
    else
      table.insert(lines, "  Inline terminal graphics are unavailable in this terminal.")
      table.insert(lines, "  Press `o` to open the full-resolution image in your OS viewer.")
      table.insert(lines, "")
    end
    table.insert(lines, "  [o] Open in OS viewer   [y] Copy to clipboard   [q/<Esc>] Close")
  end

  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = win_w,
    height = win_h,
    row = row,
    col = col,
    style = "minimal",
    border = config.options.ui.border or "rounded",
    title = " " .. title .. dims .. " ",
    title_pos = "center",
    zindex = 80,
  })

  popup_state.win = win
  popup_state.buf = buf

  if cap.supported and path and vim.fn.filereadable(path) == 1 then
    vim.defer_fn(function()
      if popup_state.win == win and vim.api.nvim_win_is_valid(win) then
        popup_state.img_id = M.place_image(path, row + 2, col + 2, win_w - 2, win_h - 3)
      end
    end, 20)
  end

  local close = function()
    M.close_popup()
  end
  vim.keymap.set("n", "q", close, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "<Esc>", close, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "<LeftMouse>", close, { buffer = buf, silent = true })
  vim.keymap.set("n", "o", function()
    if path then
      M.open_in_os_viewer(path)
    end
  end, { buffer = buf, silent = true, nowait = true })
  vim.keymap.set("n", "y", function()
    local integrations = require("neoagent.integrations")
    integrations.copy_block(block, true)
  end, { buffer = buf, silent = true, nowait = true })
end

return M
