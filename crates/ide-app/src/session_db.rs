//! SQLite-backed session store (replaces the append-only JSONL log as the
//! primary persistence backend).
//!
//! Why: the JSONL log appends a **full session snapshot per save** and replays
//! the whole file on load. SQLite gives one row per session (O(new) writes),
//! atomic/transactional saves (safe with a GUI + daemon sharing the file), and
//! an **FTS5 index** for full-text search instead of scanning every message.
//!
//! The schema:
//!   `sessions(id, project_id, title, updated_ms, message_count, data)`
//!     - `data` is the full `Session` JSON (so load is loss-free).
//!   `messages_fts(session_id, text)` — an FTS5 table of message text.
//!
//! Legacy `<project>.jsonl` / `<project>.json` files are migrated on first load.

use std::path::{Path, PathBuf};

use ide_core::ids::{ProjectId, SessionId};
use ide_core::session::Session;
use rusqlite::{params, Connection, OptionalExtension};

pub struct SessionDb {
    conn: Connection,
}

impl SessionDb {
    /// Open (creating if needed) the database under `root`.
    pub fn open(root: &Path) -> rusqlite::Result<Self> {
        if let Err(err) = std::fs::create_dir_all(root) {
            tracing::warn!(error = %err, "could not create sessions dir");
        }
        let conn = Connection::open(Self::path(root))?;
        // The GUI's background project loader and `rushd` share this file; wait
        // briefly instead of failing on a concurrent write lock.
        let _ = conn.busy_timeout(std::time::Duration::from_millis(2000));
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS sessions (
                 id            TEXT PRIMARY KEY,
                 project_id    TEXT NOT NULL,
                 title         TEXT NOT NULL,
                 updated_ms    INTEGER NOT NULL,
                 created_ms    INTEGER NOT NULL DEFAULT 0,
                 model         TEXT,
                 message_count INTEGER NOT NULL DEFAULT 0,
                 data          TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS sessions_project
                 ON sessions(project_id, updated_ms);
             CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts
                 USING fts5(session_id UNINDEXED, text, tokenize='unicode61');",
        )?;
        // Tolerate databases created before the metadata columns existed.
        let _ = conn.execute(
            "ALTER TABLE sessions ADD COLUMN created_ms INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN model TEXT", []);
        Ok(Self { conn })
    }

    pub fn path(root: &Path) -> PathBuf {
        root.join("sessions.db")
    }

