local config = require("neoagent.config")
local state_mod = require("neoagent.state")
local rpc = require("neoagent.rpc")
local graphics = require("neoagent.graphics")

local M = {}

local ns = vim.api.nvim_create_namespace("neoagent_transcript")
local pending_async_keys = {}

local function setup_highlights()
  local set = function(name, opts)
    vim.api.nvim_set_hl(0, name, opts)
  end
  set("NeoAgentHeader", { link = "Title", default = true })
  set("NeoAgentMuted", { link = "Comment", default = true })
  set("NeoAgentUserBadge", { link = "Function", default = true })
  set("NeoAgentAssistantBadge", { link = "Keyword", default = true })
  set("NeoAgentRule", { link = "WinSeparator", default = true })
  set("NeoAgentFoldIcon", { link = "Special", default = true })
  set("NeoAgentFoldSummary", { link = "Comment", default = true })
  set("NeoAgentTableBorder", { link = "FloatBorder", default = true })
  set("NeoAgentTableHeader", { link = "Title", default = true })
  set("NeoAgentActionPill", { link = "DiagnosticInfo", default = true })
  set("NeoAgentDiffAdd", { link = "DiffAdd", default = true })
  set("NeoAgentDiffDel", { link = "DiffDelete", default = true })
  set("NeoAgentCodeFence", { link = "String", default = true })
  set("NeoAgentMermaid", { link = "Type", default = true })
  set("NeoAgentError", { link = "DiagnosticError", default = true })
end

local function hash_key(s)
  return vim.fn.sha256(s or "")
end

