use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection};

use crate::protocol::{Attachment, MessageRecord, SessionRecord, ToolCallRecord};

pub struct SessionStore {
    conn: Mutex<Connection>,
}

impl SessionStore {
    pub fn open_default() -> Result<Self> {
        let path = default_db_path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create data dir {}", parent.display()))?;
        }
        Self::open_path(path)
    }

    pub fn open_path(path: PathBuf) -> Result<Self> {
        let conn = Connection::open(&path)
            .with_context(|| format!("failed to open sqlite store at {}", path.display()))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                provider TEXT NOT NULL,
                external_id TEXT,
                model TEXT NOT NULL,
                cwd TEXT NOT NULL,
                title TEXT NOT NULL,
                auth_mode TEXT NOT NULL DEFAULT 'default',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_sessions_cwd ON sessions(cwd);

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                turn_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                thinking TEXT NOT NULL DEFAULT '',
                tool_calls_json TEXT NOT NULL DEFAULT '[]',
                attachments_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, created_at ASC);
            "#,
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn upsert_session(&self, session: &SessionRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO sessions (id, provider, external_id, model, cwd, title, auth_mode, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(id) DO UPDATE SET
                external_id = COALESCE(excluded.external_id, sessions.external_id),
                model = excluded.model,
                title = excluded.title,
                auth_mode = excluded.auth_mode,
                updated_at = excluded.updated_at
            "#,
            params![
                session.id,
                session.provider,
                session.external_id,
                session.model,
                session.cwd,
                session.title,
                session.auth_mode,
                session.created_at,
                session.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_session_external_id(&self, id: &str, external_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE sessions SET external_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![external_id, now, id],
        )?;
        Ok(())
    }

    pub fn update_session_title(&self, id: &str, title: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now, id],
        )?;
        Ok(())
    }

    pub fn update_session_model(&self, id: &str, model: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE sessions SET model = ?1, updated_at = ?2 WHERE id = ?3",
            params![model, now, id],
        )?;
        Ok(())
    }

    pub fn get_session(&self, id: &str) -> Result<Option<SessionRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, provider, external_id, model, cwd, title, auth_mode, created_at, updated_at
             FROM sessions WHERE id = ?1 OR external_id = ?1 LIMIT 1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(SessionRecord {
                id: row.get(0)?,
                provider: row.get(1)?,
                external_id: row.get(2)?,
                model: row.get(3)?,
                cwd: row.get(4)?,
                title: row.get(5)?,
                auth_mode: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn list_sessions(
        &self,
        provider: Option<&str>,
        cwd: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SessionRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, provider, external_id, model, cwd, title, auth_mode, created_at, updated_at
             FROM sessions WHERE 1=1",
        );
        let mut bind_values: Vec<String> = Vec::new();
        if let Some(p) = provider {
            if !p.is_empty() && p != "all" {
                sql.push_str(" AND provider = ?");
                bind_values.push(p.to_string());
            }
        }
        if let Some(c) = cwd {
            if !c.is_empty() {
                sql.push_str(" AND cwd = ?");
                bind_values.push(c.to_string());
            }
        }
        sql.push_str(" ORDER BY updated_at DESC LIMIT ");
        sql.push_str(&limit.min(200).to_string());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_values.iter()), |row| {
            Ok(SessionRecord {
                id: row.get(0)?,
                provider: row.get(1)?,
                external_id: row.get(2)?,
                model: row.get(3)?,
                cwd: row.get(4)?,
                title: row.get(5)?,
                auth_mode: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn append_message(&self, msg: &MessageRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let tool_calls_json = serde_json::to_string(&msg.tool_calls)?;
        let attachments_json = serde_json::to_string(&msg.attachments)?;
        conn.execute(
            r#"
            INSERT INTO messages (id, session_id, turn_id, role, content, thinking, tool_calls_json, attachments_json, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(id) DO UPDATE SET
                content = excluded.content,
                thinking = excluded.thinking,
                tool_calls_json = excluded.tool_calls_json,
                attachments_json = excluded.attachments_json
            "#,
            params![
                msg.id,
                msg.session_id,
                msg.turn_id,
                msg.role,
                msg.content,
                msg.thinking,
                tool_calls_json,
                attachments_json,
                msg.created_at,
            ],
        )?;
        conn.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![msg.created_at, msg.session_id],
        )?;
        Ok(())
    }

    pub fn get_messages(&self, session_id: &str) -> Result<Vec<MessageRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, turn_id, role, content, thinking, tool_calls_json, attachments_json, created_at
             FROM messages WHERE session_id = ?1 ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            let tc_str: String = row.get(6)?;
            let att_str: String = row.get(7)?;
            let tool_calls: Vec<ToolCallRecord> =
                serde_json::from_str(&tc_str).unwrap_or_default();
            let attachments: Vec<Attachment> = serde_json::from_str(&att_str).unwrap_or_default();
            Ok(MessageRecord {
                id: row.get(0)?,
                session_id: row.get(1)?,
                turn_id: row.get(2)?,
                role: row.get(3)?,
                content: row.get(4)?,
                thinking: row.get(5)?,
                tool_calls,
                attachments,
                created_at: row.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

pub fn default_db_path() -> Result<PathBuf> {
    if let Ok(custom) = std::env::var("NEOAGENT_DATA_DIR") {
        return Ok(PathBuf::from(custom).join("sessions.db"));
    }
    let base = dirs::data_local_dir()
        .or_else(dirs::home_dir)
        .context("could not resolve data directory")?;
    Ok(base.join("neoagent").join("sessions.db"))
}

pub fn cache_dir() -> Result<PathBuf> {
    if let Ok(custom) = std::env::var("NEOAGENT_CACHE_DIR") {
        let p = PathBuf::from(custom);
        std::fs::create_dir_all(&p)?;
        return Ok(p);
    }
    let base = dirs::cache_dir()
        .or_else(dirs::home_dir)
        .context("could not resolve cache directory")?;
    let p = base.join("neoagent");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}