    /// Session metadata for the Home list — no message bodies, so opening a
    /// project doesn't deserialize every chat's history.
    pub fn load_meta(&self, project_id: ProjectId) -> Vec<Session> {
        let mut stmt = match self.conn.prepare(
            "SELECT id, title, updated_ms, created_ms, model
             FROM sessions WHERE project_id = ?1 ORDER BY updated_ms ASC",
        ) {
            Ok(stmt) => stmt,
            Err(err) => {
                tracing::warn!(error = %err, "session db prepare failed");
                return Vec::new();
            }
        };
        let rows = stmt.query_map(params![project_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        });
        let mut out = Vec::new();
        if let Ok(rows) = rows {
            for (id, title, updated_ms, created_ms, model) in rows.flatten() {
                let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
                    continue;
                };
                out.push(Session {
                    id: SessionId(uuid),
                    project_id,
                    title,
                    messages: Vec::new(),
                    created_ms: created_ms.max(0) as u64,
                    updated_ms: updated_ms.max(0) as u64,
                    model,
                });
            }
        }
        out
    }

    /// A session with its full message history (called when a chat is opened).
    pub fn load_session(&self, session_id: SessionId) -> Option<Session> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM sessions WHERE id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        data.and_then(|data| serde_json::from_str::<Session>(&data).ok())
    }

    /// Insert or replace a session, appending only the *new* messages to the
    /// full-text index (sessions grow append-only in practice).
    pub fn upsert(&self, session: &Session) -> rusqlite::Result<()> {
        let id = session.id.to_string();
        let old_count: usize = self
            .conn
            .query_row(
                "SELECT message_count FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0) as usize;

        let data = serde_json::to_string(session)
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
        self.conn.execute(
            "INSERT INTO sessions (id, project_id, title, updated_ms, created_ms, model, message_count, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 project_id    = excluded.project_id,
                 title         = excluded.title,
                 updated_ms    = excluded.updated_ms,
                 created_ms    = excluded.created_ms,
                 model         = excluded.model,
                 message_count = excluded.message_count,
                 data          = excluded.data",
            params![
                id,
                session.project_id.to_string(),
                session.title,
                session.updated_ms as i64,
                session.created_ms as i64,
                session.model,
                session.messages.len() as i64,
                data,
            ],
        )?;

        let new_count = session.messages.len();
        if new_count < old_count {
            // History shrank/rewrote: reindex this session from scratch.
            self.conn.execute(
                "DELETE FROM messages_fts WHERE session_id = ?1",
                params![session.id.to_string()],
            )?;
        }
        let start = if new_count < old_count { 0 } else { old_count };
        for message in &session.messages[start.min(new_count)..] {
            self.conn.execute(
                "INSERT INTO messages_fts (session_id, text) VALUES (?1, ?2)",
                params![session.id.to_string(), message.text_content()],
            )?;
        }
        Ok(())
    }

    /// Session ids in `project_id` whose title or message text matches `query`.
    pub fn search(&self, project_id: ProjectId, query: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let query = query.trim();
        if query.is_empty() {
            return out;
        }

        // Title (case-insensitive substring).
        let pattern = format!("%{}%", query.to_lowercase());
        if let Ok(mut stmt) = self
            .conn
            .prepare("SELECT id FROM sessions WHERE project_id = ?1 AND lower(title) LIKE ?2")
        {
            if let Ok(rows) = stmt.query_map(params![project_id.to_string(), pattern], |row| {
                row.get::<_, String>(0)
            }) {
                for id in rows.flatten() {
                    out.push(id);
                }
            }
        }

        // Message text via FTS5 (prefix tokens, AND-ed).
        if let Some(expression) = fts_query(query) {
            if let Ok(mut stmt) = self.conn.prepare(
                "SELECT DISTINCT session_id FROM messages_fts
                 WHERE messages_fts MATCH ?1
                   AND session_id IN (SELECT id FROM sessions WHERE project_id = ?2)",
            ) {
                if let Ok(rows) = stmt
                    .query_map(params![expression, project_id.to_string()], |row| {
                        row.get::<_, String>(0)
                    })
                {
                    for id in rows.flatten() {
                        if !out.contains(&id) {
                            out.push(id);
                        }
                    }
                }
            }
        }
        out
    }

    /// Best-effort bulk insert (migration / import).
    pub fn insert_all<'a>(&self, sessions: impl IntoIterator<Item = &'a Session>) {
        for session in sessions {
            if let Err(err) = self.upsert(session) {
                tracing::warn!(error = %err, "session db upsert failed");
            }
        }
    }
}

/// Turn a free-text query into an FTS5 expression of prefix terms. Only
/// alphanumeric tokens are used, so the expression can't be malformed.
fn fts_query(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(8)
        .map(|term| format!("{term}*"))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::message::Message;
    use ide_core::session::Session;

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rush-db-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn round_trips_sessions_and_searches_messages() {
        let root = temp_root("rt");
        let project = ProjectId::new();
        {
            let db = SessionDb::open(&root).unwrap();
            let mut a = Session::new(project, "Alpha chat");
            a.set_messages(vec![Message::user("hello world")]);
            let mut b = Session::new(project, "Beta");
            b.set_messages(vec![Message::assistant("the quick brown fox")]);
            db.upsert(&a).unwrap();
            db.upsert(&b).unwrap();
        }
        let db = SessionDb::open(&root).unwrap();
        let loaded = db.load_meta(project);
        assert_eq!(loaded.len(), 2);
        assert!(loaded[0].messages.is_empty(), "metadata has no bodies");
        let full = db.load_session(loaded[0].id).expect("full session");
        assert_eq!(full.messages.len(), 1);

        // Message-text search, case-insensitive.
        let hits = db.search(project, "BROWN");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0], loaded[1].id.to_string());
        // Title search.
        let hits = db.search(project, "alpha");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0], loaded[0].id.to_string());
        // No match.
        assert!(db.search(project, "zzzz").is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appends_only_new_messages_on_growth() {
        let root = temp_root("grow");
        let project = ProjectId::new();
        let db = SessionDb::open(&root).unwrap();
        let mut session = Session::new(project, "grow");
        session.set_messages(vec![Message::user("first")]);
        db.upsert(&session).unwrap();
        session.set_messages(vec![Message::user("first"), Message::assistant("second")]);
        db.upsert(&session).unwrap();

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM messages_fts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2, "only the two messages are indexed, not re-added");
        assert_eq!(db.search(project, "second").len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
