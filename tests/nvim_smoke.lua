-- Headless Neovim end-to-end smoke test for neoagent.nvim + neoagent-core
local plugin_root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h")
vim.opt.rtp:prepend(plugin_root)

local function assert_ok(cond, msg)
  if not cond then
    io.stderr:write("FAIL: " .. msg .. "\n")
    os.exit(1)
  end
  print("PASS: " .. msg)
end

-- Isolate test SQLite DB and test ~/.agents/skills dir in temp directories
local tmp_dir = vim.fn.tempname()
vim.fn.mkdir(tmp_dir, "p")
local skills_dir = tmp_dir .. "/skills"
vim.fn.mkdir(skills_dir .. "/review-pr", "p")
vim.fn.writefile({
  "---",
  "name: review-pr",
  "description: Review pull requests for edge cases",
  "---",
  "Check tests, error paths, and security invariants.",
}, skills_dir .. "/review-pr/SKILL.md")

vim.env.NEOAGENT_DATA_DIR = tmp_dir
vim.env.NEOAGENT_CACHE_DIR = tmp_dir
vim.env.NEOAGENT_SKILLS_DIR = skills_dir

local neoagent = require("neoagent")
local rpc = require("neoagent.rpc")
local state_mod = require("neoagent.state")
local renderer = require("neoagent.renderer")
local graphics = require("neoagent.graphics")

neoagent.setup({
  provider = "agy",
  verbosity = "normal",
})

-- 1. Verify user's existing <leader>gg mapping is NOT clobbered
local neogit_triggered = false
vim.keymap.set("n", "<leader>gg", function()
  neogit_triggered = true
end, { desc = "User Neogit mock" })

neoagent.open({ cwd = plugin_root, provider = "agy" })

