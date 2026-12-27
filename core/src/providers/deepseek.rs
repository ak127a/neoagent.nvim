use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::protocol::{RpcNotification, ToolCallRecord};
use crate::providers::{emit_notice, PromptContext};
use crate::tools;

/// Official DeepSeek Direct API provider (`https://api.deepseek.com/v1/chat/completions`)
/// with streaming `reasoning_content`, `content`, and a local agentic workspace tool loop.
pub struct DeepSeekProvider {
    client: reqwest::Client,
}

impl DeepSeekProvider {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent(concat!("neoagent.nvim/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("reqwest client"),
        }
    }

    pub async fn run_prompt(
        &self,
        mut ctx: PromptContext,
    ) -> Result<(String, String, Vec<ToolCallRecord>)> {
        let api_key = std::env::var("DEEPSEEK_API_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| {
                anyhow!("DEEPSEEK_API_KEY is not set. Export DEEPSEEK_API_KEY in your shell.")
            })?;
        let base_url = std::env::var("DEEPSEEK_BASE_URL")
            .unwrap_or_else(|_| "https://api.deepseek.com/v1".to_string());
        let endpoint = format!("{}/chat/completions", base_url.trim_end_matches('/'));

        let model = ctx
            .model
            .clone()
            .filter(|m| !m.is_empty() && m != "auto" && m != "default")
            .unwrap_or_else(|| {
                if !ctx.session.model.is_empty() {
                    ctx.session.model.clone()
                } else {
                    "deepseek-reasoner".to_string()
                }
            });

        // Build conversation history from SQLite store
        let mut messages: Vec<Value> = vec![json!({
            "role": "system",
            "content": format!(
                "You are NeoAgent, a concise, accurate coding assistant running inside Neovim. \
                 Workspace root: {}. Prefer crisp markdown, GFM tables, and Mermaid diagrams when helpful. \
                 Use the provided workspace tools to inspect or edit files before making claims, and call `update_todos` on multi-step tasks so the user can track progress.",
                ctx.session.cwd
            )
        })];

        let history = ctx.store.get_messages(&ctx.session.id).unwrap_or_default();
        for m in history {
            if m.role == "user" || m.role == "assistant" {
                messages.push(json!({
                    "role": m.role,
                    "content": m.content,
                }));
            }
        }

        // Handle attached images gracefully (DeepSeek text/reasoner endpoint is text-only)
        let mut user_text = ctx.text.clone();
        if !ctx.attachments.is_empty() {
            let mut img_notes = Vec::new();
            for att in &ctx.attachments {
                img_notes.push(format!("[Attached {}: {}]", att.kind, att.path));
            }
            emit_notice(
                &ctx.events,
                "deepseek",
                "warn",
                "DeepSeek API does not accept inline image bytes directly; local file paths were included in prompt context. Switch to `agy` or `codex` for native vision.",
            );
            user_text.push_str("\n\n");
            user_text.push_str(&img_notes.join("\n"));
        }

        // Replace the just-persisted user message content with `user_text` so resolved
        // `$skill` instructions and attachment notes are always delivered to DeepSeek.
        if let Some(last) = messages.last_mut() {
            if last.get("role").and_then(|r| r.as_str()) == Some("user") {
                last["content"] = json!(user_text);
            } else {
                messages.push(json!({
                    "role": "user",
                    "content": user_text,
                }));
            }
        }

        let mut full_text = String::new();
        let mut full_thinking = String::new();
        let mut all_tool_calls: Vec<ToolCallRecord> = Vec::new();
        let tool_schemas = tools::deepseek_tool_schemas();

