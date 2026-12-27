mod clipboard;
mod protocol;
mod providers;
mod render;
mod skills;
mod store;
mod tools;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use chrono::Utc;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch, Mutex};

use crate::protocol::{
    Attachment, MessageRecord, PermissionDecision, RpcNotification, RpcRequest, RpcResponse,
    SessionRecord,
};
use crate::providers::agy::AgyProvider;
use crate::providers::codex::CodexProvider;
use crate::providers::deepseek::DeepSeekProvider;
use crate::providers::{discover_providers, normalize_title, PermissionBroker, PromptContext};
use crate::store::SessionStore;

struct AppState {
    store: Arc<SessionStore>,
    permissions: Arc<PermissionBroker>,
    agy: Arc<AgyProvider>,
    codex: Arc<CodexProvider>,
    deepseek: Arc<DeepSeekProvider>,
    active_cancels: Mutex<HashMap<String, watch::Sender<bool>>>,
    out_tx: mpsc::UnboundedSender<String>,
    event_tx: mpsc::UnboundedSender<RpcNotification>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("neoagent-core {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--check") {
        let cwd = std::env::current_dir()
            .ok()
            .map(|d| d.to_string_lossy().to_string());
        let discovered_skills = skills::discover_skills(cwd.as_deref());
        let info = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "providers": discover_providers(),
            "clipboard": clipboard::detect_capabilities(),
            "mermaid_cli": render::has_mmdc(),
            "skills_dir": skills::user_skills_dir().map(|p| p.to_string_lossy().to_string()),
            "skills_count": discovered_skills.len(),
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }

    let store = Arc::new(SessionStore::open_default()?);
    let permissions = Arc::new(PermissionBroker::new());
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<RpcNotification>();

    // Forward notifications to stdout queue
    let out_tx_events = out_tx.clone();
    tokio::spawn(async move {
        while let Some(notif) = event_rx.recv().await {
            if let Ok(line) = serde_json::to_string(&notif) {
                let _ = out_tx_events.send(line);
            }
        }
    });

    // Dedicated stdout writer task (ensures atomic newline-delimited JSON frames)
    let writer_handle = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(mut line) = out_rx.recv().await {
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    });

    let state = Arc::new(AppState {
        store,
        permissions,
        agy: Arc::new(AgyProvider::new()),
        codex: Arc::new(CodexProvider::new()),
        deepseek: Arc::new(DeepSeekProvider::new()),
        active_cancels: Mutex::new(HashMap::new()),
        out_tx: out_tx.clone(),
        event_tx,
    });

    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: RpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = RpcResponse::err(Value::Null, -32700, format!("parse error: {}", e));
                if let Ok(s) = serde_json::to_string(&err_resp) {
                    let _ = out_tx.send(s);
                }
                continue;
            }
        };

        let st = Arc::clone(&state);
        tokio::spawn(async move {
            let id = req.id.clone();
            let result = handle_request(Arc::clone(&st), req).await;
            if let Some(req_id) = id {
                let resp = match result {
                    Ok(val) => RpcResponse::ok(req_id, val),
                    Err(e) => RpcResponse::err(req_id, -32000, e.to_string()),
                };
                if let Ok(s) = serde_json::to_string(&resp) {
                    let _ = st.out_tx.send(s);
                }
            }
        });
    }

    drop(out_tx);
    let _ = writer_handle.await;
    Ok(())
}