local ready = vim.wait(4000, function()
  return state_mod.state.session ~= nil and state_mod.state.session.id ~= nil
end, 20)
assert_ok(ready, "Rust neoagent-core booted and created SQLite session via JSON-RPC")
assert_ok(#state_mod.state.providers_info == 3, "Discovered exactly 3 providers (agy, codex, deepseek)")

local sid = state_mod.state.session.id
assert_ok(type(sid) == "string" and #sid > 8, "Session ID generated: " .. sid)

-- 2. Verify <leader>gg still resolves to user's global Neogit mapping in transcript buffer
vim.api.nvim_set_current_win(state_mod.state.transcript_win)
local existing_map = vim.fn.maparg("<leader>gg", "n", false, true)
assert_ok(existing_map and existing_map.buffer == 0, "<leader>gg preserved (not shadowed by buffer-local map)")

-- 3. Verify Rust render/table (Unicode box borders + Slack HTML table)
local terr, tres = rpc.request_sync("render/table", {
  markdown = "| Provider | Protocol | Auth |\n| :--- | :---: | ---: |\n| **agy** | `ACP v1` | Subscription |\n| codex | App Server | ChatGPT |\n| deepseek | HTTPS | API Key |",
  max_width = 90,
}, 4000)
assert_ok(terr == nil and tres ~= nil, "Rust render/table succeeded")
assert_ok(tres.html:find("<table", 1, true) ~= nil, "Generated Slack-compatible HTML <table>")
assert_ok(tres.unicode_lines[1]:find("┌", 1, true) ~= nil, "Generated Unicode box-drawing table")

-- 4. Verify Rust render/mermaid (native Unicode flowchart fallback)
local merr, mres = rpc.request_sync("render/mermaid", {
  source = "flowchart LR\nA[Neovim] --> B[neoagent-core]\nB -->|ACP| C[agy]",
  prefer_png = false,
}, 4000)
assert_ok(merr == nil and mres ~= nil, "Rust render/mermaid succeeded")
assert_ok(table.concat(mres.ascii_lines, "\n"):find("neoagent-core", 1, true) ~= nil, "Native Mermaid-to-Unicode flowchart rendered")

-- 5. Populate a rich turn with thinking, tool calls, table, mermaid, image, and code
table.insert(state_mod.state.turns, {
  id = "t1",
  role = "user",
  text = "Compare the providers and show the architecture",
  attachments = {},
})
table.insert(state_mod.state.turns, {
  id = "t2",
  role = "assistant",
  thinking = "Evaluating agy ACP, codex app-server, and deepseek API.",
  tools = {
    {
      call_id = "c1",
      name = "read_file",
      title = "Read core/Cargo.toml",
      output = "[package]\nname = 'neoagent-core'",
      status = "ok",
      duration_ms = 12,
    },
  },
  text = table.concat({
    "Here is the comparison:",
    "",
    "| Provider | Protocol |",
    "| --- | --- |",
    "| agy | ACP v1 |",
    "| codex | app-server |",
    "",
    "```mermaid",
    "flowchart LR",
    "A[Neovim] --> B[Rust Core]",
    "```",
    "",
    "```lua",
    "require('neoagent').open()",
    "```",
    "",
    "![Arch](/tmp/nonexistent-demo.png)",
  }, "\n"),
})

renderer.render()
local buf_lines = vim.api.nvim_buf_get_lines(state_mod.state.transcript_buf, 0, -1, false)
local full_buf = table.concat(buf_lines, "\n")
assert_ok(full_buf:find("+ Thinking", 1, true) ~= nil, "Thinking starts collapsed with `+` in normal verbosity")
assert_ok(full_buf:find("+ ✓ Read core/Cargo.toml", 1, true) ~= nil, "Tool call starts collapsed with `+` in normal verbosity")
assert_ok(full_buf:find("┌", 1, true) ~= nil, "Table rendered with Unicode borders in transcript")
assert_ok(#state_mod.state.rendered_blocks >= 5, "Jump targets indexed (turns, tool, table, mermaid, code, image)")

-- 6. Verify `za` / fold toggle expands the thinking block
local think_fold = state_mod.state.rendered_folds[1]
assert_ok(think_fold ~= nil, "Found foldable thinking block")
state_mod.toggle_fold_at_line(think_fold.start_line)
renderer.render()
local expanded_buf = table.concat(vim.api.nvim_buf_get_lines(state_mod.state.transcript_buf, 0, -1, false), "\n")
assert_ok(expanded_buf:find("− Thinking", 1, true) ~= nil, "Toggling fold switched `+` to `−`")
assert_ok(expanded_buf:find("Evaluating agy ACP", 1, true) ~= nil, "Expanded thinking body rendered")

-- 7. Verify verbosity cycling: normal -> high -> low
assert_ok(state_mod.cycle_verbosity() == "high", "Verbosity cycled normal -> high")
renderer.render()
local high_buf = table.concat(vim.api.nvim_buf_get_lines(state_mod.state.transcript_buf, 0, -1, false), "\n")
assert_ok(high_buf:find("name = 'neoagent-core'", 1, true) ~= nil, "High verbosity expands tool call output automatically")

assert_ok(state_mod.cycle_verbosity() == "low", "Verbosity cycled high -> low")
renderer.render()
local low_buf = table.concat(vim.api.nvim_buf_get_lines(state_mod.state.transcript_buf, 0, -1, false), "\n")
assert_ok(low_buf:find("+ 1 tool call", 1, true) ~= nil, "Low verbosity collapses tools into 1-line compact summary")

-- 8. Verify native Neovim `/` search works on the transcript buffer
vim.api.nvim_win_set_cursor(state_mod.state.transcript_win, { 1, 0 })
local found_line = vim.fn.search("app-server", "w")
assert_ok(found_line > 0, "Native Neovim `/` search located `app-server` at line " .. found_line)

-- 9. Verify headless/unsupported graphics graceful degradation (warn-once, no crash)
local cap = graphics.detect()
assert_ok(cap.supported == false, "Graphics capability detector gracefully detects unsupported/headless terminal")

-- 10. Verify SQLite session listing & resume round-trip
local lerr, lres = rpc.request_sync("session/list", { provider = "all", cwd = plugin_root }, 4000)
assert_ok(lerr == nil and lres and #lres.sessions >= 1, "SQLite session/list returned created session")

local rerr, rres = rpc.request_sync("session/resume", { session_id = sid, provider = "agy", cwd = plugin_root }, 4000)
assert_ok(rerr == nil and rres and rres.session.id == sid, "SQLite session/resume loaded session " .. sid)

-- 11. Verify ~/.agents/skills discovery and `$skill-name` prompt resolution
local serr, sres = rpc.request_sync("skills/list", { cwd = plugin_root }, 4000)
assert_ok(serr == nil and sres and #sres.skills == 1, "Discovered skill from ~/.agents/skills via skills/list")
assert_ok(sres.skills[1].name == "review-pr", "Skill name parsed from YAML frontmatter: review-pr")

local res_err, res_out = rpc.request_sync("skills/resolve", {
  text = "Please run $review-pr on core/src/main.rs",
  cwd = plugin_root,
}, 4000)
assert_ok(res_err == nil and res_out and #res_out.invoked == 1, "$review-pr skill resolved cleanly")
assert_ok(
  res_out.augmented_prompt:find("Check tests, error paths, and security invariants.", 1, true) ~= nil,
  "Skill instructions injected into augmented prompt"
)
assert_ok(
  res_out.augmented_prompt:find("$review-pr", 1, true) ~= nil,
  "Original $review-pr prompt preserved"
)

-- 12. Verify bottom-bar todo display and floating popup expansion (`gt` / `:AgentTodos`)
local todos = require("neoagent.todos")
local ui = require("neoagent.ui")
todos.update({
  { id = "1", content = "Scan ~/.agents/skills", status = "completed" },
  { id = "2", content = "Wire ACP plan updates", status = "in_progress", priority = "high" },
  { id = "3", content = "Push changes to GitHub", status = "pending" },
})
ui.refresh_chrome()

local bottom_bar = vim.wo[state_mod.state.composer_win].statusline
assert_ok(bottom_bar:find("Todos 1/3", 1, true) ~= nil, "Bottom bar displays todo progress (1/3)")
assert_ok(bottom_bar:find("Wire ACP plan updates", 1, true) ~= nil, "Bottom bar displays active in_progress todo")
assert_ok(bottom_bar:find("[gt] expand todos", 1, true) ~= nil, "Bottom bar shows [gt] popup shortcut")

todos.toggle_popup()
local cur_buf = vim.api.nvim_get_current_buf()
assert_ok(vim.bo[cur_buf].filetype == "neoagent_todos", "Todo popup opened on toggle")
local popup_txt = table.concat(vim.api.nvim_buf_get_lines(cur_buf, 0, -1, false), "\n")
assert_ok(popup_txt:find("✓ 1. Scan ~/.agents/skills", 1, true) ~= nil, "Popup renders completed todo item")
assert_ok(popup_txt:find("▸ 2. Wire ACP plan updates", 1, true) ~= nil, "Popup renders in-progress todo item")
assert_ok(popup_txt:find("○ 3. Push changes to GitHub", 1, true) ~= nil, "Popup renders pending todo item")
todos.toggle_popup()
assert_ok(vim.bo[vim.api.nvim_get_current_buf()].filetype ~= "neoagent_todos", "Todo popup closed cleanly on second toggle")

rpc.stop()
print("ALL NEOAGENT.NVIM E2E TESTS PASSED!")
os.exit(0)
