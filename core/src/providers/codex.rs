use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};

use crate::protocol::{RpcNotification, SessionRecord, ToolCallRecord};
use crate::providers::PromptContext;

/// Official OpenAI Codex App Server provider (`codex app-server`).
///
/// Uses OpenAI's documented bidirectional JSON-RPC over stdio protocol:
/// - Reuses the user's ChatGPT subscription login from `codex login` (credentials
///   stay strictly inside Codex's own credential store).
/// - Also supports `OPENAI_API_KEY` when `auth_mode == "api_key"`.
/// - Streams agent message deltas, reasoning summaries, tool calls, diffs,
///   token usage, and interactive approval requests.
pub struct CodexProvider {
    runtime: Mutex<Option<Arc<CodexProcess>>>,
}

struct CodexProcess {
    auth_mode: String,
    cwd: String,
    stdin: Mutex<ChildStdin>,
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, oneshot::Sender<Result<Value>>>>,
    active_turn: Mutex<Option<ActiveCodexTurn>>,
    _child: Mutex<Child>,
}

struct ActiveCodexTurn {
    session_id: String,
    turn_id: String,
    events: crate::providers::EventTx,
    permissions: Arc<crate::providers::PermissionBroker>,
    text_acc: Arc<Mutex<String>>,
    thinking_acc: Arc<Mutex<String>>,
    tools_acc: Arc<Mutex<Vec<ToolCallRecord>>>,
    done_tx: Mutex<Option<oneshot::Sender<Result<()>>>>,
}

impl CodexProvider {
    pub fn new() -> Self {
        Self {
            runtime: Mutex::new(None),
        }
    }

    async fn ensure_process(&self, cwd: &str, auth_mode: &str) -> Result<Arc<CodexProcess>> {
        let mut guard = self.runtime.lock().await;
        if let Some(existing) = guard.as_ref() {
            if existing.auth_mode == auth_mode && existing.cwd == cwd {
                return Ok(Arc::clone(existing));
            }
        }

        let bin = std::env::var("NEOAGENT_CODEX_BIN").unwrap_or_else(|_| "codex".to_string());
        let mut cmd = Command::new(&bin);
        cmd.arg("app-server")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if auth_mode == "subscription" {
            // Keep Codex in ChatGPT subscription login mode rather than accidentally billing API key
            cmd.env_remove("OPENAI_API_KEY");
        } else if auth_mode == "api_key" {
            if std::env::var("OPENAI_API_KEY")
                .map(|v| v.trim().is_empty())
                .unwrap_or(true)
            {
                return Err(anyhow!(
                    "OPENAI_API_KEY is not set; switch codex auth_mode to 'subscription' (ChatGPT plan via `codex login`) or export OPENAI_API_KEY"
                ));
            }
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "failed to launch '{} app-server'. Install Codex CLI and run `codex login` to sign in with ChatGPT.",
                bin
            )
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("missing codex stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing codex stdout"))?;

        let proc = Arc::new(CodexProcess {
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
            let mut pend = proc_reader.pending.lock().await;
            for (_, tx) in pend.drain() {
                let _ = tx.send(Err(anyhow!("codex app-server exited unexpectedly")));
            }
            if let Some(turn) = proc_reader.active_turn.lock().await.as_ref() {
                if let Some(tx) = turn.done_tx.lock().await.take() {
                    let _ = tx.send(Err(anyhow!("codex app-server exited mid-turn")));
                }
            }
        });

        let _init = proc
            .call(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "neoagent.nvim",
                        "title": "NeoAgent",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )
            .await
            .context("codex app-server initialize failed")?;

        proc.notify("initialized", json!({})).await?;

