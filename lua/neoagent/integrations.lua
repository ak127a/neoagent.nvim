local config = require("neoagent.config")
local state_mod = require("neoagent.state")
local rpc = require("neoagent.rpc")

local M = {}

--- Ensure the NeoAgent tabpage's working directory matches `launch_cwd`,
--- so the user's existing `<leader>gg` -> Neogit keymap opens Neogit for
--- the exact folder where the agent was launched.
function M.sync_neogit_cwd()
  if not config.options.neogit.sync_tab_cwd then
    return
  end
  local cwd = state_mod.state.launch_cwd
  if cwd and cwd ~= "" and vim.fn.isdirectory(cwd) == 1 then
    pcall(vim.cmd, "silent tcd " .. vim.fn.fnameescape(cwd))
  end
end

--- Open Neogit explicitly (used by `:AgentGit`), while preserving the user's own
--- `<leader>gg` global mapping completely untouched!
function M.open_neogit()
  M.sync_neogit_cwd()
  local ok, neogit = pcall(require, "neogit")
  if ok and type(neogit.open) == "function" then
    neogit.open({ cwd = state_mod.state.launch_cwd })
    return true
  end
  if vim.fn.exists(":Neogit") == 2 then
    vim.cmd("Neogit cwd=" .. vim.fn.fnameescape(state_mod.state.launch_cwd or vim.fn.getcwd()))
    return true
  end
  vim.notify("NeoAgent: Neogit not installed in this Neovim config (cwd is synced to " .. tostring(state_mod.state.launch_cwd) .. ")", vim.log.levels.WARN)
  return false
end

--- Smart rich copy for blocks under cursor:
---   table   -> rich HTML + GFM clipboard (pastes as a native table in Slack!)
---   mermaid -> rendered PNG image (if available) or Mermaid source
---   image   -> PNG image bytes to OS clipboard
---   code    -> clean raw code without fence/UI chrome
function M.copy_block(block, rich)
  if not block then
    vim.notify("NeoAgent: move cursor onto a table, code block, diagram, or image to copy", vim.log.levels.INFO)
    return
  end

  if block.kind == "table" then
    if rich then
      rpc.request("clipboard/copy_rich", {
        kind = "table",
        html = block.html,
        plain = block.gfm or block.raw,
        content = block.raw,
      }, function(err, res)
        if err then
          pcall(vim.fn.setreg, "+", block.gfm or block.raw or "")
          vim.notify("Copied Markdown table to register + (" .. tostring(err) .. ")", vim.log.levels.WARN)
        else
          vim.notify((res and res.message) or "Copied Slack-ready table", vim.log.levels.INFO)
        end
      end)
    else
      local plain = block.gfm or block.raw or ""
      pcall(vim.fn.setreg, "+", plain)
      rpc.request("clipboard/copy_rich", { kind = "text", content = plain }, function() end)
      vim.notify("Copied GFM Markdown table", vim.log.levels.INFO)
    end
    return
  end

  if block.kind == "image" or (block.kind == "mermaid" and rich and block.image_path) then
    rpc.request("clipboard/copy_rich", {
      kind = block.kind,
      image_path = block.image_path,
      content = block.raw or "",
    }, function(err, res)
      if err then
        vim.notify("NeoAgent clipboard copy failed: " .. tostring(err), vim.log.levels.ERROR)
      else
        vim.notify((res and res.message) or "Copied image to clipboard", vim.log.levels.INFO)
      end
    end)
    return
  end

  local content = block.raw or ""
  pcall(vim.fn.setreg, "+", content)
  pcall(vim.fn.setreg, '"', content)
  rpc.request("clipboard/copy_rich", { kind = "code", content = content }, function(err, res)
    if err then
      vim.notify("Copied to Neovim register +", vim.log.levels.INFO)
    else
      vim.notify((res and res.message) or ("Copied " .. block.kind), vim.log.levels.INFO)
    end
  end)
end

--- Paste an image from the OS clipboard (macOS or Linux Wayland/X11) as a composer attachment.
--- Works reliably even when inline terminal image rendering is disabled!
function M.paste_image_attachment(on_attached)
  rpc.request("clipboard/paste_image", {
    session_id = state_mod.state.session and state_mod.state.session.id or nil,
  }, function(err, res)
    if err or not res then
      vim.notify("NeoAgent: " .. tostring(err or "no image in clipboard"), vim.log.levels.WARN)
      return
    end
    local att = {
      kind = "image",
      path = res.path,
      mime_type = res.mime_type or "image/png",
      width = res.width,
      height = res.height,
      alt = "Pasted image",
    }
    table.insert(state_mod.state.pending_attachments, att)
    local dims = (att.width and att.height) and string.format(" (%dx%d)", att.width, att.height) or ""
    vim.notify("Attached clipboard image" .. dims, vim.log.levels.INFO)
    if on_attached then
      on_attached(att)
    end
  end)
end

return M