--- Fast pure-Lua fallback table renderer so tables render instantaneously on the very first frame,
--- while Rust `render/table` enriches HTML + display-width Unicode alignment asynchronously.
local function quick_lua_table(md_lines)
  local rows = {}
  local max_cols = 0
  for i, l in ipairs(md_lines) do
    if i ~= 2 then
      local stripped = l:gsub("^%s*|?", ""):gsub("|?%s*$", "")
      local cells = {}
      for cell in (stripped .. "|"):gmatch("([^|]*)|") do
        table.insert(cells, vim.trim(cell))
      end
      max_cols = math.max(max_cols, #cells)
      table.insert(rows, cells)
    end
  end
  local widths = {}
  for c = 1, max_cols do
    widths[c] = 1
  end
  for _, r in ipairs(rows) do
    for c = 1, max_cols do
      local txt = (r[c] or ""):gsub("%*%*", ""):gsub("`", "")
      widths[c] = math.max(widths[c], vim.fn.strdisplaywidth(txt))
    end
  end
  local function border(l, m, r)
    local parts = {}
    for c = 1, max_cols do
      table.insert(parts, string.rep("─", widths[c] + 2))
    end
    return l .. table.concat(parts, m) .. r
  end
  local out = { border("┌", "┬", "┐") }
  for ri, r in ipairs(rows) do
    local parts = {}
    for c = 1, max_cols do
      local txt = (r[c] or ""):gsub("%*%*", ""):gsub("`", "")
      local pad = math.max(0, widths[c] - vim.fn.strdisplaywidth(txt))
      table.insert(parts, " " .. txt .. string.rep(" ", pad) .. " ")
    end
    table.insert(out, "│" .. table.concat(parts, "│") .. "│")
    if ri == 1 and #rows > 1 then
      table.insert(out, border("├", "┼", "┤"))
    end
  end
  table.insert(out, border("└", "┴", "┘"))
  return out
end

local function is_table_separator(line)
  if not line or not line:find("|", 1, true) then
    return false
  end
  local stripped = line:gsub("[%s|%:%-]", "")
  return stripped == "" and line:find("-", 1, true) ~= nil
end

--- Parse markdown content into structured segments:
--- text, code, mermaid, table, image
local function parse_markdown_segments(text)
  local lines = vim.split(text or "", "\n", { plain = true })
  local segments = {}
  local i = 1
  local n = #lines

  while i <= n do
    local line = lines[i]

    -- 1. Fenced code or Mermaid block
    local fence_lang = line:match("^%s*```%s*([%w_%-%+%.]*)%s*$")
    if fence_lang ~= nil then
      local code_lines = {}
      i = i + 1
      while i <= n and not lines[i]:match("^%s*```%s*$") do
        table.insert(code_lines, lines[i])
        i = i + 1
      end
      i = i + 1 -- skip closing ```
      local raw = table.concat(code_lines, "\n")
      if fence_lang:lower() == "mermaid" then
        table.insert(segments, { kind = "mermaid", source = raw })
      else
        table.insert(segments, { kind = "code", lang = fence_lang, raw = raw, lines = code_lines })
      end

    -- 2. Markdown GFM Table
    elseif line:find("|", 1, true) and i + 1 <= n and is_table_separator(lines[i + 1]) then
      local tbl_lines = { line, lines[i + 1] }
      i = i + 2
      while i <= n and lines[i]:find("|", 1, true) and vim.trim(lines[i]) ~= "" do
        table.insert(tbl_lines, lines[i])
        i = i + 1
      end
      table.insert(segments, { kind = "table", markdown = table.concat(tbl_lines, "\n"), raw_lines = tbl_lines })

    -- 3. Standalone Markdown Image `![alt](path)`
    elseif line:match("^%s*!%[.-%]%(.-%)%s*$") then
      local alt, path = line:match("^%s*!%[(.-)%]%((.-)%)%s*$")
      table.insert(segments, { kind = "image", alt = alt ~= "" and alt or "Image", path = vim.trim(path) })
      i = i + 1

    -- 4. Plain markdown text line
    else
      table.insert(segments, { kind = "text", line = line })
      i = i + 1
    end
  end

  return segments
end

local function ensure_async_table(md, rerender_cb)
  local key = hash_key(md)
  if state_mod.state.table_cache[key] then
    return state_mod.state.table_cache[key]
  end
  if not pending_async_keys[key] and rpc.is_running() then
    pending_async_keys[key] = true
    rpc.request("render/table", {
      markdown = md,
      max_width = config.options.ui.max_table_width or 110,
    }, function(err, res)
      pending_async_keys[key] = nil
      if not err and res then
        state_mod.state.table_cache[key] = res
        if rerender_cb then
          rerender_cb()
        end
      end
    end)
  end
  return nil
end

local function ensure_async_mermaid(source, rerender_cb)
  local key = hash_key(source)
  if state_mod.state.mermaid_cache[key] then
    return state_mod.state.mermaid_cache[key]
  end
  if not pending_async_keys[key] and rpc.is_running() then
    pending_async_keys[key] = true
    local cap = graphics.detect()
    rpc.request("render/mermaid", {
      source = source,
      prefer_png = config.options.graphics.render_mermaid_png and (cap.supported or state_mod.state.has_mmdc),
    }, function(err, res)
      pending_async_keys[key] = nil
      if not err and res then
        state_mod.state.mermaid_cache[key] = res
        if rerender_cb then
          rerender_cb()
        end
      end
    end)
  end
  return nil
end

function M.render()
  local st = state_mod.state
  local buf = st.transcript_buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end

  setup_highlights()

  local lines = {}
  local hls = {} -- { line_0idx, col_start, col_end, hl_group }
  local folds = {}
  local blocks = {}
  local image_placements = {} -- { line_1idx, path, rows, cols }

  local function push(line, hl_group)
    table.insert(lines, line)
    if hl_group then
      table.insert(hls, { #lines - 1, 0, -1, hl_group })
    end
    return #lines
  end

  local function push_hl(line, spans)
    table.insert(lines, line)
    local l0 = #lines - 1
    for _, sp in ipairs(spans) do
      table.insert(hls, { l0, sp[1], sp[2], sp[3] })
    end
    return #lines
  end

  -- Empty state: ultra-clean minimal welcome banner
  if #st.turns == 0 then
    push("")
    push("  neoagent.nvim", "NeoAgentHeader")
    push(
      string.format(
        "  %s · %s · verbosity:%s · session:%s",
        st.provider,
        st.model,
        st.verbosity,
        state_mod.short_session_id()
      ),
      "NeoAgentMuted"
    )
    push("")
    push("  Normal/Insert modes native to Neovim · / ? n N to search · <leader>gg opens Neogit", "NeoAgentMuted")
    push("  Keys:  i prompt   gj jump   gv verbosity   gr resume   yi copy-id   gy copy-block   za fold", "NeoAgentMuted")
    push("")
  end

  for turn_idx, turn in ipairs(st.turns) do
    local turn_start = #lines + 1

    if turn.role == "user" then
      if turn_idx > 1 then
        push("")
      end
      local badge = "▸ You"
      local header = "  " .. badge
      push_hl(header, { { 2, 2 + #badge, "NeoAgentUserBadge" } })

      for _, l in ipairs(vim.split(turn.text or "", "\n", { plain = true })) do
        push("    " .. l)
      end

      -- User image attachments
      for att_i, att in ipairs(turn.attachments or {}) do
        if att.kind == "image" then
          local dim_s = (att.width and att.height) and string.format(" %dx%d", att.width, att.height) or ""
          local b_start = push(
            string.format("    [ ▣ Image %d%s · click/<CR> zoom · gy copy ]", att_i, dim_s),
            "NeoAgentActionPill"
          )
          local b_end = b_start
          if graphics.detect().supported and vim.fn.filereadable(att.path) == 1 then
            table.insert(image_placements, { line = b_start + 1, path = att.path, rows = 8, cols = 42 })
            for _ = 1, 8 do
              b_end = push("")
            end
          end
          table.insert(blocks, {
            id = "att_" .. turn_idx .. "_" .. att_i,
            kind = "image",
            start_line = b_start,
            end_line = b_end,
            title = att.alt or ("Attachment " .. att_i),
            image_path = att.path,
            width = att.width,
            height = att.height,
          })
        end
      end

      table.insert(blocks, {
        id = "turn_user_" .. turn_idx,
        kind = "turn",
        role = "user",
        start_line = turn_start,
        end_line = #lines,
        title = "You: " .. vim.trim((turn.text or ""):gsub("\n", " ")):sub(1, 56),
        raw = turn.text or "",
      })
    else
      -- Assistant turn
      push("")
      local badge = "◆ " .. (st.provider or "agent")
      local meta = st.model and (" · " .. st.model) or ""
      if st.streaming_turn_id == turn.id then
        meta = meta .. " · streaming…"
      end
      push_hl("  " .. badge .. meta, {
        { 2, 2 + #badge, "NeoAgentAssistantBadge" },
        { 2 + #badge, -1, "NeoAgentMuted" },
      })

      -- 1. Thinking block (collapsible via + icon or `za`, respects verbosity)
      if turn.thinking and turn.thinking ~= "" then
        local fid = "think_" .. turn_idx
        local expanded = state_mod.is_fold_expanded(fid, "thinking")
        local icon = expanded and "−" or "+"
        local char_count = #turn.thinking
        local f_start = push_hl(
          string.format("    %s Thinking (%d chars)", icon, char_count),
          {
            { 4, 4 + #icon, "NeoAgentFoldIcon" },
            { 4 + #icon, -1, "NeoAgentFoldSummary" },
          }
        )
        local f_end = f_start
        if expanded then
          for _, tl in ipairs(vim.split(turn.thinking, "\n", { plain = true })) do
            f_end = push("      │ " .. tl, "NeoAgentMuted")
          end
        end
        table.insert(folds, {
          id = fid,
          start_line = f_start,
          end_line = f_end,
          expanded = expanded,
          kind = "thinking",
          label = "Thinking",
        })
      end

      -- 2. Tool calls (OpenCode-style verbosity grouping + individual `+` / `za` folds)
      local tools = turn.tools or {}
      if #tools > 0 then
        if st.verbosity == "low" then
          local gid = "toolgroup_" .. turn_idx
          local expanded = state_mod.is_fold_expanded(gid, "tool_group")
          local icon = expanded and "−" or "+"
          local total_ms = 0
          for _, tc in ipairs(tools) do
            total_ms = total_ms + (tc.duration_ms or 0)
          end
          local dur = total_ms > 0 and string.format(" · %.1fs", total_ms / 1000.0) or ""
          local f_start = push_hl(
            string.format("    %s %d tool call%s%s", icon, #tools, #tools == 1 and "" or "s", dur),
            {
              { 4, 4 + #icon, "NeoAgentFoldIcon" },
              { 4 + #icon, -1, "NeoAgentFoldSummary" },
            }
          )
          local f_end = f_start
          if expanded then
            for _, tc in ipairs(tools) do
              local st_mark = tc.status == "error" and "✗" or (tc.status == "running" and "…" or "✓")
              f_end = push(string.format("      %s %s", st_mark, tc.title or tc.name), "NeoAgentMuted")
              if tc.output and tc.output ~= "" then
                for _, ol in ipairs(vim.split(tc.output, "\n", { plain = true })) do
                  f_end = push("        " .. ol, "NeoAgentMuted")
                end
              end
            end
          end
          table.insert(folds, {
            id = gid,
            start_line = f_start,
            end_line = f_end,
            expanded = expanded,
            kind = "tool_group",
            label = #tools .. " tool calls",
          })
          table.insert(blocks, {
            id = gid,
            kind = "tool",
            start_line = f_start,
            end_line = f_end,
            title = string.format("Tools (%d calls)", #tools),
          })
        else
          for ti, tc in ipairs(tools) do
            local fid = "tool_" .. turn_idx .. "_" .. ti
            local expanded = state_mod.is_fold_expanded(fid, "tool")
            local icon = expanded and "−" or "+"
            local st_mark = tc.status == "error" and "✗" or (tc.status == "running" and "…" or "✓")
            local dur = (tc.duration_ms and tc.duration_ms > 0) and string.format(" (%dms)", tc.duration_ms) or ""
            local header_line = string.format("    %s %s %s%s", icon, st_mark, tc.title or tc.name, dur)
            local f_start = push_hl(header_line, {
              { 4, 4 + #icon, "NeoAgentFoldIcon" },
              { 4 + #icon, -1, tc.status == "error" and "NeoAgentError" or "NeoAgentFoldSummary" },
            })
            local f_end = f_start
            if expanded then
              if tc.diff and tc.diff ~= "" then
                for _, dl in ipairs(vim.split(tc.diff, "\n", { plain = true })) do
                  local hl = "NeoAgentMuted"
                  if dl:sub(1, 1) == "+" and dl:sub(1, 3) ~= "+++" then
                    hl = "NeoAgentDiffAdd"
                  elseif dl:sub(1, 1) == "-" and dl:sub(1, 3) ~= "---" then
                    hl = "NeoAgentDiffDel"
                  end
                  f_end = push("      " .. dl, hl)
                end
              end
              if tc.output and tc.output ~= "" then
                local out_lines = vim.split(tc.output, "\n", { plain = true })
                for idx, ol in ipairs(out_lines) do
                  if idx > 80 then
                    f_end = push(string.format("      … (%d more lines)", #out_lines - 80), "NeoAgentMuted")
                    break
                  end
                  f_end = push("      " .. ol, "NeoAgentMuted")
                end
              end
            end
            table.insert(folds, {
              id = fid,
              start_line = f_start,
              end_line = f_end,
              expanded = expanded,
              kind = "tool",
              label = tc.title or tc.name,
            })
            table.insert(blocks, {
              id = fid,
              kind = "tool",
              start_line = f_start,
              end_line = f_end,
              title = "Tool: " .. (tc.title or tc.name),
              raw = tc.output or tc.input_full or "",
            })
          end
        end
      end

      -- 3. Rich Markdown Body (text, Unicode tables, Mermaid diagrams, inline images, code blocks)
      local segs = parse_markdown_segments(turn.text or "")
      for si, seg in ipairs(segs) do
        if seg.kind == "text" then
          if seg.line == "" then
            push("")
          elseif seg.line:match("^#+%s+") then
            push("    " .. seg.line:gsub("^#+%s+", ""), "NeoAgentHeader")
          else
            push("    " .. seg.line)
          end
        elseif seg.kind == "table" then
          local cached = ensure_async_table(seg.markdown, M.render)
          local t_lines = (cached and cached.unicode_lines) or quick_lua_table(seg.raw_lines)
          local b_start = push("    Table  [gy: copy Slack table · gY: copy Markdown]", "NeoAgentActionPill")
          for li, tl in ipairs(t_lines) do
            local hl = "NeoAgentTableBorder"
            if li == 2 then
              hl = "NeoAgentTableHeader"
            elseif li > 3 and li < #t_lines then
              hl = nil
            end
            push("    " .. tl, hl)
          end
          local b_end = #lines
          table.insert(blocks, {
            id = "tbl_" .. turn_idx .. "_" .. si,
            kind = "table",
            start_line = b_start,
            end_line = b_end,
            title = string.format("Table (%dx%d)", cached and cached.rows or #seg.raw_lines - 1, cached and cached.cols or 1),
            raw = seg.markdown,
            html = cached and cached.html or nil,
            gfm = cached and cached.gfm or seg.markdown,
          })
        elseif seg.kind == "mermaid" then
          local cached = ensure_async_mermaid(seg.source, M.render)
          local cap = graphics.detect()
          local has_png = cached and cached.png_path and vim.fn.filereadable(cached.png_path) == 1
          local b_start = push(
            "    Mermaid Diagram  [click/<CR>: zoom · gy: copy image/source]",
            "NeoAgentActionPill"
          )
          if has_png and cap.supported then
            local img_rows = 12
            table.insert(image_placements, {
              line = b_start + 1,
              path = cached.png_path,
              rows = img_rows,
              cols = 68,
            })
            for _ = 1, img_rows do
              push("")
            end
          else
            local ascii = (cached and cached.ascii_lines) or vim.split(seg.source, "\n", { plain = true })
            for _, al in ipairs(ascii) do
              push("    " .. al, "NeoAgentMermaid")
            end
          end
          local b_end = #lines
          table.insert(blocks, {
            id = "mmd_" .. turn_idx .. "_" .. si,
            kind = "mermaid",
            start_line = b_start,
            end_line = b_end,
            title = "Mermaid Diagram",
            raw = seg.source,
            image_path = has_png and cached.png_path or nil,
            width = cached and cached.width or nil,
            height = cached and cached.height or nil,
            ascii_lines = cached and cached.ascii_lines or nil,
          })
        elseif seg.kind == "image" then
          local resolved = seg.path
          if not resolved:match("^/") and st.launch_cwd then
            resolved = st.launch_cwd .. "/" .. resolved
          end
          local cap = graphics.detect()
          local exists = vim.fn.filereadable(resolved) == 1
          local b_start = push(
            string.format("    [ ▣ %s · click/<CR>: popup zoom · gy: copy ]", seg.alt),
            "NeoAgentActionPill"
          )
          if exists and cap.supported then
            local img_rows = 10
            table.insert(image_placements, { line = b_start + 1, path = resolved, rows = img_rows, cols = 56 })
            for _ = 1, img_rows do
              push("")
            end
          else
            push("    └─ " .. seg.path, "NeoAgentMuted")
          end
          local b_end = #lines
          table.insert(blocks, {
            id = "img_" .. turn_idx .. "_" .. si,
            kind = "image",
            start_line = b_start,
            end_line = b_end,
            title = seg.alt,
            image_path = resolved,
            raw = seg.path,
          })
        elseif seg.kind == "code" then
          local lang_label = (seg.lang and seg.lang ~= "") and seg.lang or "code"
          local b_start = push(
            string.format("    ┌─ %s  [gy: copy code]", lang_label),
            "NeoAgentCodeFence"
          )
          for _, cl in ipairs(seg.lines) do
            push("    │ " .. cl)
          end
          local b_end = push("    └" .. string.rep("─", 28), "NeoAgentMuted")
          table.insert(blocks, {
            id = "code_" .. turn_idx .. "_" .. si,
            kind = "code",
            start_line = b_start,
            end_line = b_end,
            title = "Code (" .. lang_label .. ")",
            raw = seg.raw,
          })
        end
      end

      table.insert(blocks, {
        id = "turn_asst_" .. turn_idx,
        kind = "turn",
        role = "assistant",
        start_line = turn_start,
        end_line = #lines,
        title = "Assistant: " .. vim.trim((turn.text or ""):gsub("\n", " ")):sub(1, 52),
        raw = turn.text or "",
      })
    end
  end

  -- Preserve cursor line cleanly during re-renders
  local cursor = nil
  if st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
    cursor = vim.api.nvim_win_get_cursor(st.transcript_win)
  end

  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false

  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, h in ipairs(hls) do
    pcall(vim.api.nvim_buf_add_highlight, buf, ns, h[4], h[1], h[2], h[3])
  end

  st.rendered_folds = folds
  st.rendered_blocks = blocks

  if cursor and st.transcript_win and vim.api.nvim_win_is_valid(st.transcript_win) then
    local max_l = math.max(1, #lines)
    if st.streaming_turn_id then
      pcall(vim.api.nvim_win_set_cursor, st.transcript_win, { max_l, 0 })
    else
      pcall(vim.api.nvim_win_set_cursor, st.transcript_win, { math.min(cursor[1], max_l), cursor[2] })
    end
  end

  -- Render inline Kitty graphics for visible images/diagrams
  M.refresh_inline_graphics(image_placements)
end

function M.refresh_inline_graphics(placements)
  local st = state_mod.state
  st._last_image_placements = placements or st._last_image_placements or {}
  if #st._last_image_placements == 0 then
    graphics.clear_all()
    return
  end
  if not graphics.detect().supported then
    graphics.warn_if_unsupported()
    return
  end
  if not st.transcript_win or not vim.api.nvim_win_is_valid(st.transcript_win) then
    return
  end
  graphics.clear_all()
  local win_pos = vim.api.nvim_win_get_position(st.transcript_win)
  local win_h = vim.api.nvim_win_get_height(st.transcript_win)
  local top_line = vim.fn.line("w0", st.transcript_win)
  local bot_line = vim.fn.line("w$", st.transcript_win)

  for _, pl in ipairs(st._last_image_placements) do
    if pl.line >= top_line and pl.line <= bot_line then
      local rel_row = pl.line - top_line
      local screen_row = win_pos[1] + 1 + rel_row
      local screen_col = win_pos[2] + 5
      local max_rows = math.min(pl.rows, math.max(2, win_h - rel_row))
      graphics.place_image(pl.path, screen_row, screen_col, pl.cols, max_rows)
    end
  end
end

return M
