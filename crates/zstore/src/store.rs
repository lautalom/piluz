//! One Account's SQLite database.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use zmodel::{ConversationKey, DraftKey, DraftText, MessageId, MessageView, UserId};

use crate::{StoreError, StoreStats};

/// Current schema version, stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 1;
/// Page cache bound per database, in KiB (`PRAGMA cache_size = -8192`).
pub const CACHE_SIZE_KIB: i64 = 8 * 1024;
/// Drafts are written at most this often per key.
pub const DRAFT_DEBOUNCE: Duration = Duration::from_millis(50);
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Schema migrations, applied in order. Entry `i` upgrades version `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE messages (
    id           INTEGER PRIMARY KEY,
    conversation TEXT    NOT NULL,
    sender_id    INTEGER NOT NULL,
    sender_name  TEXT    NOT NULL,
    timestamp    INTEGER NOT NULL,
    content_html TEXT    NOT NULL,
    plain_text   TEXT    NOT NULL,
    flags        TEXT    NOT NULL DEFAULT '[]'
);
CREATE INDEX messages_by_conversation ON messages (conversation, id);

CREATE VIRTUAL TABLE messages_fts USING fts5 (
    plain_text,
    content = 'messages',
    content_rowid = 'id'
);
CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (rowid, plain_text) VALUES (new.id, new.plain_text);
END;
CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, plain_text) VALUES ('delete', old.id, old.plain_text);
END;
CREATE TRIGGER messages_fts_update AFTER UPDATE ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, plain_text) VALUES ('delete', old.id, old.plain_text);
    INSERT INTO messages_fts (rowid, plain_text) VALUES (new.id, new.plain_text);
END;

CREATE TABLE drafts (
    key        TEXT    PRIMARY KEY,
    text       TEXT    NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE sync_state (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#];

/// A cached message row. `Debug` omits the body and sender name.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredMessage {
    pub id: MessageId,
    pub conversation: ConversationKey,
    pub sender_id: UserId,
    pub sender_name: String,
    pub timestamp: i64,
    /// Server-rendered HTML, re-parsed with `zrender` on load.
    pub content_html: String,
    /// Visible text, indexed by FTS5.
    pub plain_text: String,
    pub flags: Vec<String>,
}

impl fmt::Debug for StoredMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredMessage")
            .field("id", &self.id)
            .field("sender_id", &self.sender_id)
            .field("timestamp", &self.timestamp)
            .finish_non_exhaustive()
    }
}

impl StoredMessage {
    /// Builds a row from a rendered view and the HTML it came from.
    pub fn from_view(view: &MessageView, content_html: String) -> Self {
        Self {
            id: view.id,
            conversation: view.conversation.clone(),
            sender_id: view.sender_id,
            sender_name: view.sender_name.clone(),
            timestamp: view.timestamp,
            content_html,
            plain_text: view.body.plain_text(),
            flags: view.flags.clone(),
        }
    }
}

fn encode_key<T: serde::Serialize>(key: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(key)?)
}

fn configure(conn: &Connection) -> Result<(), StoreError> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::WalUnavailable(mode));
    }
    conn.execute_batch(&format!(
        "PRAGMA synchronous = NORMAL; PRAGMA cache_size = -{CACHE_SIZE_KIB}; PRAGMA foreign_keys = ON;"
    ))?;
    Ok(())
}

enum DraftOp {
    Save(String, String),
    Clear(String),
    Flush(mpsc::Sender<()>),
}

struct DraftWriter {
    tx: Option<mpsc::Sender<DraftOp>>,
    handle: Option<JoinHandle<()>>,
}

impl DraftWriter {
    fn spawn(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        configure(&conn)?;
        let (tx, rx) = mpsc::channel::<DraftOp>();
        let handle = thread::Builder::new()
            .name("zstore-drafts".to_owned())
            .spawn(move || draft_loop(&conn, &rx))?;
        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
        })
    }

    fn send(&self, op: DraftOp) -> Result<(), StoreError> {
        self.tx
            .as_ref()
            .ok_or(StoreError::WriterGone)?
            .send(op)
            .map_err(|_| StoreError::WriterGone)
    }
}

impl Drop for DraftWriter {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Coalesces draft writes per key and commits them once no new edit arrived for
/// [`DRAFT_DEBOUNCE`]. Pending writes are committed before a flush acknowledgement and on
/// shutdown.
fn draft_loop(conn: &Connection, rx: &mpsc::Receiver<DraftOp>) {
    let mut pending: BTreeMap<String, Option<String>> = BTreeMap::new();
    loop {
        let next = if pending.is_empty() {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            rx.recv_timeout(DRAFT_DEBOUNCE)
        };
        match next {
            Ok(DraftOp::Save(key, text)) => {
                pending.insert(key, Some(text));
            }
            Ok(DraftOp::Clear(key)) => {
                pending.insert(key, None);
            }
            Ok(DraftOp::Flush(ack)) => {
                write_drafts(conn, &mut pending);
                let _ = ack.send(());
            }
            Err(RecvTimeoutError::Timeout) => write_drafts(conn, &mut pending),
            Err(RecvTimeoutError::Disconnected) => {
                write_drafts(conn, &mut pending);
                return;
            }
        }
    }
}

fn write_drafts(conn: &Connection, pending: &mut BTreeMap<String, Option<String>>) {
    if pending.is_empty() {
        return;
    }
    let result = (|| -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        for (key, text) in pending.iter() {
            match text {
                Some(text) => tx.execute(
                    "INSERT INTO drafts (key, text) VALUES (?1, ?2)
                     ON CONFLICT (key) DO UPDATE SET text = excluded.text, updated_at = unixepoch()",
                    params![key, text],
                )?,
                None => tx.execute("DELETE FROM drafts WHERE key = ?1", params![key])?,
            };
        }
        tx.commit()
    })();
    match result {
        Ok(()) => pending.clear(),
        // Keep the batch for the next attempt; the error text holds no draft content.
        Err(e) => tracing::warn!(error = %e, drafts = pending.len(), "draft write failed"),
    }
}

/// One Account's database, opened in WAL mode with a bounded page cache.
pub struct AccountStore {
    conn: Connection,
    path: PathBuf,
    drafts: DraftWriter,
}

impl fmt::Debug for AccountStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountStore").finish_non_exhaustive()
    }
}

impl AccountStore {
    /// Opens or creates the database at `path`, enables WAL, `synchronous = NORMAL`, and a
    /// bounded `cache_size`, runs pending migrations, and starts the draft writer thread.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)?;
        configure(&conn)?;
        let mut store = Self {
            drafts: DraftWriter {
                tx: None,
                handle: None,
            },
            conn,
            path,
        };
        store.apply_migrations()?;
        store.drafts = DraftWriter::spawn(&store.path)?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Applies every migration above the stored `user_version`, each in its own transaction.
    pub fn apply_migrations(&mut self) -> Result<(), StoreError> {
        let current = self.schema_version()?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
            let version = index as u32 + 1;
            let migrate = |conn: &mut Connection| -> rusqlite::Result<()> {
                let tx = conn.transaction()?;
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", version)?;
                tx.commit()
            };
            migrate(&mut self.conn).map_err(|source| StoreError::Migration { version, source })?;
            tracing::info!(version, "store schema migrated");
        }
        Ok(())
    }

    /// Inserts or replaces messages in one transaction.
    pub fn upsert_messages(&mut self, messages: &[StoredMessage]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO messages (id, conversation, sender_id, sender_name, timestamp, content_html, plain_text, flags)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (id) DO UPDATE SET
                    conversation = excluded.conversation, sender_id = excluded.sender_id,
                    sender_name = excluded.sender_name, timestamp = excluded.timestamp,
                    content_html = excluded.content_html, plain_text = excluded.plain_text,
                    flags = excluded.flags",
            )?;
            for m in messages {
                stmt.execute(params![
                    m.id.0 as i64,
                    encode_key(&m.conversation)?,
                    m.sender_id.0 as i64,
                    m.sender_name,
                    m.timestamp,
                    m.content_html,
                    m.plain_text,
                    serde_json::to_string(&m.flags)?,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The newest `limit` messages of a Conversation, oldest first.
    pub fn load_recent_messages(
        &self,
        conversation: &ConversationKey,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, sender_id, sender_name, timestamp, content_html, plain_text, flags
             FROM messages WHERE conversation = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![encode_key(conversation)?, limit as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, sender_id, sender_name, timestamp, content_html, plain_text, flags) = row?;
            out.push(StoredMessage {
                id: MessageId(id as u64),
                conversation: conversation.clone(),
                sender_id: UserId(sender_id as u64),
                sender_name,
                timestamp,
                content_html,
                plain_text,
                flags: serde_json::from_str(&flags).unwrap_or_default(),
            });
        }
        out.reverse();
        Ok(out)
    }

    /// Queues a draft write; edits to the same key within [`DRAFT_DEBOUNCE`] coalesce into
    /// one write on the background writer thread.
    pub fn save_draft_debounced(&self, key: &DraftKey, text: &DraftText) -> Result<(), StoreError> {
        self.drafts
            .send(DraftOp::Save(encode_key(key)?, text.0.clone()))
    }

    /// Queues removal of a draft, ordered after any pending save of the same key.
    pub fn clear_draft(&self, key: &DraftKey) -> Result<(), StoreError> {
        self.drafts.send(DraftOp::Clear(encode_key(key)?))
    }

    /// Blocks until queued draft writes are committed.
    pub fn flush_drafts(&self) -> Result<(), StoreError> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.drafts.send(DraftOp::Flush(ack_tx))?;
        ack_rx.recv().map_err(|_| StoreError::WriterGone)
    }

    /// Every saved draft, after committing queued writes.
    pub fn load_drafts(&self) -> Result<Vec<(DraftKey, DraftText)>, StoreError> {
        self.flush_drafts()?;
        let mut stmt = self
            .conn
            .prepare_cached("SELECT key, text FROM drafts ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (key, text) = row?;
            match serde_json::from_str::<DraftKey>(&key) {
                Ok(key) => out.push((key, DraftText(text))),
                Err(_) => tracing::warn!("skipping draft with unreadable key"),
            }
        }
        Ok(out)
    }

    /// Message IDs whose text matches every word of `query`, newest first.
    pub fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<MessageId>, StoreError> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare_cached("SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1 ORDER BY rowid DESC LIMIT ?2")?;
        let ids = stmt
            .query_map(params![terms.join(" "), limit as i64], |r| {
                r.get::<_, i64>(0)
            })?
            .map(|r| r.map(|id| MessageId(id as u64)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// Reads a value from the `sync_state` table (for example the last event ID).
    pub fn sync_value(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_sync_value(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn stats(&self) -> Result<StoreStats, StoreError> {
        let count = |sql: &str| -> Result<u64, StoreError> {
            Ok(self.conn.query_row(sql, [], |r| r.get::<_, i64>(0))?.max(0) as u64)
        };
        Ok(StoreStats {
            schema_version: self.schema_version()?,
            journal_mode: self
                .conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
            message_count: count("SELECT COUNT(*) FROM messages")?,
            draft_count: count("SELECT COUNT(*) FROM drafts")?,
            page_count: count("PRAGMA page_count")?,
            page_size: count("PRAGMA page_size")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zmodel::ChannelId;

    fn open_temp() -> Result<(tempfile::TempDir, AccountStore), StoreError> {
        let dir = tempfile::tempdir()?;
        let store = AccountStore::open(dir.path().join("accounts").join("a1.sqlite3"))?;
        Ok((dir, store))
    }

    #[test]
    fn open_enables_wal_and_migrates() -> Result<(), StoreError> {
        let (_dir, store) = open_temp()?;
        let stats = store.stats()?;
        assert_eq!(stats.journal_mode, "wal");
        assert_eq!(stats.schema_version, SCHEMA_VERSION);
        assert_eq!(stats.message_count, 0);
        let sync: i64 = store
            .conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))?;
        assert_eq!(sync, 1, "synchronous = NORMAL");
        let cache: i64 = store
            .conn
            .query_row("PRAGMA cache_size", [], |r| r.get(0))?;
        assert_eq!(cache, -CACHE_SIZE_KIB);
        Ok(())
    }

    #[test]
    fn reopening_is_idempotent() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a1.sqlite3");
        drop(AccountStore::open(&path)?);
        let store = AccountStore::open(&path)?;
        assert_eq!(store.schema_version()?, SCHEMA_VERSION);
        Ok(())
    }

    #[test]
    fn messages_round_trip_and_search() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(9), "release");
        let msg = |id: u64, text: &str| StoredMessage {
            id: MessageId(id),
            conversation: conv.clone(),
            sender_id: UserId(2),
            sender_name: "Two".to_owned(),
            timestamp: id as i64,
            content_html: format!("<p>{text}</p>"),
            plain_text: text.to_owned(),
            flags: vec!["read".to_owned()],
        };
        store.upsert_messages(&[
            msg(1, "ship the build"),
            msg(2, "tests pass"),
            msg(3, "ship it"),
        ])?;
        store.upsert_messages(&[msg(2, "tests \"really\" pass")])?;
        let recent = store.load_recent_messages(&conv, 2)?;
        assert_eq!(
            recent.iter().map(|m| m.id.0).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(recent[0].plain_text, "tests \"really\" pass");
        assert_eq!(
            store.search_fts("ship", 10)?,
            vec![MessageId(3), MessageId(1)]
        );
        assert_eq!(store.search_fts("\"really", 10)?, vec![MessageId(2)]);
        assert!(store.search_fts("  ", 10)?.is_empty());
        Ok(())
    }

    #[test]
    fn drafts_debounce_and_clear() -> Result<(), StoreError> {
        let (_dir, store) = open_temp()?;
        let key = DraftKey::NewTopic {
            channel_id: ChannelId(4),
        };
        for text in ["h", "he", "hello"] {
            store.save_draft_debounced(&key, &DraftText(text.to_owned()))?;
        }
        assert_eq!(
            store.load_drafts()?,
            vec![(key.clone(), DraftText("hello".to_owned()))]
        );
        store.clear_draft(&key)?;
        assert!(store.load_drafts()?.is_empty());
        Ok(())
    }
}
