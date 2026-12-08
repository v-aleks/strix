//! `SQLite` session persistence.
//!
//! The Rust engine keeps its own schema, `strix_rs_session_v1`: Python sessions
//! (`agents.db`) are not resumed, and the reverse is not promised either. One
//! row per message keeps the payload as JSON, so adding a field later does not
//! need a migration of the message body.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use strix_llm::tokenize::estimate_tokens;
use strix_llm::util::now_iso8601;
use strix_llm::ChatMessage;

/// The schema name recorded in every session row.
pub const SCHEMA: &str = "strix_rs_session_v1";

/// Failures of the session store.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// An `SQLite` failure.
    #[error("session database failure: {0}")]
    Database(#[from] rusqlite::Error),
    /// A message could not be serialized or parsed.
    #[error("session payload failure: {0}")]
    Payload(#[from] serde_json::Error),
}

/// One stored session, for `list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Session identifier.
    pub id: String,
    /// Model the session was created for.
    pub model: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last write timestamp.
    pub updated_at: String,
    /// Number of stored messages.
    pub messages: usize,
}

/// A SQLite-backed conversation store.
pub struct SessionStore {
    connection: Connection,
}

impl SessionStore {
    /// Open (or create) a session database.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Database`] when the file cannot be opened or the
    /// schema cannot be created.
    pub fn open(path: &Path) -> Result<Self, SessionError> {
        let connection = Connection::open(path)?;
        Self::from_connection(connection)
    }

    /// Open an in-memory store, for tests.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Database`] when `SQLite` cannot initialize.
    pub fn in_memory() -> Result<Self, SessionError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(connection: Connection) -> Result<Self, SessionError> {
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS sessions (
                 id TEXT PRIMARY KEY,
                 schema TEXT NOT NULL,
                 schema_version INTEGER NOT NULL,
                 model TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS messages (
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 position INTEGER NOT NULL,
                 role TEXT NOT NULL,
                 payload TEXT NOT NULL,
                 token_count INTEGER NOT NULL,
                 PRIMARY KEY (session_id, position)
             );
             CREATE TABLE IF NOT EXISTS compactions (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 created_at TEXT NOT NULL,
                 messages_before INTEGER NOT NULL,
                 messages_after INTEGER NOT NULL,
                 summary TEXT NOT NULL
             );",
        )?;
        Ok(Self { connection })
    }

    /// Create a session and return its id.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Database`] when the insert fails.
    pub fn create_session(&self, model: &str) -> Result<String, SessionError> {
        let id = format!("rs-{}", uuid::Uuid::new_v4());
        let now = now_iso8601();
        self.connection.execute(
            "INSERT INTO sessions (id, schema, schema_version, model, created_at, updated_at) \
             VALUES (?1, ?2, 1, ?3, ?4, ?4)",
            params![id, SCHEMA, model, now],
        )?;
        Ok(id)
    }

    /// Whether a session exists.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Database`] when the query fails.
    pub fn session_exists(&self, session_id: &str) -> Result<bool, SessionError> {
        let found: Option<String> = self
            .connection
            .query_row(
                "SELECT id FROM sessions WHERE id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Append messages to a session.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] when the session is missing or the write fails.
    pub fn append(
        &mut self,
        session_id: &str,
        messages: &[ChatMessage],
    ) -> Result<(), SessionError> {
        let transaction = self.connection.transaction()?;
        let start: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM messages WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        for (offset, message) in messages.iter().enumerate() {
            let position = start + i64::try_from(offset).unwrap_or(i64::MAX);
            insert_message(&transaction, session_id, position, message)?;
        }
        transaction.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![session_id, now_iso8601()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Replace the whole conversation of a session (used after compaction).
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] when the session is missing or the write fails.
    pub fn replace(
        &mut self,
        session_id: &str,
        messages: &[ChatMessage],
    ) -> Result<(), SessionError> {
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        for (position, message) in messages.iter().enumerate() {
            let position = i64::try_from(position).unwrap_or(i64::MAX);
            insert_message(&transaction, session_id, position, message)?;
        }
        transaction.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![session_id, now_iso8601()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Load a conversation in order.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] when the query or payload parse fails.
    pub fn load(&self, session_id: &str) -> Result<Vec<ChatMessage>, SessionError> {
        let mut statement = self
            .connection
            .prepare("SELECT payload FROM messages WHERE session_id = ?1 ORDER BY position ASC")?;
        let rows = statement.query_map(params![session_id], |row| row.get::<_, String>(0))?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(serde_json::from_str::<ChatMessage>(&row?)?);
        }
        Ok(messages)
    }

    /// Record that a compaction rewrote a session.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Database`] when the insert fails.
    pub fn record_compaction(
        &self,
        session_id: &str,
        messages_before: usize,
        messages_after: usize,
        summary: &str,
    ) -> Result<(), SessionError> {
        self.connection.execute(
            "INSERT INTO compactions \
             (session_id, created_at, messages_before, messages_after, summary) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session_id,
                now_iso8601(),
                i64::try_from(messages_before).unwrap_or(i64::MAX),
                i64::try_from(messages_after).unwrap_or(i64::MAX),
                summary
            ],
        )?;
        Ok(())
    }

    /// List stored sessions, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Database`] when the query fails.
    pub fn list_sessions(&self) -> Result<Vec<SessionInfo>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT s.id, s.model, s.created_at, s.updated_at, COUNT(m.position) \
             FROM sessions s LEFT JOIN messages m ON m.session_id = s.id \
             GROUP BY s.id ORDER BY s.updated_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SessionInfo {
                id: row.get(0)?,
                model: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                messages: usize::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
            })
        })?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row?);
        }
        Ok(sessions)
    }
}

