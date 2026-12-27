if vim.g.loaded_neoagent == 1 then
  return
end
vim.g.loaded_neoagent = 1

vim.api.nvim_create_user_command("Agent", function(cmd)
  local provider = cmd.args ~= "" and vim.trim(cmd.args) or nil
  require("neoagent").open({ provider = provider })
end, {
  nargs = "?",
  complete = function()
    return { "agy", "codex", "deepseek" }
  end,
  desc = "Open NeoAgent in the current folder",
})

vim.api.nvim_create_user_command("NeoAgent", function(cmd)
  local provider = cmd.args ~= "" and vim.trim(cmd.args) or nil
  require("neoagent").open({ provider = provider })
end, {
  nargs = "?",
  complete = function()
    return { "agy", "codex", "deepseek" }
  end,
  desc = "Open NeoAgent in the current folder",
})

vim.api.nvim_create_user_command("AgentToggle", function()
  require("neoagent").toggle()
end, { desc = "Toggle NeoAgent UI" })

vim.api.nvim_create_user_command("AgentResume", function(cmd)
  local sid = cmd.args ~= "" and vim.trim(cmd.args) or nil
  require("neoagent").resume(sid)
end, { nargs = "?", desc = "Resume a NeoAgent session (picker or by session ID)" })

vim.api.nvim_create_user_command("AgentCopySession", function()
  require("neoagent").copy_session_id()
end, { desc = "Copy current NeoAgent session ID to clipboard" })

vim.api.nvim_create_user_command("AgentJump", function()
  require("neoagent").jump()
end, { desc = "Open OpenCode-style section jump picker" })

vim.api.nvim_create_user_command("AgentSkills", function()
  require("neoagent").skills()
end, { desc = "Pick a $skill from ~/.agents/skills to invoke" })

vim.api.nvim_create_user_command("AgentTodos", function()
  require("neoagent").todos()
end, { desc = "Toggle the expanded todo list popup" })

vim.api.nvim_create_user_command("AgentVerbosity", function(cmd)
  local lvl = cmd.args ~= "" and vim.trim(cmd.args) or nil
  require("neoagent").verbosity(lvl)
end, {
  nargs = "?",
  complete = function()
    return { "low", "normal", "high" }
  end,
  desc = "Set or cycle transcript verbosity (low/normal/high)",
})

vim.api.nvim_create_user_command("AgentPasteImage", function()
  require("neoagent").paste_image()
end, { desc = "Paste an image from OS clipboard as a prompt attachment" })

vim.api.nvim_create_user_command("AgentProvider", function(cmd)
  local p = cmd.args ~= "" and vim.trim(cmd.args) or nil
  require("neoagent").switch_provider(p)
end, {
  nargs = "?",
  complete = function()
    return { "agy", "codex", "deepseek" }
  end,
  desc = "Switch NeoAgent provider (agy, codex, deepseek)",
})

vim.api.nvim_create_user_command("AgentModel", function(cmd)
  local m = cmd.args ~= "" and vim.trim(cmd.args) or nil
  require("neoagent").switch_model(m)
end, { nargs = "?", desc = "Switch active NeoAgent model" })

vim.api.nvim_create_user_command("AgentGit", function()
  require("neoagent").open_neogit()
end, { desc = "Open Neogit for the folder where NeoAgent was launched" })

vim.api.nvim_create_user_command("AgentStatus", function()
  require("neoagent").status()
end, { desc = "Show NeoAgent provider, clipboard, and terminal graphics status" })
