use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};

use crate::protocol::{RpcNotification, SessionRecord, ToolCallRecord};
use crate::providers::{extract_text_from_value, PromptContext};

/// Official Google Antigravity CLI ACP v1 provider (`agy acp`).
///
/// Strictly adheres to Google Antigravity Terms of Service:
/// - Launches the official `agy acp` binary over stdio JSON-RPC.
/// - Identifies honestly as `neoagent.nvim` (never spoofing another editor).
/// - Reuses the user's local `agy` login (`oauth-personal`) or isolated `GEMINI_API_KEY`
///   when `auth_mode == "api_key"`.
/// - Single-account, strictly human-initiated interactive turns; no background quota polling.
pub struct AgyProvider {
    runtime: Mutex<Option<Arc<AgyProcess>>>,
}

struct AgyProcess {
    auth_mode: String,
    cwd: String,
    stdin: Mutex<ChildStdin>,
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, oneshot::Sender<Result<Value>>>>,
    active_turn: Mutex<Option<ActiveTurnSink>>,
    _child: Mutex<Child>,
}

struct ActiveTurnSink {
    session_id: String,
    turn_id: String,
    events: crate::providers::EventTx,
    permissions: Arc<crate::providers::PermissionBroker>,
    text_acc: Arc<Mutex<String>>,
    thinking_acc: Arc<Mutex<String>>,
    tools_acc: Arc<Mutex<Vec<ToolCallRecord>>>,
}

impl AgyProvider {
    pub fn new() -> Self {
        Self {
            runtime: Mutex::new(None),
        }
    }