fn insert_message(
    connection: &Connection,
    session_id: &str,
    position: i64,
    message: &ChatMessage,
) -> Result<(), SessionError> {
    let payload = serde_json::to_string(message)?;
    let tokens = estimate_tokens(&payload);
    connection.execute(
        "INSERT INTO messages (session_id, position, role, payload, token_count) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            session_id,
            position,
            message.role,
            payload,
            i64::try_from(tokens).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn message(role: &str, text: &str) -> ChatMessage {
        ChatMessage::text(role, text)
    }

    #[test]
    fn a_session_round_trips_its_messages() {
        let mut store = SessionStore::in_memory().expect("a store");
        let id = store.create_session("mock-model").expect("a session");
        assert!(store.session_exists(&id).expect("query"));

        let messages = vec![
            message("system", "you are strix"),
            message("user", "hello"),
            ChatMessage::tool_result("call_1", "think", "{\"success\":true}"),
        ];
        store.append(&id, &messages).expect("append");
        let loaded = store.load(&id).expect("load");
        assert_eq!(loaded, messages);

        let infos = store.list_sessions().expect("list");
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].messages, 3);
        assert_eq!(infos[0].model, "mock-model");
    }

    #[test]
    fn appending_keeps_positions_and_replacing_resets_them() {
        let mut store = SessionStore::in_memory().expect("a store");
        let id = store.create_session("m").expect("a session");
        store
            .append(&id, &[message("user", "one")])
            .expect("append");
        store
            .append(&id, &[message("user", "two")])
            .expect("append");
        assert_eq!(store.load(&id).expect("load").len(), 2);

        store
            .replace(&id, &[message("user", "summary")])
            .expect("replace");
        let loaded = store.load(&id).expect("load");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].content, serde_json::json!("summary"));
    }

    #[test]
    fn a_compaction_is_recorded() {
        let mut store = SessionStore::in_memory().expect("a store");
        let id = store.create_session("m").expect("a session");
        store
            .append(&id, &[message("user", "one")])
            .expect("append");
        store
            .record_compaction(&id, 10, 3, "summary")
            .expect("record");
    }

    #[test]
    fn an_unknown_session_loads_as_empty() {
        let store = SessionStore::in_memory().expect("a store");
        assert_eq!(
            store.load("rs-missing").expect("load"),
            [] as [ChatMessage; 0]
        );
        assert!(!store.session_exists("rs-missing").expect("query"));
    }

    #[test]
    fn the_database_survives_a_reopen() {
        let path = std::env::temp_dir().join(format!("strix-session-{}.db", uuid::Uuid::new_v4()));
        {
            let mut store = SessionStore::open(&path).expect("a store");
            let id = store.create_session("m").expect("a session");
            store
                .append(&id, &[message("user", "persist me")])
                .expect("append");
        }
        let store = SessionStore::open(&path).expect("reopen");
        let sessions = store.list_sessions().expect("list");
        assert_eq!(sessions.len(), 1);
        let loaded = store.load(&sessions[0].id).expect("load");
        assert_eq!(loaded.len(), 1);
        let _ = std::fs::remove_file(path);
    }
}
