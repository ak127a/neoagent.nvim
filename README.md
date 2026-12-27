# neoagent.nvim

A fast, minimal, Neovim-native AI coding agent powered by an async **Rust core daemon** (`neoagent-core`) and a lightweight **Lua UI**.

Because it runs directly inside your real Neovim instance (either via `:Agent` or the `neoagent` CLI launcher), you keep real **Normal/Insert/Visual modes**, native `/` and `?` search (`n` / `N`), native folding (`za` plus clickable `+`/`−` icons), and your existing **`<leader>gg` → Neogit** diff workflow scoped automatically to the folder where the agent was launched.

---

## Highlights

- **Real Neovim Ergonomics**: Normal/Insert modes, `/`, `?`, `n`, `N`, `gg`, `G`, Visual yank, and zero keymap conflicts with your `<leader>gg` Neogit binding (tabpage `cwd` stays synced to the agent's launch folder).
- **Minimal, OpenCode-Inspired UX**:
  - **Verbosity levels** (`low` / `normal` / `high` via `gv` or `:AgentVerbosity`) controlling how thinking blocks, tool groups, and shell outputs fold.
  - **Expand / Collapse**: Press `za` or click the `+` / `−` icon with your mouse.
  - **Jump Palette** (`gj` or `:AgentJump`): Jump straight to any user prompt, assistant reply, tool call, table, Mermaid diagram, image, or code block — plus `]]`/`[[`, `]t`/`[t`, `]b`/`[b` Vim motions.
  - **Sessions**: Copy session ID (`yi` / `:AgentCopySession`) and resume sessions across SQLite + live provider threads (`gr` / `:AgentResume`).
  - **Skills Invocation (`$skill-name`)**: Automatically discovers skills from `~/.agents/skills/<name>/SKILL.md` (plus project-local `.agents/skills`). Type `$` in the prompt composer (or press `gs` / `:AgentSkills`) to pick a skill; invoking `$skill-name` injects the skill instructions seamlessly across `agy`, `codex`, and `deepseek`.
  - **Live Todo List Bar & Popup**: Whenever a model emits a todo/plan list (`agy` ACP `plan`, `codex` `turn/plan/updated`, or `deepseek` `update_todos`), the bottom bar shows live progress (`☑ Todos 2/5 · ▸ Active step`) with **`gt`** (Normal) / **`<C-t>`** (Insert) / `:AgentTodos` to expand the full checklist in a centered floating popup.
- **Rich Blocks & Slack-Ready Copy**:
  - **Tables**: Rendered inline with crisp Unicode box-drawing borders (`┌─┬─┐`). Pressing `gy` copies **rich HTML (`<table>`) + GFM Markdown** to your OS clipboard so pasting into **Slack** renders as a native table! (`gY` copies plain GFM Markdown.)
  - **Mermaid Diagrams**: Rendered asynchronously to retina PNG via `mmdc` (when installed) for inline Kitty graphics, AND rendered instantaneously via a built-in native Rust Mermaid-to-Unicode renderer (flowcharts & sequence diagrams) as a zero-lag fallback.
  - **Images & Click-to-Zoom Popup**: Renders inline images via Kitty Graphics Protocol (Kitty, Ghostty, WezTerm, Konsole). Clicking an image or pressing `<CR>` opens a large centered floating popup (`o` opens in OS viewer, `y` copies PNG).
  - **Cross-Platform Linux & macOS Graceful Degradation**: If your terminal doesn't support inline graphics, NeoAgent **warns once** and disables inline pixel rendering while keeping **clipboard image pasting (`<C-v>` / `:AgentPasteImage`)**, Unicode tables/Mermaid diagrams, and OS-viewer image popups fully working.
- **Strictly ToS-Compliant Provider Harness Architecture** (inspired by `t3code` & `opencode`):
  - **`agy` (Google Antigravity / Gemini)**: Connects via the official **`agy acp`** stdio JSON-RPC harness with an honest client identity (`neoagent.nvim`). Supports your `agy` subscription login (`oauth-personal` / `agy acp --login`) or isolated `GEMINI_API_KEY` (`api_key` mode). Single-account, human-initiated interactive sessions only; no token scraping, editor spoofing, or background quota polling.
  - **`codex` (ChatGPT Codex Plans)**: Connects via the official **`codex app-server`** stdio JSON-RPC harness, reusing your ChatGPT sign-in from `codex login` (credentials remain inside Codex's own store), or optional `OPENAI_API_KEY`.
  - **`deepseek` (DeepSeek API)**: Direct official HTTPS streaming (`https://api.deepseek.com/v1/chat/completions`, `DEEPSEEK_API_KEY`) supporting `deepseek-reasoner` (streaming `reasoning_content`) and `deepseek-chat` with a fast built-in Rust workspace tool loop (`read_file`, `edit_file`, `write_file`, `list_files`, `grep_search`, `run_command`) and interactive Neovim approval modals.

### Why Lua + Rust instead of Blood (`anomalyco/blood`)?

We evaluated the newly released **Blood** language (`anomalyco/blood`, Dec 2026) during design. While Blood's incremental compilation and performance benchmarks are exciting, it is currently **early pre-alpha (`v0.0.x`)** with no backwards-compatibility guarantee before 1.0, known ownership-checker issues, and **unaudited TLS/crypto** (the maintainers explicitly advise against production service use). Pairing **Neovim Lua** with a compiled **Rust (`tokio` + `rustls` + bundled SQLite)** daemon delivers instant startup, 60fps streaming, memory safety, audited TLS, and native Neovim integration today.

---

## Installation

### Prerequisites
- Neovim `>= 0.9.5`
- Rust toolchain (`cargo` / `rustc`) for building `neoagent-core`
- At least one provider configured:
  - **Antigravity (`agy`)**: Install Antigravity CLI and run `agy` (or `agy acp --login`), or export `GEMINI_API_KEY`
  - **Codex (`codex`)**: Install Codex CLI and run `codex login` (Sign in with ChatGPT), or export `OPENAI_API_KEY`
  - **DeepSeek (`deepseek`)**: Export `DEEPSEEK_API_KEY`
- Optional:
  - **Kitty, Ghostty, WezTerm, or Konsole** for inline image rendering
  - **Linux clipboard**: `wl-clipboard` (Wayland) or `xclip` (X11) — macOS works out of the box via AppKit/`osascript`
  - **Mermaid PNGs**: `npm i -g @mermaid-js/mermaid-cli` (`mmdc`) — optional, falls back to native Rust Unicode diagrams automatically

### `lazy.nvim`

```lua
{
  "ak127a/neoagent.nvim",
  build = "./build.sh",
  cmd = { "Agent", "NeoAgent", "AgentResume", "AgentStatus" },
  opts = {
    provider = "agy", -- "agy" | "codex" | "deepseek"
    verbosity = "normal", -- "low" | "normal" | "high"
    providers = {
      agy = { auth_mode = "subscription", model = "auto", thinking_level = "High" },
      codex = { auth_mode = "subscription", model = "default", thinking_level = "medium" },
      deepseek = { auth_mode = "api_key", model = "deepseek-reasoner" },
    },
  },
}
```

### CLI Launcher (`neoagent`)

Symlink `bin/neoagent` onto your `PATH` so you can launch NeoAgent directly in any project directory:

```bash
./build.sh
ln -sf "$(pwd)/bin/neoagent" ~/.local/bin/neoagent

# Usage:
cd my-project
neoagent                       # opens Neovim into NeoAgent (keeps your <leader>gg Neogit!)
neoagent -p codex              # start with Codex (ChatGPT plan)
neoagent -p deepseek -v high   # start with DeepSeek at high verbosity
neoagent -r <session-id>       # resume a previous session
neoagent --check               # inspect providers, clipboard, and Mermaid CLI
```

---

## Keybindings

All standard Neovim motions and searches (`/`, `?`, `n`, `N`, `gg`, `G`, `v`/`y`) work natively. Your `<leader>gg` mapping is never overridden.

| Context | Key | Action |
| :--- | :--- | :--- |
| Transcript | `i` | Jump to prompt composer in Insert mode |
| Transcript | `za` or Click `+`/`−` | Expand / collapse thinking block or tool call |
| Transcript | `<CR>` or Click image | Open enlarged image / Mermaid diagram popup |
| Transcript | `gy` | Smart copy block (Slack HTML+GFM table / PNG / clean code) |
| Transcript | `gY` | Copy raw Markdown / Mermaid source |
| Transcript | `gv` | Cycle verbosity (`low` → `normal` → `high`) |
| Transcript | `gj` | Open OpenCode-style section jump picker |
| Transcript | `gs` | Open `$skill` picker (`~/.agents/skills`) |
| Transcript / Composer | `gt` (Normal) / `<C-t>` (Insert) | Expand / close live todo list popup |
| Transcript | `]]` / `[[` | Jump to next / previous turn |
| Transcript | `]t` / `[t` | Jump to next / previous tool call |
| Transcript | `]b` / `[b` | Jump to next / previous table / diagram / image / code block |
| Transcript | `yi` | Copy active session ID |
| Transcript | `gr` | Open session resume picker |
| Transcript | `gp` / `gm` | Switch provider / switch model |
| Composer | `<CR>` (Normal) / `<C-s>` (Insert) | Send prompt |
| Composer | `$` (Insert) | Auto-open `$skill` completion picker from `~/.agents/skills` |
| Composer | `<C-v>` | Paste image from OS clipboard as attachment |
| Composer | `<C-k>` | Return to transcript in Normal mode |
| Either | `<C-c>` | Cancel streaming turn |
| Either | `<leader>gg` | Your existing Neogit mapping (tab `cwd` synced to launch folder) |

---

## Commands

- `:Agent [agy|codex|deepseek]` — Open NeoAgent
- `:AgentResume [session_id]` — Resume a session (picker or direct ID)
- `:AgentCopySession` — Copy current session ID
- `:AgentJump` — Open section jump picker
- `:AgentSkills` — Pick a `$skill` from `~/.agents/skills` (or `.agents/skills`)
- `:AgentTodos` — Expand / close the live todo list popup
- `:AgentVerbosity [low|normal|high]` — Set or cycle verbosity
- `:AgentPasteImage` — Attach clipboard image
- `:AgentProvider [agy|codex|deepseek]` — Switch provider
- `:AgentModel [model]` — Switch model
- `:AgentGit` — Open Neogit for the agent's launch folder
- `:AgentStatus` — Inspect providers, skills, graphics, and clipboard status