    async fn ensure_process(&self, cwd: &str, auth_mode: &str) -> Result<Arc<AgyProcess>> {
        let mut guard = self.runtime.lock().await;
        if let Some(existing) = guard.as_ref() {
            if existing.auth_mode == auth_mode && existing.cwd == cwd {
                return Ok(Arc::clone(existing));
            }
        }

        let bin = std::env::var("NEOAGENT_AGY_BIN").unwrap_or_else(|_| "agy".to_string());
        let mut cmd = Command::new(&bin);
        cmd.arg("acp")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        // Isolate auth mode cleanly, matching T3 Code's explicit auth isolation.
        if auth_mode == "subscription" {
            cmd.env_remove("GEMINI_API_KEY");
        } else if auth_mode == "api_key" {
            if std::env::var("GEMINI_API_KEY")
                .map(|v| v.trim().is_empty())
                .unwrap_or(true)
            {
                return Err(anyhow!(
                    "GEMINI_API_KEY is not set; switch agy auth_mode to 'subscription' or export GEMINI_API_KEY"
                ));
            }
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "failed to launch '{} acp'. Install Google Antigravity CLI (`agy`) and ensure it is on PATH.",
                bin
            )
        })?;

        let stdin = child.stdin.take().ok_or_else(|| anyhow!("missing agy stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing agy stdout"))?;

        let proc = Arc::new(AgyProcess {
            auth_mode: auth_mode.to_string(),
            cwd: cwd.to_string(),
            stdin: Mutex::new(stdin),
            next_id: AtomicI64::new(1),
            pending: Mutex::new(HashMap::new()),
            active_turn: Mutex::new(None),
            _child: Mutex::new(child),
        });

        let proc_reader = Arc::clone(&proc);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                    proc_reader.handle_incoming(msg).await;
                }
            }
            // Reject any pending calls on process exit
            let mut pend = proc_reader.pending.lock().await;
            for (_, tx) in pend.drain() {
                let _ = tx.send(Err(anyhow!("agy acp process exited unexpectedly")));
            }
        });

        // ACP v1 initialize handshake with honest client identity.
        let _init = proc
            .call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientInfo": {
                        "name": "neoagent.nvim",
                        "title": "NeoAgent",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "clientCapabilities": {
                        "fs": {
                            "readTextFile": false,
                            "writeTextFile": false
                        }
                    }
                }),
            )
            .await
            .context("agy acp initialize failed")?;

        *guard = Some(Arc::clone(&proc));
        Ok(proc)
    }

    pub async fn list_remote_sessions(&self, cwd: &str) -> Result<Vec<SessionRecord>> {
        let proc = self.ensure_process(cwd, "subscription").await?;
        let resp = proc.call("session/list", json!({ "cwd": cwd })).await?;
        let mut out = Vec::new();
        if let Some(arr) = resp
            .get("sessions")
            .and_then(|v| v.as_array())
            .or_else(|| resp.as_array())
        {
            for item in arr {
                let sid = item
                    .get("sessionId")
                    .or_else(|| item.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if sid.is_empty() {
                    continue;
                }
                let title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Antigravity session")
                    .to_string();
                let updated = item
                    .get("updatedAt")
                    .or_else(|| item.get("createdAt"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
                out.push(SessionRecord {
                    id: sid.to_string(),
                    provider: "agy".to_string(),
                    external_id: Some(sid.to_string()),
                    model: item
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("auto")
                        .to_string(),
                    cwd: item
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .unwrap_or(cwd)
                        .to_string(),
                    title,
                    auth_mode: "subscription".to_string(),
                    created_at: updated.clone(),
                    updated_at: updated,
                });
            }
        }
        Ok(out)
    }

    pub async fn run_prompt(
        &self,
        mut ctx: PromptContext,
    ) -> Result<(String, String, Vec<ToolCallRecord>)> {
        let proc = self
            .ensure_process(&ctx.session.cwd, &ctx.session.auth_mode)
            .await?;

        // Ensure ACP session exists or resume existing external_id
        let acp_session_id = if let Some(ext) = ctx.session.external_id.clone() {
            // Try resuming if needed; ignore if already active in this process
            let _ = proc
                .call(
                    "session/resume",
                    json!({
                        "sessionId": ext,
                        "cwd": ctx.session.cwd,
                        "mcpServers": [],
                    }),
                )
                .await;
            ext
        } else {
            let res = proc
                .call(
                    "session/new",
                    json!({
                        "cwd": ctx.session.cwd,
                        "mcpServers": [],
                    }),
                )
                .await
                .map_err(|e| map_agy_auth_error(e))?;
            let sid = res
                .get("sessionId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("agy acp session/new returned no sessionId"))?
                .to_string();
            let _ = ctx
                .store
                .update_session_external_id(&ctx.session.id, &sid);
            sid
        };

        // Optional model & thinking level config options
        if let Some(model) = ctx.model.as_deref() {
            if !model.is_empty() && model != "auto" && model != "default" {
                let _ = proc
                    .call(
                        "session/set_config_option",
                        json!({
                            "sessionId": acp_session_id,
                            "configId": "model",
                            "value": model,
                        }),
                    )
                    .await;
            }
        }
        if let Some(level) = ctx.thinking_level.as_deref() {
            if !level.is_empty() {
                let _ = proc
                    .call(
                        "session/set_config_option",
                        json!({
                            "sessionId": acp_session_id,
                            "configId": "thought_level",
                            "value": level,
                        }),
                    )
                    .await;
            }
        }

        // Build ACP prompt content blocks (text + embedded images)
        let mut prompt_blocks = vec![json!({
            "type": "text",
            "text": ctx.text,
        })];
        for att in &ctx.attachments {
            if att.kind == "image" {
                if let Ok(bytes) = tokio::fs::read(&att.path).await {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                    let mime = att
                        .mime_type
                        .clone()
                        .unwrap_or_else(|| "image/png".to_string());
                    prompt_blocks.push(json!({
                        "type": "image",
                        "data": b64,
                        "mimeType": mime,
                    }));
                }
            }
        }

        let text_acc = Arc::new(Mutex::new(String::new()));
        let thinking_acc = Arc::new(Mutex::new(String::new()));
        let tools_acc = Arc::new(Mutex::new(Vec::<ToolCallRecord>::new()));

        {
            let mut active = proc.active_turn.lock().await;
            *active = Some(ActiveTurnSink {
                session_id: ctx.session.id.clone(),
                turn_id: ctx.turn_id.clone(),
                events: ctx.events.clone(),
                permissions: Arc::clone(&ctx.permissions),
                text_acc: Arc::clone(&text_acc),
                thinking_acc: Arc::clone(&thinking_acc),
                tools_acc: Arc::clone(&tools_acc),
            });
        }

        // Spawn cancellation watcher -> sends ACP `session/cancel`
        let proc_cancel = Arc::clone(&proc);
        let cancel_sid = acp_session_id.clone();
        let cancel_task = tokio::spawn(async move {
            while ctx.cancel_rx.changed().await.is_ok() {
                if *ctx.cancel_rx.borrow() {
                    let _ = proc_cancel
                        .notify("session/cancel", json!({ "sessionId": cancel_sid }))
                        .await;
                    break;
                }
            }
        });

        let prompt_res = proc
            .call(
                "session/prompt",
                json!({
                    "sessionId": acp_session_id,
                    "prompt": prompt_blocks,
                }),
            )
            .await
            .map_err(|e| map_agy_auth_error(e));

        cancel_task.abort();

        // Extract usage counters if present
        if let Ok(ref res) = prompt_res {
            if let Some(usage) = res.get("usage") {
                let _ = ctx.events.send(RpcNotification::new(
                    "turn/usage",
                    json!({
                        "session_id": ctx.session.id,
                        "turn_id": ctx.turn_id,
                        "input_tokens": usage.get("inputTokens").or_else(|| usage.get("input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                        "output_tokens": usage.get("outputTokens").or_else(|| usage.get("output_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                    }),
                ));
            }
        }

        *proc.active_turn.lock().await = None;
        prompt_res?;

        let final_text = text_acc.lock().await.clone();
        let final_thinking = thinking_acc.lock().await.clone();
        let final_tools = tools_acc.lock().await.clone();
        Ok((final_text, final_thinking, final_tools))
    }
}

impl AgyProcess {
    async fn send_json(&self, val: &Value) -> Result<()> {
        let mut line = serde_json::to_string(val)?;
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        self.send_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;
        rx.await
            .map_err(|_| anyhow!("agy acp response channel closed"))?
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.send_json(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    async fn respond(&self, id: Value, result: Value) -> Result<()> {
        self.send_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
        .await
    }

    async fn handle_incoming(self: &Arc<Self>, msg: Value) {
        // 1. Response to one of our outgoing calls
        if msg.get("method").is_none() {
            if let Some(id) = msg.get("id").and_then(|v| v.as_i64()) {
                if let Some(tx) = self.pending.lock().await.remove(&id) {
                    if let Some(err) = msg.get("error") {
                        let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
                        let m = err
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown agy acp error");
                        let _ = tx.send(Err(anyhow!("[code {}] {}", code, m)));
                    } else {
                        let _ = tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
                    }
                }
            }
            return;
        }

        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        // 2. Incoming permission request from agy acp
        if method == "session/request_permission" {
            let req_id = msg.get("id").cloned().unwrap_or(Value::Null);
            let proc_clone = Arc::clone(self);
            tokio::spawn(async move {
                let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
                let title = tool_call
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Antigravity permission request")
                    .to_string();
                let kind = tool_call
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let raw_input = tool_call
                    .get("rawInput")
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let options = params
                    .get("options")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();

                let decision = {
                    let active = proc_clone.active_turn.lock().await;
                    if let Some(sink) = active.as_ref() {
                        Some((
                            sink.session_id.clone(),
                            sink.events.clone(),
                            Arc::clone(&sink.permissions),
                        ))
                    } else {
                        None
                    }
                };

                let chosen_option_id = if let Some((sid, events, perms)) = decision {
                    let d = perms
                        .request(
                            &events,
                            &sid,
                            "agy",
                            &kind,
                            &title,
                            &raw_input,
                            None,
                            None,
                        )
                        .await;
                    pick_acp_option(&options, &d.decision)
                } else {
                    pick_acp_option(&options, "deny")
                };

                let outcome = match chosen_option_id {
                    Some(opt_id) => json!({
                        "outcome": {
                            "outcome": "selected",
                            "optionId": opt_id,
                        }
                    }),
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
                };
                let _ = proc_clone.respond(req_id, outcome).await;
            });
            return;
        }

        // 3. Streaming `session/update` notifications
        if method == "session/update" {
            let active = self.active_turn.lock().await;
            let Some(sink) = active.as_ref() else {
                return;
            };
            let update = params.get("update").unwrap_or(&params);
            let kind = update
                .get("sessionUpdate")
                .or_else(|| update.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();

            match kind {
                "agent_message_chunk" => {
                    let delta = extract_text_from_value(
                        update.get("content").unwrap_or(&Value::Null),
                    );
                    if !delta.is_empty() {
                        sink.text_acc.lock().await.push_str(&delta);
                        let _ = sink.events.send(RpcNotification::new(
                            "turn/delta",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "kind": "text",
                                "delta": delta,
                            }),
                        ));
                    }
                }
                "agent_thought_chunk" => {
                    let delta = extract_text_from_value(
                        update.get("content").unwrap_or(&Value::Null),
                    );
                    if !delta.is_empty() {
                        sink.thinking_acc.lock().await.push_str(&delta);
                        let _ = sink.events.send(RpcNotification::new(
                            "turn/delta",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "kind": "thinking",
                                "delta": delta,
                            }),
                        ));
                    }
                }
                "tool_call" => {
                    let call_id = update
                        .get("toolCallId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let title = update
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Tool call")
                        .to_string();
                    let name = update
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let raw_in = update
                        .get("rawInput")
                        .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
                        .unwrap_or_default();
                    let rec = ToolCallRecord {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        title: title.clone(),
                        input_summary: title.clone(),
                        input_full: raw_in.clone(),
                        output: String::new(),
                        diff: None,
                        status: "running".to_string(),
                        duration_ms: 0,
                    };
                    sink.tools_acc.lock().await.push(rec);
                    let _ = sink.events.send(RpcNotification::new(
                        "tool/started",
                        json!({
                            "session_id": sink.session_id,
                            "turn_id": sink.turn_id,
                            "call_id": call_id,
                            "name": name,
                            "title": title,
                            "input_summary": title,
                            "input_full": raw_in,
                        }),
                    ));
                }
                "tool_call_update" => {
                    let call_id = update
                        .get("toolCallId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let status = update
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("in_progress");
                    let output = extract_acp_tool_output(update);
                    let diff = extract_acp_diff(update);

                    let mut tools = sink.tools_acc.lock().await;
                    if let Some(existing) = tools.iter_mut().find(|t| t.call_id == call_id) {
                        if !output.is_empty() {
                            existing.output = output.clone();
                        }
                        if diff.is_some() {
                            existing.diff = diff.clone();
                        }
                        if status == "completed" {
                            existing.status = "ok".to_string();
                        } else if status == "failed" {
                            existing.status = "error".to_string();
                        }
                    }

                    if status == "completed" || status == "failed" {
                        let _ = sink.events.send(RpcNotification::new(
                            "tool/completed",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "call_id": call_id,
                                "status": if status == "completed" { "ok" } else { "error" },
                                "output": output,
                                "diff": diff,
                                "duration_ms": 0,
                            }),
                        ));
                    } else if !output.is_empty() || diff.is_some() {
                        let _ = sink.events.send(RpcNotification::new(
                            "tool/output",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "call_id": call_id,
                                "output": output,
                                "diff": diff,
                                "status": "running",
                            }),
                        ));
                    }
                }
                "plan" => {
                    if let Some(entries) = update.get("entries").and_then(|v| v.as_array()) {
                        let items: Vec<Value> = entries
                            .iter()
                            .enumerate()
                            .filter_map(|(idx, e)| {
                                let content = e.get("content").and_then(|v| v.as_str())?;
                                let status = normalize_todo_status(
                                    e.get("status").and_then(|v| v.as_str()).unwrap_or("pending"),
                                );
                                let priority = e
                                    .get("priority")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("medium");
                                Some(json!({
                                    "id": format!("agy-{}", idx + 1),
                                    "content": content,
                                    "status": status,
                                    "priority": priority,
                                }))
                            })
                            .collect();
                        if !items.is_empty() {
                            let _ = sink.events.send(RpcNotification::new(
                                "turn/todos",
                                json!({
                                    "session_id": sink.session_id,
                                    "turn_id": sink.turn_id,
                                    "provider": "agy",
                                    "items": items,
                                }),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn pick_acp_option(options: &[Value], decision: &str) -> Option<String> {
    let want_kinds: &[&str] = match decision {
        "allow_session" => &["allow_always", "allow_once"],
        "allow" => &["allow_once", "allow_always"],
        _ => &["reject_once", "reject_always"],
    };
    for want in want_kinds {
        for opt in options {
            if opt.get("kind").and_then(|v| v.as_str()) == Some(*want) {
                if let Some(id) = opt.get("optionId").and_then(|v| v.as_str()) {
                    return Some(id.to_string());
                }
            }
        }
    }
    options
        .first()
        .and_then(|o| o.get("optionId").and_then(|v| v.as_str()))
        .map(|s| s.to_string())
}

fn extract_acp_tool_output(update: &Value) -> String {
    if let Some(raw) = update.get("rawOutput") {
        if let Some(s) = raw.as_str() {
            return s.to_string();
        }
        return serde_json::to_string_pretty(raw).unwrap_or_default();
    }
    if let Some(arr) = update.get("content").and_then(|v| v.as_array()) {
        let mut out = String::new();
        for item in arr {
            if let Some(content) = item.get("content") {
                let txt = extract_text_from_value(content);
                if !txt.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&txt);
                }
            }
        }
        return out;
    }
    String::new()
}

fn extract_acp_diff(update: &Value) -> Option<String> {
    let arr = update.get("content")?.as_array()?;
    for item in arr {
        if item.get("type").and_then(|v| v.as_str()) == Some("diff") {
            let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("file");
            let old = item.get("oldText").and_then(|v| v.as_str()).unwrap_or("");
            let new = item.get("newText").and_then(|v| v.as_str()).unwrap_or("");
            let mut d = format!("--- a/{}\n+++ b/{}\n", path, path);
            for l in old.lines().take(60) {
                d.push_str(&format!("-{}\n", l));
            }
            for l in new.lines().take(60) {
                d.push_str(&format!("+{}\n", l));
            }
            return Some(d);
        }
    }
    None
}

fn map_agy_auth_error(err: anyhow::Error) -> anyhow::Error {
    let msg = err.to_string();
    if msg.contains("-32000") || msg.to_lowercase().contains("authentication required") {
        return anyhow!(
            "Antigravity authentication required. Run `agy acp --login` (or interactive `agy`) once in your terminal to sign in with your Google subscription, or switch agy to `api_key` mode with GEMINI_API_KEY."
        );
    }
    err
}

fn normalize_todo_status(raw: &str) -> &'static str {
    match raw.to_lowercase().as_str() {
        "completed" | "done" | "finished" => "completed",
        "in_progress" | "inprogress" | "running" | "active" => "in_progress",
        _ => "pending",
    }
}