        // Up to 12 agentic tool-use rounds per user turn
        for _step in 0..12 {
            if *ctx.cancel_rx.borrow() {
                break;
            }

            let mut body = json!({
                "model": model,
                "messages": messages,
                "stream": true,
                "stream_options": { "include_usage": true },
            });
            // deepseek-chat and newer deepseek-reasoner support tools
            body["tools"] = tool_schemas.clone();

            let resp = self
                .client
                .post(&endpoint)
                .bearer_auth(&api_key)
                .json(&body)
                .send()
                .await
                .context("DeepSeek API request failed")?;

            if !resp.status().is_success() {
                let status = resp.status();
                let err_text = resp.text().await.unwrap_or_default();
                return Err(anyhow!("DeepSeek API error ({}): {}", status, err_text));
            }

            let mut stream = resp.bytes_stream();
            let mut sse_buf = String::new();
            let mut step_text = String::new();
            let mut step_thinking = String::new();
            let mut pending_calls: Vec<(String, String, String)> = Vec::new(); // (id, name, args_json)

            loop {
                tokio::select! {
                    _ = ctx.cancel_rx.changed() => {
                        if *ctx.cancel_rx.borrow() {
                            return Ok((full_text, full_thinking, all_tool_calls));
                        }
                    }
                    chunk = stream.next() => {
                        let Some(chunk) = chunk else { break };
                        let bytes = chunk.context("error reading DeepSeek SSE stream")?;
                        sse_buf.push_str(&String::from_utf8_lossy(&bytes));

                        while let Some(pos) = sse_buf.find('\n') {
                            let line = sse_buf[..pos].trim_end_matches('\r').to_string();
                            sse_buf.drain(..=pos);
                            let Some(data) = line.strip_prefix("data:") else { continue };
                            let data = data.trim();
                            if data.is_empty() || data == "[DONE]" {
                                continue;
                            }
                            let Ok(parsed) = serde_json::from_str::<Value>(data) else { continue };

                            if let Some(usage) = parsed.get("usage").filter(|u| !u.is_null()) {
                                let _ = ctx.events.send(RpcNotification::new(
                                    "turn/usage",
                                    json!({
                                        "session_id": ctx.session.id,
                                        "turn_id": ctx.turn_id,
                                        "input_tokens": usage.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                                        "output_tokens": usage.get("completion_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                                        "cached_tokens": usage.get("prompt_cache_hit_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                                    }),
                                ));
                            }

                            let Some(delta) = parsed
                                .get("choices")
                                .and_then(|c| c.get(0))
                                .and_then(|c| c.get("delta"))
                            else {
                                continue;
                            };

                            if let Some(rc) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                                if !rc.is_empty() {
                                    step_thinking.push_str(rc);
                                    full_thinking.push_str(rc);
                                    let _ = ctx.events.send(RpcNotification::new(
                                        "turn/delta",
                                        json!({
                                            "session_id": ctx.session.id,
                                            "turn_id": ctx.turn_id,
                                            "kind": "thinking",
                                            "delta": rc,
                                        }),
                                    ));
                                }
                            }

                            if let Some(txt) = delta.get("content").and_then(|v| v.as_str()) {
                                if !txt.is_empty() {
                                    step_text.push_str(txt);
                                    full_text.push_str(txt);
                                    let _ = ctx.events.send(RpcNotification::new(
                                        "turn/delta",
                                        json!({
                                            "session_id": ctx.session.id,
                                            "turn_id": ctx.turn_id,
                                            "kind": "text",
                                            "delta": txt,
                                        }),
                                    ));
                                }
                            }

                            if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                                for tc in tcs {
                                    let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                                    while pending_calls.len() <= idx {
                                        pending_calls.push((String::new(), String::new(), String::new()));
                                    }
                                    if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                                        pending_calls[idx].0.push_str(id);
                                    }
                                    if let Some(func) = tc.get("function") {
                                        if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                                            pending_calls[idx].1.push_str(name);
                                        }
                                        if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                                            pending_calls[idx].2.push_str(args);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if pending_calls.is_empty() {
                break;
            }

            // Record assistant tool_calls message in conversation
            let tool_calls_json: Vec<Value> = pending_calls
                .iter()
                .map(|(id, name, args)| {
                    json!({
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": args }
                    })
                })
                .collect();

            let mut assistant_msg = json!({
                "role": "assistant",
                "content": if step_text.is_empty() { Value::Null } else { json!(step_text) },
                "tool_calls": tool_calls_json,
            });
            if !step_thinking.is_empty() {
                assistant_msg["reasoning_content"] = json!(step_thinking);
            }
            messages.push(assistant_msg);

            // Execute each requested tool with permission checks for mutating tools
            for (call_id, name, args_str) in pending_calls {
                let args: Value = serde_json::from_str(&args_str).unwrap_or_else(|_| json!({}));
                let (title, summary, preview_diff) = tools::summarize_tool_call(&name, &args);
                let start = Instant::now();

                let _ = ctx.events.send(RpcNotification::new(
                    "tool/started",
                    json!({
                        "session_id": ctx.session.id,
                        "turn_id": ctx.turn_id,
                        "call_id": call_id,
                        "name": name,
                        "title": title,
                        "input_summary": summary,
                        "input_full": serde_json::to_string_pretty(&args).unwrap_or_else(|_| args_str.clone()),
                    }),
                ));

                let mut approved = true;
                if tools::requires_approval(&name) {
                    let cmd_opt = args.get("command").and_then(|v| v.as_str());
                    let dec = ctx
                        .permissions
                        .request(
                            &ctx.events,
                            &ctx.session.id,
                            "deepseek",
                            &name,
                            &title,
                            &summary,
                            cmd_opt,
                            preview_diff.as_deref(),
                        )
                        .await;
                    approved = dec.decision == "allow" || dec.decision == "allow_session";
                }

                let (status, output, diff) = if !approved {
                    (
                        "denied".to_string(),
                        "User denied tool execution.".to_string(),
                        preview_diff,
                    )
                } else if name == "update_todos" {
                    let items: Vec<Value> = args
                        .get("items")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .enumerate()
                        .map(|(idx, mut it)| {
                            if it.get("id").is_none() {
                                it["id"] = json!(format!("ds-{}", idx + 1));
                            }
                            it
                        })
                        .collect();
                    let count = items.len();
                    let _ = ctx.events.send(RpcNotification::new(
                        "turn/todos",
                        json!({
                            "session_id": ctx.session.id,
                            "turn_id": ctx.turn_id,
                            "provider": "deepseek",
                            "items": items,
                        }),
                    ));
                    ("ok".to_string(), format!("Updated todo list ({} items).", count), None)
                } else {
                    match tools::execute_tool(&ctx.session.cwd, &name, &args).await {
                        Ok(exec) => ("ok".to_string(), exec.output, exec.diff.or(preview_diff)),
                        Err(e) => ("error".to_string(), format!("Error: {}", e), preview_diff),
                    }
                };

                let duration_ms = start.elapsed().as_millis() as u64;
                all_tool_calls.push(ToolCallRecord {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    title: title.clone(),
                    input_summary: summary,
                    input_full: serde_json::to_string_pretty(&args).unwrap_or(args_str),
                    output: output.clone(),
                    diff: diff.clone(),
                    status: status.clone(),
                    duration_ms,
                });

                let _ = ctx.events.send(RpcNotification::new(
                    "tool/completed",
                    json!({
                        "session_id": ctx.session.id,
                        "turn_id": ctx.turn_id,
                        "call_id": call_id,
                        "status": status,
                        "output": output,
                        "diff": diff,
                        "duration_ms": duration_ms,
                    }),
                ));

                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": output,
                }));
            }
        }

        Ok((full_text, full_thinking, all_tool_calls))
    }
}
