use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use tokio::process::Command;

/// Tool definitions exposed to the DeepSeek direct-API agentic loop.
pub fn deepseek_tool_schemas() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read the contents of a file relative to the workspace root (or absolute path). Optionally specify 1-indexed start_line and end_line.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to file" },
                        "start_line": { "type": "integer", "description": "Optional 1-indexed start line" },
                        "end_line": { "type": "integer", "description": "Optional 1-indexed end line" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or overwrite a file with the given content.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to file" },
                        "content": { "type": "string", "description": "Full file content" }
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Replace an exact substring in an existing file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to file" },
                        "old_text": { "type": "string", "description": "Exact text to replace" },
                        "new_text": { "type": "string", "description": "Replacement text" }
                    },
                    "required": ["path", "old_text", "new_text"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files matching a glob pattern inside the workspace (e.g. '**/*.rs' or 'src/*').",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Glob pattern, defaults to '*'" },
                        "limit": { "type": "integer", "description": "Max entries to return (default 100)" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "grep_search",
                "description": "Search for a regex pattern across workspace files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Regex pattern" },
                        "path": { "type": "string", "description": "Optional subdirectory or file" },
                        "limit": { "type": "integer", "description": "Max matching lines (default 60)" }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Run a shell command in the workspace directory and return stdout/stderr.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Shell command to execute" }
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "update_todos",
                "description": "Create or update the structured task todo list displayed in the user's bottom bar for multi-step work.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "items": {
                            "type": "array",
                            "description": "Full ordered list of todo items",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "id": { "type": "string" },
                                    "content": { "type": "string" },
                                    "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                                    "priority": { "type": "string", "enum": ["low", "medium", "high"] }
                                },
                                "required": ["content", "status"]
                            }
                        }
                    },
                    "required": ["items"]
                }
            }
        }
    ])
}

pub fn requires_approval(tool_name: &str) -> bool {
    matches!(tool_name, "write_file" | "edit_file" | "run_command")
}

pub fn summarize_tool_call(tool_name: &str, args: &Value) -> (String, String, Option<String>) {
    match tool_name {
        "read_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            (format!("Read {}", path), path.to_string(), None)
        }
        "write_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let lines = content.lines().count();
            (
                format!("Write {} ({} lines)", path, lines),
                format!("{} ({} lines)", path, lines),
                Some(make_simple_diff(path, "", content)),
            )
        }
        "edit_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            let old = args.get("old_text").and_then(|v| v.as_str()).unwrap_or("");
            let new = args.get("new_text").and_then(|v| v.as_str()).unwrap_or("");
            (
                format!("Edit {}", path),
                path.to_string(),
                Some(make_simple_diff(path, old, new)),
            )
        }
        "list_files" => {
            let pat = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("*");
            (format!("Glob {}", pat), pat.to_string(), None)
        }
        "grep_search" => {
            let pat = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            (format!("Grep /{}/", pat), pat.to_string(), None)
        }
        "run_command" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let short = if cmd.len() > 64 {
                format!("{}…", &cmd[..64])
            } else {
                cmd.to_string()
            };
            (format!("Bash: {}", short), cmd.to_string(), None)
        }
        "update_todos" => {
            let count = args
                .get("items")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            (
                format!("Update todos ({} items)", count),
                format!("{} items", count),
                None,
            )
        }
        other => (other.to_string(), args.to_string(), None),
    }
}

pub struct ToolExecution {
    pub output: String,
    pub diff: Option<String>,
}

