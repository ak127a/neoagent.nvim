pub mod agy;
pub mod codex;
pub mod deepseek;

use std::collections::HashMap;
use std::process::Command;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::protocol::{
    Attachment, PermissionDecision, ProviderInfo, RpcNotification, SessionRecord,
};
use crate::store::SessionStore;

pub type EventTx = mpsc::UnboundedSender<RpcNotification>;

/// Broker that pairs outbound `permission/request` notifications to Neovim
/// with the user's `permission/respond` replies.
#[derive(Default)]
pub struct PermissionBroker {
    pending: Mutex<HashMap<String, oneshot::Sender<PermissionDecision>>>,
    session_allow_all: Mutex<HashMap<String, bool>>,
}

impl PermissionBroker {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn is_session_auto_allowed(&self, session_id: &str) -> bool {
        *self
            .session_allow_all
            .lock()
            .await
            .get(session_id)
            .unwrap_or(&false)
    }

    pub async fn request(
        &self,
        events: &EventTx,
        session_id: &str,
        provider: &str,
        tool_name: &str,
        title: &str,
        description: &str,
        command: Option<&str>,
        diff: Option<&str>,
    ) -> PermissionDecision {
        if self.is_session_auto_allowed(session_id).await {
            return PermissionDecision {
                decision: "allow_session".to_string(),
            };
        }

        let request_id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(request_id.clone(), tx);

        let _ = events.send(RpcNotification::new(
            "permission/request",
            json!({
                "request_id": request_id,
                "session_id": session_id,
                "provider": provider,
                "tool_name": tool_name,
                "title": title,
                "description": description,
                "command": command,
                "diff": diff,
            }),
        ));

        match rx.await {
            Ok(dec) => {
                if dec.decision == "allow_session" {
                    self.session_allow_all
                        .lock()
                        .await
                        .insert(session_id.to_string(), true);
                }
                dec
            }
            Err(_) => PermissionDecision {
                decision: "deny".to_string(),
            },
        }
    }

    pub async fn resolve(&self, request_id: &str, decision: PermissionDecision) -> bool {
        if let Some(tx) = self.pending.lock().await.remove(request_id) {
            let _ = tx.send(decision);
            true
        } else {
            false
        }
    }
}

pub struct PromptContext {
    pub session: SessionRecord,
    pub turn_id: String,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
    pub events: EventTx,
    pub store: Arc<SessionStore>,
    pub permissions: Arc<PermissionBroker>,
    pub cancel_rx: tokio::sync::watch::Receiver<bool>,
}

pub fn command_exists(bin: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {} >/dev/null 2>&1", bin))
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn discover_providers() -> Vec<ProviderInfo> {
    let agy_bin = std::env::var("NEOAGENT_AGY_BIN").unwrap_or_else(|_| "agy".to_string());
    let agy_installed = command_exists(&agy_bin);
    let gemini_key_set = std::env::var("GEMINI_API_KEY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let agy_auth_ready = agy_installed || gemini_key_set;

    let codex_bin = std::env::var("NEOAGENT_CODEX_BIN").unwrap_or_else(|_| "codex".to_string());
    let codex_installed = command_exists(&codex_bin);
    let openai_key_set = std::env::var("OPENAI_API_KEY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let codex_auth_ready = codex_installed || openai_key_set;

    let deepseek_key_set = std::env::var("DEEPSEEK_API_KEY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);

    vec![
        ProviderInfo {
            id: "agy".to_string(),
            name: "Google Antigravity (Gemini)".to_string(),
            protocol: "ACP v1 (agy acp)".to_string(),
            installed: agy_installed,
            auth_ready: agy_auth_ready,
            auth_modes: vec![
                "subscription".to_string(),
                "api_key".to_string(),
                "enterprise".to_string(),
            ],
            default_model: "auto".to_string(),
            models: vec![
                "auto".to_string(),
                "gemini-neon".to_string(),
                "gemini-helium".to_string(),
                "gemini-carbon".to_string(),
            ],
            status_detail: if agy_installed {
                "Official `agy acp` binary detected (reuses `agy` login or isolated GEMINI_API_KEY)"
                    .to_string()
            } else {
                "Install Antigravity CLI (`agy`) and sign in with `agy` or `agy acp --login`"
                    .to_string()
            },
            tos_note: "Uses official `agy acp` stdio harness with honest client identity. Single-account human-initiated interactive sessions only; use `api_key` mode for automation."
                .to_string(),
        },
        ProviderInfo {
            id: "codex".to_string(),
            name: "OpenAI Codex (ChatGPT Plan)".to_string(),
            protocol: "Codex App Server (codex app-server)".to_string(),
            installed: codex_installed,
            auth_ready: codex_auth_ready,
            auth_modes: vec!["subscription".to_string(), "api_key".to_string()],
            default_model: "default".to_string(),
            models: vec![
                "default".to_string(),
                "gpt-6.1-sol".to_string(),
                "gpt-5.3-codex".to_string(),
                "o4-mini".to_string(),
            ],
            status_detail: if codex_installed {
                "Official `codex app-server` binary detected (reuses ChatGPT `codex login` store)"
                    .to_string()
            } else {
                "Install Codex CLI (`npm i -g @openai/codex`) and run `codex login`".to_string()
            },
            tos_note: "Uses official `codex app-server` JSON-RPC harness; credentials remain inside Codex's own store."
                .to_string(),
        },
        ProviderInfo {
            id: "deepseek".to_string(),
            name: "DeepSeek API".to_string(),
            protocol: "Direct HTTPS API + Local Agent Harness".to_string(),
            installed: true,
            auth_ready: deepseek_key_set,
            auth_modes: vec!["api_key".to_string()],
            default_model: "deepseek-reasoner".to_string(),
            models: vec![
                "deepseek-reasoner".to_string(),
                "deepseek-chat".to_string(),
            ],
            status_detail: if deepseek_key_set {
                "DEEPSEEK_API_KEY configured".to_string()
            } else {
                "Export DEEPSEEK_API_KEY in your shell to enable DeepSeek".to_string()
            },
            tos_note: "Official DeepSeek Chat Completions API with local workspace tool loop and interactive permission approvals."
                .to_string(),
        },
    ]
}

pub fn emit_notice(events: &EventTx, provider: &str, level: &str, message: impl Into<String>) {
    let _ = events.send(RpcNotification::new(
        "provider/notice",
        json!({
            "provider": provider,
            "level": level,
            "message": message.into(),
        }),
    ));
}

pub fn extract_text_from_value(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(arr) = v.as_array() {
        let mut out = String::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|x| x.as_str()) {
                out.push_str(t);
            } else if let Some(s) = item.as_str() {
                out.push_str(s);
            }
        }
        return out;
    }
    if let Some(t) = v.get("text").and_then(|x| x.as_str()) {
        return t.to_string();
    }
    String::new()
}

pub fn normalize_title(prompt: &str) -> String {
    let first = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New session")
        .trim();
    if first.chars().count() > 54 {
        let truncated: String = first.chars().take(53).collect();
        format!("{}…", truncated)
    } else {
        first.to_string()
    }
}