async fn handle_request(state: Arc<AppState>, req: RpcRequest) -> Result<Value> {
    let p = req.params;
    match req.method.as_str() {
        "initialize" => {
            let cwd = p.get("cwd").and_then(|v| v.as_str());
            let found_skills = skills::discover_skills(cwd);
            Ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "providers": discover_providers(),
                "clipboard": clipboard::detect_capabilities(),
                "mermaid_cli": render::has_mmdc(),
                "skills_dir": skills::user_skills_dir().map(|d| d.to_string_lossy().to_string()),
                "skills_count": found_skills.len(),
            }))
        }

        "skills/list" => {
            let cwd = p.get("cwd").and_then(|v| v.as_str());
            let list = skills::discover_skills(cwd);
            Ok(json!({
                "skills": list,
                "skills_dir": skills::user_skills_dir().map(|d| d.to_string_lossy().to_string()),
            }))
        }

        "skills/get" => {
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing skill name"))?;
            let cwd = p.get("cwd").and_then(|v| v.as_str());
            let detail = skills::load_skill(name, cwd)
                .ok_or_else(|| anyhow::anyhow!("skill '{}' not found in ~/.agents/skills", name))?;
            Ok(serde_json::to_value(detail)?)
        }

        "skills/resolve" => {
            let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let cwd = p.get("cwd").and_then(|v| v.as_str());
            let resolved = skills::resolve_prompt_skills(text, cwd);
            Ok(json!({
                "invoked": resolved.invoked,
                "augmented_prompt": resolved.augmented_prompt,
            }))
        }

        "provider/status" => Ok(json!({
            "providers": discover_providers(),
        })),

        "provider/models" => {
            let provider = p.get("provider").and_then(|v| v.as_str()).unwrap_or("agy");
            let cwd = p
                .get("cwd")
                .and_then(|v| v.as_str())
                .unwrap_or(".");
            if provider == "codex" {
                if let Ok(models) = state.codex.list_models(cwd).await {
                    if !models.is_empty() {
                        return Ok(json!({ "provider": provider, "models": models }));
                    }
                }
            }
            let found = discover_providers()
                .into_iter()
                .find(|info| info.id == provider)
                .map(|info| info.models)
                .unwrap_or_default();
            Ok(json!({ "provider": provider, "models": found }))
        }

        "session/create" => {
            let provider = p
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("agy")
                .to_string();
            let cwd = p
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    std::env::current_dir()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|_| ".".to_string())
                });
            let default_model = match provider.as_str() {
                "deepseek" => "deepseek-reasoner",
                "codex" => "default",
                _ => "auto",
            };
            let model = p
                .get("model")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(default_model)
                .to_string();
            let auth_mode = p
                .get("auth_mode")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(if provider == "deepseek" {
                    "api_key"
                } else {
                    "subscription"
                })
                .to_string();
            let title = p
                .get("title")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("New session")
                .to_string();
            let now = Utc::now().to_rfc3339();
            let session = SessionRecord {
                id: uuid::Uuid::new_v4().to_string(),
                provider,
                external_id: None,
                model,
                cwd,
                title,
                auth_mode,
                created_at: now.clone(),
                updated_at: now,
            };
            state.store.upsert_session(&session)?;
            Ok(serde_json::to_value(session)?)
        }

        "session/list" => {
            let provider = p.get("provider").and_then(|v| v.as_str());
            let cwd = p.get("cwd").and_then(|v| v.as_str());
            let include_remote = p
                .get("include_remote")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut sessions = state.store.list_sessions(provider, cwd, 60)?;

            // Optionally merge live sessions from `agy acp` / `codex app-server`
            if include_remote {
                let target_cwd = cwd.unwrap_or(".");
                if provider.is_none() || provider == Some("all") || provider == Some("agy") {
                    if let Ok(remote) = state.agy.list_remote_sessions(target_cwd).await {
                        for r in remote {
                            if !sessions
                                .iter()
                                .any(|s| s.id == r.id || s.external_id.as_deref() == Some(&r.id))
                            {
                                sessions.push(r);
                            }
                        }
                    }
                }
                if provider.is_none() || provider == Some("all") || provider == Some("codex") {
                    if let Ok(remote) = state.codex.list_remote_sessions(target_cwd).await {
                        for r in remote {
                            if !sessions
                                .iter()
                                .any(|s| s.id == r.id || s.external_id.as_deref() == Some(&r.id))
                            {
                                sessions.push(r);
                            }
                        }
                    }
                }
            }

            Ok(json!({ "sessions": sessions }))
        }

        "session/resume" => {
            let session_id = p
                .get("session_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing session_id"))?;
            let existing = state.store.get_session(session_id)?;
            let session = if let Some(s) = existing {
                s
            } else {
                // Importing a remote session ID directly (e.g., from agy or codex)
                let provider = p
                    .get("provider")
                    .and_then(|v| v.as_str())
                    .unwrap_or("agy")
                    .to_string();
                let cwd = p
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .unwrap_or(".")
                    .to_string();
                let now = Utc::now().to_rfc3339();
                let rec = SessionRecord {
                    id: session_id.to_string(),
                    provider,
                    external_id: Some(session_id.to_string()),
                    model: "auto".to_string(),
                    cwd,
                    title: format!("Resumed {}", &session_id[..session_id.len().min(8)]),
                    auth_mode: "subscription".to_string(),
                    created_at: now.clone(),
                    updated_at: now,
                };
                state.store.upsert_session(&rec)?;
                rec
            };
            let messages = state.store.get_messages(&session.id)?;
            Ok(json!({
                "session": session,
                "messages": messages,
            }))
        }

        "session/set_model" => {
            let session_id = p
                .get("session_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing session_id"))?;
            let model = p
                .get("model")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing model"))?;
            state.store.update_session_model(session_id, model)?;
            Ok(json!({ "ok": true, "session_id": session_id, "model": model }))
        }

        "session/prompt" => {
            let session_id = p
                .get("session_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing session_id"))?
                .to_string();
            let text = p
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let attachments: Vec<Attachment> = p
                .get("attachments")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let model = p
                .get("model")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let thinking_level = p
                .get("thinking_level")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            let session = state
                .store
                .get_session(&session_id)?
                .ok_or_else(|| anyhow::anyhow!("session not found: {}", session_id))?;

            let turn_id = uuid::Uuid::new_v4().to_string();

            // Update title on first prompt
            if session.title == "New session" && !text.trim().is_empty() {
                let _ = state
                    .store
                    .update_session_title(&session.id, &normalize_title(&text));
            }

            // Persist user message immediately
            let user_msg = MessageRecord {
                id: uuid::Uuid::new_v4().to_string(),
                session_id: session.id.clone(),
                turn_id: turn_id.clone(),
                role: "user".to_string(),
                content: text.clone(),
                thinking: String::new(),
                tool_calls: Vec::new(),
                attachments: attachments.clone(),
                created_at: Utc::now().to_rfc3339(),
            };
            state.store.append_message(&user_msg)?;

            let (cancel_tx, cancel_rx) = watch::channel(false);
            state
                .active_cancels
                .lock()
                .await
                .insert(session.id.clone(), cancel_tx);

            let _ = state.event_tx.send(RpcNotification::new(
                "turn/started",
                json!({
                    "session_id": session.id,
                    "turn_id": turn_id,
                    "provider": session.provider,
                    "model": model.clone().unwrap_or_else(|| session.model.clone()),
                }),
            ));

            // Resolve any `$skill-name` invocations from ~/.agents/skills and <cwd>/.agents/skills
            let resolved_skills = skills::resolve_prompt_skills(&text, Some(&session.cwd));
            let invoked_names: Vec<String> = resolved_skills
                .invoked
                .iter()
                .map(|s| s.name.clone())
                .collect();
            if !invoked_names.is_empty() {
                let _ = state.event_tx.send(RpcNotification::new(
                    "skills/invoked",
                    json!({
                        "session_id": session.id,
                        "turn_id": turn_id,
                        "skills": resolved_skills.invoked,
                    }),
                ));
            }
            let provider_prompt = resolved_skills.augmented_prompt;

            let st = Arc::clone(&state);
            let turn_id_bg = turn_id.clone();
            let sid_bg = session.id.clone();

            tokio::spawn(async move {
                let ctx = PromptContext {
                    session: session.clone(),
                    turn_id: turn_id_bg.clone(),
                    text: provider_prompt,
                    attachments,
                    model,
                    thinking_level,
                    events: st.event_tx.clone(),
                    store: Arc::clone(&st.store),
                    permissions: Arc::clone(&st.permissions),
                    cancel_rx,
                };

                let res = match session.provider.as_str() {
                    "agy" => st.agy.run_prompt(ctx).await,
                    "codex" => st.codex.run_prompt(ctx).await,
                    "deepseek" => st.deepseek.run_prompt(ctx).await,
                    other => Err(anyhow::anyhow!("unsupported provider '{}'", other)),
                };

                let was_cancelled = st
                    .active_cancels
                    .lock()
                    .await
                    .remove(&sid_bg)
                    .map(|tx| *tx.borrow())
                    .unwrap_or(false);

                match res {
                    Ok((assistant_text, thinking, tool_calls)) => {
                        let assistant_msg = MessageRecord {
                            id: uuid::Uuid::new_v4().to_string(),
                            session_id: sid_bg.clone(),
                            turn_id: turn_id_bg.clone(),
                            role: "assistant".to_string(),
                            content: assistant_text,
                            thinking,
                            tool_calls,
                            attachments: Vec::new(),
                            created_at: Utc::now().to_rfc3339(),
                        };
                        let _ = st.store.append_message(&assistant_msg);
                        let _ = st.event_tx.send(RpcNotification::new(
                            "turn/completed",
                            json!({
                                "session_id": sid_bg,
                                "turn_id": turn_id_bg,
                                "status": if was_cancelled { "cancelled" } else { "completed" },
                            }),
                        ));
                    }
                    Err(e) => {
                        let _ = st.event_tx.send(RpcNotification::new(
                            "turn/completed",
                            json!({
                                "session_id": sid_bg,
                                "turn_id": turn_id_bg,
                                "status": if was_cancelled { "cancelled" } else { "error" },
                                "error": e.to_string(),
                            }),
                        ));
                    }
                }
            });

            Ok(json!({
                "accepted": true,
                "session_id": session_id,
                "turn_id": turn_id,
            }))
        }

        "session/cancel" => {
            let session_id = p
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let cancelled = if let Some(tx) = state.active_cancels.lock().await.get(session_id) {
                let _ = tx.send(true);
                true
            } else {
                false
            };
            Ok(json!({ "cancelled": cancelled }))
        }

        "permission/respond" => {
            let request_id = p
                .get("request_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing request_id"))?;
            let decision = p
                .get("decision")
                .and_then(|v| v.as_str())
                .unwrap_or("deny")
                .to_string();
            let resolved = state
                .permissions
                .resolve(request_id, PermissionDecision { decision })
                .await;
            Ok(json!({ "resolved": resolved }))
        }

        "render/table" => {
            let md = p.get("markdown").and_then(|v| v.as_str()).unwrap_or("");
            let max_width = p.get("max_width").and_then(|v| v.as_u64()).map(|v| v as usize);
            let rendered = render::parse_and_render_table(md, max_width);
            Ok(serde_json::to_value(rendered)?)
        }

        "render/mermaid" => {
            let source = p.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let prefer_png = p.get("prefer_png").and_then(|v| v.as_bool()).unwrap_or(true);
            let rendered = render::render_mermaid(source, prefer_png).await?;
            Ok(serde_json::to_value(rendered)?)
        }

        "clipboard/copy_rich" => {
            let kind = p.get("kind").and_then(|v| v.as_str()).unwrap_or("text");
            let msg = match kind {
                "table" => {
                    let html = p.get("html").and_then(|v| v.as_str());
                    let plain = p
                        .get("plain")
                        .or_else(|| p.get("content"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if let Some(h) = html {
                        clipboard::copy_html_and_plain(h, plain)?
                    } else {
                        let rendered = render::parse_and_render_table(plain, None);
                        clipboard::copy_html_and_plain(&rendered.html, &rendered.gfm)?
                    }
                }
                "image" | "mermaid" => {
                    if let Some(img_path) = p.get("image_path").and_then(|v| v.as_str()) {
                        clipboard::copy_image_file(img_path)?
                    } else {
                        let txt = p.get("content").and_then(|v| v.as_str()).unwrap_or("");
                        clipboard::copy_plain_text(txt)?
                    }
                }
                _ => {
                    let txt = p.get("content").and_then(|v| v.as_str()).unwrap_or("");
                    clipboard::copy_plain_text(txt)?
                }
            };
            Ok(json!({ "ok": true, "message": msg }))
        }

        "clipboard/paste_image" => {
            let pasted = clipboard::paste_image_to_cache()?;
            Ok(serde_json::to_value(pasted)?)
        }

        other => Err(anyhow::anyhow!("unknown RPC method '{}'", other)),
    }
}