pub async fn execute_tool(cwd: &str, tool_name: &str, args: &Value) -> Result<ToolExecution> {
    let root = PathBuf::from(cwd);
    match tool_name {
        "read_file" => {
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'path'"))?;
            let path = resolve_path(&root, rel);
            let text = tokio::fs::read_to_string(&path)
                .await
                .with_context(|| format!("failed to read {}", path.display()))?;
            let lines: Vec<&str> = text.lines().collect();
            let start = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .max(1) as usize;
            let end = args
                .get("end_line")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize)
                .unwrap_or_else(|| (start + 399).min(lines.len()));
            let slice_start = (start - 1).min(lines.len());
            let slice_end = end.min(lines.len());
            let mut out = String::new();
            for (idx, line) in lines[slice_start..slice_end].iter().enumerate() {
                out.push_str(&format!("{:>5} | {}\n", slice_start + idx + 1, line));
            }
            if slice_end < lines.len() {
                out.push_str(&format!(
                    "... ({} more lines omitted)\n",
                    lines.len() - slice_end
                ));
            }
            Ok(ToolExecution {
                output: out,
                diff: None,
            })
        }
        "write_file" => {
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'path'"))?;
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'content'"))?;
            let path = resolve_path(&root, rel);
            let old = tokio::fs::read_to_string(&path).await.unwrap_or_default();
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&path, content).await?;
            let diff = make_simple_diff(rel, &old, content);
            Ok(ToolExecution {
                output: format!("Wrote {} bytes to {}", content.len(), rel),
                diff: Some(diff),
            })
        }
        "edit_file" => {
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'path'"))?;
            let old_text = args
                .get("old_text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'old_text'"))?;
            let new_text = args
                .get("new_text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'new_text'"))?;
            let path = resolve_path(&root, rel);
            let current = tokio::fs::read_to_string(&path)
                .await
                .with_context(|| format!("failed to read {}", path.display()))?;
            if !current.contains(old_text) {
                return Err(anyhow!("old_text not found in {}", rel));
            }
            let updated = current.replacen(old_text, new_text, 1);
            tokio::fs::write(&path, &updated).await?;
            let diff = make_simple_diff(rel, old_text, new_text);
            Ok(ToolExecution {
                output: format!("Edited {}", rel),
                diff: Some(diff),
            })
        }
        "list_files" => {
            let pat = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("*");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            let full_pat = root.join(pat).to_string_lossy().to_string();
            let mut results = Vec::new();
            for entry in glob::glob(&full_pat)? {
                if let Ok(p) = entry {
                    let display = p
                        .strip_prefix(&root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .to_string();
                    if display.starts_with(".git/")
                        || display.contains("/target/")
                        || display.contains("/node_modules/")
                    {
                        continue;
                    }
                    results.push(display);
                    if results.len() >= limit {
                        break;
                    }
                }
            }
            Ok(ToolExecution {
                output: results.join("\n"),
                diff: None,
            })
        }
        "grep_search" => {
            let pat = args
                .get("pattern")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'pattern'"))?;
            let sub = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(60) as usize;
            let re = Regex::new(pat).with_context(|| format!("invalid regex: {}", pat))?;
            let search_root = resolve_path(&root, sub);
            let mut matches = Vec::new();
            walk_grep(&root, &search_root, &re, limit, &mut matches);
            let output = if matches.is_empty() {
                "No matches found.".to_string()
            } else {
                matches.join("\n")
            };
            Ok(ToolExecution { output, diff: None })
        }
        "run_command" => {
            let cmd = args
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'command'"))?;
            let child = tokio::time::timeout(
                Duration::from_secs(90),
                Command::new("sh")
                    .arg("-c")
                    .arg(cmd)
                    .current_dir(&root)
                    .output(),
            )
            .await
            .map_err(|_| anyhow!("command timed out after 90s"))??;
            let stdout = String::from_utf8_lossy(&child.stdout);
            let stderr = String::from_utf8_lossy(&child.stderr);
            let mut out = String::new();
            if !stdout.is_empty() {
                out.push_str(&stdout);
            }
            if !stderr.is_empty() {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&stderr);
            }
            if out.len() > 16_000 {
                out.truncate(16_000);
                out.push_str("\n... (output truncated)");
            }
            let code = child.status.code().unwrap_or(-1);
            if code != 0 {
                out.push_str(&format!("\n[exit code: {}]", code));
            }
            Ok(ToolExecution {
                output: out,
                diff: None,
            })
        }
        _ => Err(anyhow!("unknown tool '{}'", tool_name)),
    }
}

fn resolve_path(root: &Path, p: &str) -> PathBuf {
    let candidate = Path::new(p);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    }
}

fn walk_grep(root: &Path, current: &Path, re: &Regex, limit: usize, out: &mut Vec<String>) {
    if out.len() >= limit {
        return;
    }
    if current.is_file() {
        if let Ok(meta) = current.metadata() {
            if meta.len() > 1_000_000 {
                return;
            }
        }
        if let Ok(content) = std::fs::read_to_string(current) {
            let rel = current
                .strip_prefix(root)
                .unwrap_or(current)
                .to_string_lossy();
            for (idx, line) in content.lines().enumerate() {
                if re.is_match(line) {
                    out.push(format!("{}:{}: {}", rel, idx + 1, line.trim_end()));
                    if out.len() >= limit {
                        return;
                    }
                }
            }
        }
        return;
    }
    if let Ok(entries) = std::fs::read_dir(current) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if name_s == ".git" || name_s == "target" || name_s == "node_modules" {
                continue;
            }
            walk_grep(root, &entry.path(), re, limit, out);
            if out.len() >= limit {
                return;
            }
        }
    }
}

fn make_simple_diff(path: &str, old: &str, new: &str) -> String {
    let mut out = format!("--- a/{}\n+++ b/{}\n", path, path);
    for line in old.lines().take(60) {
        out.push_str(&format!("-{}\n", line));
    }
    for line in new.lines().take(60) {
        out.push_str(&format!("+{}\n", line));
    }
    out
}
