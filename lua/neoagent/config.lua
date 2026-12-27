local M = {}

M.defaults = {
  -- Default provider on open: "agy" | "codex" | "deepseek"
  provider = "agy",

  -- Per-provider settings (strictly ToS-compliant defaults)
  providers = {
    agy = {
      -- "subscription" (uses official `agy acp` + `agy` login) | "api_key" (GEMINI_API_KEY) | "enterprise"
      auth_mode = "subscription",
      model = "auto",
      thinking_level = "High",
    },
    codex = {
      -- "subscription" (uses official `codex app-server` + ChatGPT `codex login`) | "api_key" (OPENAI_API_KEY)
      auth_mode = "subscription",
      model = "default",
      thinking_level = "medium",
    },
    deepseek = {
      auth_mode = "api_key",
      model = "deepseek-reasoner",
    },
  },

  -- OpenCode-inspired verbosity: "low" | "normal" | "high"
  --   low    = collapse thinking + tool calls into compact 1-line summaries
  --   normal = show tool headers collapsed (+ icon / za), thinking collapsed
  --   high   = expand tool calls, diffs, shell outputs, and thinking by default
  verbosity = "normal",

  -- Minimal & clean UI chrome
  ui = {
    layout = "tab", -- "tab" (clean dedicated workspace tab) | "vsplit" | "float"
    composer_height = 5,
    max_table_width = 110,
    show_tokens = true,
    show_hints = true,
    border = "rounded",
  },

  -- Terminal graphics (Kitty Graphics Protocol on Kitty/Ghostty/WezTerm/Konsole)
  graphics = {
    enabled = true,
    warn_once_unsupported = true,
    render_mermaid_png = true,
    popup_width_ratio = 0.85,
    popup_height_ratio = 0.85,
    -- When terminal lacks graphics, clicking an image opens a clean popup (press `o` for OS viewer)
    open_os_viewer_fallback = false,
  },

  -- Preserve user's existing `<leader>gg` -> Neogit workflow in the agent's launch folder
  neogit = {
    preserve_leader_gg = true,
    sync_tab_cwd = true,
  },

  -- Skills discovery (~/.agents/skills and <cwd>/.agents/skills) invoked via `$skill-name`
  skills = {
    auto_popup = true,
  },

  -- Keymaps active inside NeoAgent buffers (never overrides `<leader>gg`!)
  keymaps = {
    send_normal = "<CR>",
    send_insert = "<C-s>",
    cancel = "<C-c>",
    toggle_fold = "za",
    copy_block_rich = "gy",
    copy_block_raw = "gY",
    copy_session_id = "yi",
    cycle_verbosity = "gv",
    jump_picker = "gj",
    skills_picker = "gs",
    toggle_todos = "gt",
    toggle_todos_insert = "<C-t>",
    resume_session = "gr",
    switch_provider = "gp",
    switch_model = "gm",
    paste_image = "<C-v>",
    open_popup = "<CR>",
    next_turn = "]]",
    prev_turn = "[[",
    next_tool = "]t",
    prev_tool = "[t",
    next_block = "]b",
    prev_block = "[b",
    focus_composer = "i",
    focus_transcript = "<C-k>",
  },

  -- Path to compiled Rust core binary (auto-detected if nil)
  core_bin = nil,
}

M.options = vim.deepcopy(M.defaults)

function M.setup(opts)
  M.options = vim.tbl_deep_extend("force", vim.deepcopy(M.defaults), opts or {})
  return M.options
end

function M.find_core_bin()
  if M.options.core_bin and vim.fn.executable(M.options.core_bin) == 1 then
    return M.options.core_bin
  end
  local env_bin = vim.env.NEOAGENT_CORE_BIN
  if env_bin and env_bin ~= "" and vim.fn.executable(env_bin) == 1 then
    return env_bin
  end
  -- Resolve relative to this Lua file inside the plugin directory
  local src = debug.getinfo(1, "S").source
  if src:sub(1, 1) == "@" then
    local root = vim.fn.fnamemodify(src:sub(2), ":p:h:h:h")
    local candidates = {
      root .. "/bin/neoagent-core",
      root .. "/core/target/release/neoagent-core",
      root .. "/core/target/debug/neoagent-core",
    }
    for _, c in ipairs(candidates) do
      if vim.fn.executable(c) == 1 then
        return c
      end
    end
  end
  if vim.fn.executable("neoagent-core") == 1 then
    return "neoagent-core"
  end
  return nil
end

return M