        *guard = Some(Arc::clone(&proc));
        Ok(proc)
    }

    pub async fn list_models(&self, cwd: &str) -> Result<Vec<String>> {
        let proc = self.ensure_process(cwd, "subscription").await?;
        let resp = proc.call("model/list", json!({})).await?;
        let mut models = Vec::new();
        if let Some(arr) = resp
            .get("data")
            .or_else(|| resp.get("models"))
            .and_then(|v| v.as_array())
        {
            for m in arr {
                if let Some(id) = m.get("id").or_else(|| m.get("model")).and_then(|v| v.as_str()) {
                    models.push(id.to_string());
                }
            }
        }
        Ok(models)
    }

    pub async fn list_remote_sessions(&self, cwd: &str) -> Result<Vec<SessionRecord>> {
        let proc = self.ensure_process(cwd, "subscription").await?;
        let resp = proc
            .call("thread/list", json!({ "limit": 40, "cwd": cwd }))
            .await?;
        let mut out = Vec::new();
        if let Some(arr) = resp
            .get("data")
            .or_else(|| resp.get("threads"))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                let tid = item
                    .get("id")
                    .or_else(|| item.get("threadId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if tid.is_empty() {
                    continue;
                }
                let title = item
                    .get("preview")
                    .or_else(|| item.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex thread")
                    .to_string();
                let updated = item
                    .get("updatedAt")
                    .or_else(|| item.get("createdAt"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
                out.push(SessionRecord {
                    id: tid.to_string(),
                    provider: "codex".to_string(),
                    external_id: Some(tid.to_string()),
                    model: item
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("default")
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

        let thread_id = if let Some(ext) = ctx.session.external_id.clone() {
            let _ = proc
                .call(
                    "thread/resume",
                    json!({
                        "threadId": ext,
                        "cwd": ctx.session.cwd,
                    }),
                )
                .await;
            ext
        } else {
            let mut start_params = json!({ "cwd": ctx.session.cwd });
            if let Some(model) = ctx.model.as_deref() {
                if !model.is_empty() && model != "default" && model != "auto" {
                    start_params["model"] = json!(model);
                }
            }
            let res = proc.call("thread/start", start_params).await?;
            let tid = res
                .get("thread")
                .and_then(|t| t.get("id"))
                .or_else(|| res.get("threadId"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("codex thread/start returned no thread id"))?
                .to_string();
            let _ = ctx
                .store
                .update_session_external_id(&ctx.session.id, &tid);
            tid
        };

        let mut input_items = vec![json!({
            "type": "text",
            "text": ctx.text,
        })];
        for att in &ctx.attachments {
            if att.kind == "image" {
                input_items.push(json!({
                    "type": "localImage",
                    "path": att.path,
                }));
            }
        }

        let text_acc = Arc::new(Mutex::new(String::new()));
        let thinking_acc = Arc::new(Mutex::new(String::new()));
        let tools_acc = Arc::new(Mutex::new(Vec::<ToolCallRecord>::new()));
        let (done_tx, done_rx) = oneshot::channel();

        {
            let mut active = proc.active_turn.lock().await;
            *active = Some(ActiveCodexTurn {
                session_id: ctx.session.id.clone(),
                turn_id: ctx.turn_id.clone(),
                events: ctx.events.clone(),
                permissions: Arc::clone(&ctx.permissions),
                text_acc: Arc::clone(&text_acc),
                thinking_acc: Arc::clone(&thinking_acc),
                tools_acc: Arc::clone(&tools_acc),
                done_tx: Mutex::new(Some(done_tx)),
            });
        }

        let mut turn_params = json!({
            "threadId": thread_id,
            "input": input_items,
        });
        if let Some(model) = ctx.model.as_deref() {
            if !model.is_empty() && model != "default" && model != "auto" {
                turn_params["model"] = json!(model);
            }
        }
        if let Some(effort) = ctx.thinking_level.as_deref() {
            if !effort.is_empty() {
                turn_params["effort"] = json!(effort.to_lowercase());
            }
        }

        let start_res = proc.call("turn/start", turn_params).await;
        if let Err(e) = start_res {
            *proc.active_turn.lock().await = None;
            return Err(e);
        }

        let codex_turn_id = start_res
            .ok()
            .and_then(|v| {
                v.get("turn")
                    .and_then(|t| t.get("id"))
                    .or_else(|| v.get("turnId"))
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();

        // Watch for cancel -> send `turn/interrupt`
        let proc_cancel = Arc::clone(&proc);
        let cancel_tid = thread_id.clone();
        let cancel_turn_id = codex_turn_id.clone();
        let cancel_task = tokio::spawn(async move {
            while ctx.cancel_rx.changed().await.is_ok() {
                if *ctx.cancel_rx.borrow() {
                    let _ = proc_cancel
                        .call(
                            "turn/interrupt",
                            json!({
                                "threadId": cancel_tid,
                                "turnId": cancel_turn_id,
                            }),
                        )
                        .await;
                    break;
                }
            }
        });

        let wait_res = done_rx
            .await
            .map_err(|_| anyhow!("codex turn completion channel closed"))?;
        cancel_task.abort();
        *proc.active_turn.lock().await = None;
        wait_res?;

        let final_text = text_acc.lock().await.clone();
        let final_thinking = thinking_acc.lock().await.clone();
        let final_tools = tools_acc.lock().await.clone();
        Ok((final_text, final_thinking, final_tools))
    }
}

impl CodexProcess {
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
            "method": method,
            "id": id,
            "params": params,
        }))
        .await?;
        rx.await
            .map_err(|_| anyhow!("codex app-server response channel closed"))?
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.send_json(&json!({
            "method": method,
            "params": params,
        }))
        .await
    }

    async fn respond(&self, id: Value, result: Value) -> Result<()> {
        self.send_json(&json!({
            "id": id,
            "result": result,
        }))
        .await
    }

    async fn handle_incoming(self: &Arc<Self>, msg: Value) {
        // 1. Response to outgoing request
        if msg.get("method").is_none() {
            if let Some(id) = msg.get("id").and_then(|v| v.as_i64()) {
                if let Some(tx) = self.pending.lock().await.remove(&id) {
                    if let Some(err) = msg.get("error") {
                        let m = err
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("codex app-server error");
                        let _ = tx.send(Err(anyhow!("{}", m)));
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

        // 2. Approval requests from Codex app-server
        if method == "item/commandExecution/requestApproval"
            || method == "item/fileChange/requestApproval"
        {
            let req_id = msg.get("id").cloned().unwrap_or(Value::Null);
            let proc_clone = Arc::clone(self);
            let method_owned = method.to_string();
            tokio::spawn(async move {
                let is_cmd = method_owned.contains("commandExecution");
                let cmd_str = params
                    .get("command")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let reason = params
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex requested approval")
                    .to_string();
                let title = if is_cmd {
                    format!(
                        "Codex Bash: {}",
                        cmd_str.as_deref().unwrap_or("shell command")
                    )
                } else {
                    "Codex File Change".to_string()
                };

                let sink_info = {
                    let active = proc_clone.active_turn.lock().await;
                    active.as_ref().map(|s| {
                        (
                            s.session_id.clone(),
                            s.events.clone(),
                            Arc::clone(&s.permissions),
                        )
                    })
                };

                let codex_decision = if let Some((sid, events, perms)) = sink_info {
                    let d = perms
                        .request(
                            &events,
                            &sid,
                            "codex",
                            if is_cmd { "command" } else { "file_change" },
                            &title,
                            &reason,
                            cmd_str.as_deref(),
                            None,
                        )
                        .await;
                    match d.decision.as_str() {
                        "allow_session" => "acceptForSession",
                        "allow" => "accept",
                        _ => "decline",
                    }
                } else {
                    "decline"
                };

                let _ = proc_clone
                    .respond(req_id, json!({ "decision": codex_decision }))
                    .await;
            });
            return;
        }

        // 3. Streaming notifications
        let active = self.active_turn.lock().await;
        let Some(sink) = active.as_ref() else {
            return;
        };

        match method {
            "item/agentMessage/delta" => {
                if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                    sink.text_acc.lock().await.push_str(delta);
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
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                    sink.thinking_acc.lock().await.push_str(delta);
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
            "item/started" => {
                if let Some(item) = params.get("item") {
                    let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if item_type == "commandExecution" || item_type == "fileChange" || item_type == "mcpToolCall" {
                        let call_id = item
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("codex_tool")
                            .to_string();
                        let title = if item_type == "commandExecution" {
                            format!(
                                "Bash: {}",
                                item.get("command").and_then(|v| v.as_str()).unwrap_or("cmd")
                            )
                        } else if item_type == "fileChange" {
                            "Edit workspace files".to_string()
                        } else {
                            item.get("tool")
                                .and_then(|v| v.as_str())
                                .unwrap_or("MCP Tool")
                                .to_string()
                        };
                        let raw_in = serde_json::to_string_pretty(item).unwrap_or_default();
                        sink.tools_acc.lock().await.push(ToolCallRecord {
                            call_id: call_id.clone(),
                            name: item_type.to_string(),
                            title: title.clone(),
                            input_summary: title.clone(),
                            input_full: raw_in.clone(),
                            output: String::new(),
                            diff: None,
                            status: "running".to_string(),
                            duration_ms: 0,
                        });
                        let _ = sink.events.send(RpcNotification::new(
                            "tool/started",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "call_id": call_id,
                                "name": item_type,
                                "title": title,
                                "input_summary": title,
                                "input_full": raw_in,
                            }),
                        ));
                    }
                }
            }
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                let call_id = params
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("codex_tool")
                    .to_string();
                let delta = params.get("delta").and_then(|v| v.as_str()).unwrap_or("");
                if !delta.is_empty() {
                    let mut tools = sink.tools_acc.lock().await;
                    if let Some(t) = tools.iter_mut().find(|t| t.call_id == call_id) {
                        t.output.push_str(delta);
                        let _ = sink.events.send(RpcNotification::new(
                            "tool/output",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "call_id": call_id,
                                "output": t.output,
                                "status": "running",
                            }),
                        ));
                    }
                }
            }
            "item/completed" => {
                if let Some(item) = params.get("item") {
                    let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if item_type == "commandExecution" || item_type == "fileChange" || item_type == "mcpToolCall" {
                        let call_id = item
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("codex_tool")
                            .to_string();
                        let status_ok = item.get("status").and_then(|v| v.as_str()) != Some("failed");
                        let output = item
                            .get("aggregatedOutput")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_default();
                        let mut tools = sink.tools_acc.lock().await;
                        let final_out = if let Some(t) = tools.iter_mut().find(|t| t.call_id == call_id) {
                            if !output.is_empty() {
                                t.output = output;
                            }
                            t.status = if status_ok { "ok" } else { "error" }.to_string();
                            t.output.clone()
                        } else {
                            output
                        };
                        let _ = sink.events.send(RpcNotification::new(
                            "tool/completed",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "call_id": call_id,
                                "status": if status_ok { "ok" } else { "error" },
                                "output": final_out,
                                "duration_ms": 0,
                            }),
                        ));
                    }
                }
            }
            "turn/plan/updated" | "plan/updated" => {
                if let Some(plan) = params
                    .get("plan")
                    .or_else(|| params.get("entries"))
                    .or_else(|| params.get("items"))
                    .and_then(|v| v.as_array())
                {
                    let items: Vec<Value> = plan
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, e)| {
                            let content = e
                                .get("step")
                                .or_else(|| e.get("content"))
                                .or_else(|| e.get("text"))
                                .and_then(|v| v.as_str())?;
                            let raw_status = e
                                .get("status")
                                .and_then(|v| v.as_str())
                                .unwrap_or("pending")
                                .to_lowercase();
                            let status = match raw_status.as_str() {
                                "completed" | "done" | "finished" => "completed",
                                "in_progress" | "inprogress" | "running" | "active" => "in_progress",
                                _ => "pending",
                            };
                            Some(json!({
                                "id": format!("codex-{}", idx + 1),
                                "content": content,
                                "status": status,
                                "priority": e.get("priority").and_then(|v| v.as_str()).unwrap_or("medium"),
                            }))
                        })
                        .collect();
                    if !items.is_empty() {
                        let _ = sink.events.send(RpcNotification::new(
                            "turn/todos",
                            json!({
                                "session_id": sink.session_id,
                                "turn_id": sink.turn_id,
                                "provider": "codex",
                                "items": items,
                            }),
                        ));
                    }
                }
            }
            "thread/tokenUsage/updated" => {
                let usage = params.get("tokenUsage").unwrap_or(&params);
                let _ = sink.events.send(RpcNotification::new(
                    "turn/usage",
                    json!({
                        "session_id": sink.session_id,
                        "turn_id": sink.turn_id,
                        "input_tokens": usage.get("inputTokens").or_else(|| usage.get("input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                        "output_tokens": usage.get("outputTokens").or_else(|| usage.get("output_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                    }),
                ));
            }
            "turn/completed" => {
                let status = params
                    .get("turn")
                    .and_then(|t| t.get("status"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("completed");
                if let Some(tx) = sink.done_tx.lock().await.take() {
                    if status == "completed" || status == "interrupted" {
                        let _ = tx.send(Ok(()));
                    } else {
                        let err_msg = params
                            .get("turn")
                            .and_then(|t| t.get("error"))
                            .and_then(|e| e.get("message").and_then(|v| v.as_str()).or_else(|| e.as_str()))
                            .unwrap_or("Codex turn failed");
                        let _ = tx.send(Err(anyhow!("{}", err_msg)));
                    }
                }
            }
            _ => {}
        }
    }
}
