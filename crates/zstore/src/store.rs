//! One Account's SQLite database.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use zmodel::{
    ChannelId, ChannelSummary, ConversationKey, CustomEmoji, DraftKey, DraftText, MessageId,
    MessageView, ReactionView, TopicSummary, UserId, UserSummary, VisibilityPolicy,
};

use crate::{CachedDmConversation, SidebarSnapshot, StoreError, StoreStats};

/// Current schema version, stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 4;
/// Page cache bound per database, in KiB (`PRAGMA cache_size = -8192`).
pub const CACHE_SIZE_KIB: i64 = 8 * 1024;
/// Drafts are written at most this often per key.
pub const DRAFT_DEBOUNCE: Duration = Duration::from_millis(50);
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Schema migrations, applied in order. Entry `i` upgrades version `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[
    r#"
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
"#,
    r#"
CREATE TABLE account_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE users (
    id        INTEGER PRIMARY KEY,
    full_name TEXT    NOT NULL,
    is_bot    INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE channels (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    subscribed INTEGER NOT NULL,
    muted      INTEGER NOT NULL,
    pinned     INTEGER NOT NULL,
    color      TEXT
);
CREATE TABLE topics (
    channel_id     INTEGER NOT NULL,
    name           TEXT    NOT NULL,
    max_message_id INTEGER NOT NULL,
    PRIMARY KEY (channel_id, name)
);
CREATE TABLE user_topics (
    channel_id        INTEGER NOT NULL,
    topic_name        TEXT    NOT NULL,
    visibility_policy INTEGER NOT NULL,
    PRIMARY KEY (channel_id, topic_name)
);
CREATE TABLE dm_conversations (
    user_ids       TEXT PRIMARY KEY,
    max_message_id INTEGER NOT NULL
);
"#,
    r#"
ALTER TABLE messages ADD COLUMN last_edit_timestamp INTEGER;
ALTER TABLE messages ADD COLUMN reactions TEXT NOT NULL DEFAULT '[]';
ALTER TABLE messages ADD COLUMN submessages TEXT NOT NULL DEFAULT '[]';
"#,
    r#"
ALTER TABLE users ADD COLUMN is_active INTEGER NOT NULL DEFAULT 1;
CREATE TABLE custom_emoji (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    source_url  TEXT NOT NULL,
    deactivated INTEGER NOT NULL DEFAULT 0
);
"#,
];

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
    /// Seconds since the epoch of the last content edit; `None` if never edited.
    pub last_edit_timestamp: Option<i64>,
    /// Sorted by `(reaction_type, emoji_code)`.
    pub reactions: Vec<ReactionView>,
    /// Sorted by `id` and deduplicated.
    pub submessages: Vec<StoredSubmessage>,
}

impl fmt::Debug for StoredMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredMessage")
            .field("id", &self.id)
            .field("sender_id", &self.sender_id)
            .field("timestamp", &self.timestamp)
            .field("last_edit_timestamp", &self.last_edit_timestamp)
            .field("reactions_len", &self.reactions.len())
            .field("submessages_len", &self.submessages.len())
            .finish_non_exhaustive()
    }
}

/// A poll or todo widget event stored with its message. `Debug` omits `content`.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredSubmessage {
    pub id: u64,
    pub message_id: u64,
    pub sender_id: u64,
    pub msg_type: String,
    pub content: String,
}

impl fmt::Debug for StoredSubmessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredSubmessage")
            .field("id", &self.id)
            .field("message_id", &self.message_id)
            .field("sender_id", &self.sender_id)
            .field("msg_type", &self.msg_type)
            .field("content", &"[REDACTED]")
            .field("content_len", &self.content.len())
            .finish()
    }
}

const MESSAGE_COLUMNS: &str = "id, sender_id, sender_name, timestamp, content_html, plain_text, \
     flags, last_edit_timestamp, reactions, submessages";

type MessageRow = (
    i64,
    i64,
    String,
    i64,
    String,
    String,
    String,
    Option<i64>,
    String,
    String,
);

/// [`MESSAGE_COLUMNS`] qualified with the `m` alias of `messages`, for joins.
const JOINED_MESSAGE_COLUMNS: &str = "m.id, m.sender_id, m.sender_name, m.timestamp, \
     m.content_html, m.plain_text, m.flags, m.last_edit_timestamp, m.reactions, m.submessages";

fn read_message_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageRow> {
    read_message_row_at(r, 0)
}

/// Reads [`MESSAGE_COLUMNS`] starting at column `at`.
fn read_message_row_at(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<MessageRow> {
    Ok((
        r.get(at)?,
        r.get(at + 1)?,
        r.get(at + 2)?,
        r.get(at + 3)?,
        r.get(at + 4)?,
        r.get(at + 5)?,
        r.get(at + 6)?,
        r.get(at + 7)?,
        r.get(at + 8)?,
        r.get(at + 9)?,
    ))
}

fn stored_from_row(conversation: &ConversationKey, row: MessageRow) -> StoredMessage {
    let (id, sender_id, sender_name, timestamp, content_html, plain_text, flags, edit, rx, sub) =
        row;
    StoredMessage {
        id: MessageId(id as u64),
        conversation: conversation.clone(),
        sender_id: UserId(sender_id as u64),
        sender_name,
        timestamp,
        content_html,
        plain_text,
        flags: serde_json::from_str(&flags).unwrap_or_default(),
        last_edit_timestamp: edit,
        reactions: serde_json::from_str(&rx).unwrap_or_default(),
        submessages: serde_json::from_str(&sub).unwrap_or_default(),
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
            last_edit_timestamp: view.last_edit_timestamp,
            reactions: view.reactions.clone(),
            submessages: view
                .submessages
                .iter()
                .map(|s| StoredSubmessage {
                    id: s.id,
                    message_id: s.message_id,
                    sender_id: s.sender_id,
                    msg_type: s.msg_type.clone(),
                    content: s.content.clone(),
                })
                .collect(),
        }
    }
}

fn upsert_in(tx: &rusqlite::Transaction<'_>, messages: &[StoredMessage]) -> Result<(), StoreError> {
    let mut stmt = tx.prepare_cached(
        "INSERT INTO messages (id, conversation, sender_id, sender_name, timestamp, content_html,
                               plain_text, flags, last_edit_timestamp, reactions, submessages)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT (id) DO UPDATE SET
            conversation = excluded.conversation, sender_id = excluded.sender_id,
            sender_name = excluded.sender_name, timestamp = excluded.timestamp,
            content_html = excluded.content_html, plain_text = excluded.plain_text,
            flags = excluded.flags, last_edit_timestamp = excluded.last_edit_timestamp,
            reactions = excluded.reactions, submessages = excluded.submessages",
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
            m.last_edit_timestamp,
            serde_json::to_string(&m.reactions)?,
            serde_json::to_string(&m.submessages)?,
        ])?;
    }
    Ok(())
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
        upsert_in(&tx, messages)?;
        tx.commit()?;
        Ok(())
    }

    /// The newest `limit` messages of a Conversation, oldest first.
    pub fn load_recent_messages(
        &self,
        conversation: &ConversationKey,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE conversation = ?1
             ORDER BY id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(
            params![encode_key(conversation)?, limit as i64],
            read_message_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(stored_from_row(conversation, row?));
        }
        out.reverse();
        Ok(out)
    }

    /// Up to `limit` messages of a Conversation with an ID strictly below `before_id`, oldest
    /// first.
    pub fn load_messages_before(
        &self,
        conversation: &ConversationKey,
        before_id: MessageId,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE conversation = ?1 AND id < ?2
             ORDER BY id DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![encode_key(conversation)?, before_id.0 as i64, limit as i64],
            read_message_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(stored_from_row(conversation, row?));
        }
        out.reverse();
        Ok(out)
    }

    /// Deletes messages by ID in one transaction. Unknown IDs are ignored.
    pub fn delete_messages(&mut self, ids: &[MessageId]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM messages WHERE id = ?1")?;
            for id in ids {
                stmt.execute(params![id.0 as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Replaces a message's rendered content. The FTS5 update trigger refreshes the index.
    /// With `rendering_only`, `last_edit_timestamp` is left alone; otherwise `Some(ts)` records
    /// the edit time and `None` keeps any earlier one.
    pub fn update_message_content(
        &mut self,
        id: MessageId,
        content_html: &str,
        plain_text: &str,
        last_edit_timestamp: Option<i64>,
        rendering_only: bool,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        if rendering_only {
            tx.execute(
                "UPDATE messages SET content_html = ?2, plain_text = ?3 WHERE id = ?1",
                params![id.0 as i64, content_html, plain_text],
            )?;
        } else {
            tx.execute(
                "UPDATE messages SET content_html = ?2, plain_text = ?3,
                    last_edit_timestamp = COALESCE(?4, last_edit_timestamp)
                 WHERE id = ?1",
                params![id.0 as i64, content_html, plain_text, last_edit_timestamp],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves messages to another Conversation in one transaction.
    pub fn move_messages(
        &mut self,
        ids: &[MessageId],
        conversation: &ConversationKey,
    ) -> Result<(), StoreError> {
        let key = encode_key(conversation)?;
        let tx = self.conn.transaction()?;
        {
            let mut stmt =
                tx.prepare_cached("UPDATE messages SET conversation = ?2 WHERE id = ?1")?;
            for id in ids {
                stmt.execute(params![id.0 as i64, key])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds or removes `flag` on the listed messages, or on every stored message when `all`
    /// is set. Flag arrays stay sorted and deduplicated.
    pub fn update_message_flags(
        &mut self,
        ids: &[MessageId],
        all: bool,
        add: bool,
        flag: &str,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let targets: Vec<(i64, String)> = {
            let mut stmt = tx.prepare_cached("SELECT id, flags FROM messages WHERE id = ?1")?;
            if all {
                let mut all_stmt = tx.prepare_cached("SELECT id, flags FROM messages")?;
                all_stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?
            } else {
                let mut out = Vec::new();
                for id in ids {
                    if let Some(row) = stmt
                        .query_row(params![id.0 as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                        .optional()?
                    {
                        out.push(row);
                    }
                }
                out
            }
        };
        {
            let mut update = tx.prepare_cached("UPDATE messages SET flags = ?2 WHERE id = ?1")?;
            for (id, raw) in targets {
                let mut flags: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
                if add {
                    flags.push(flag.to_owned());
                } else {
                    flags.retain(|f| f != flag);
                }
                flags.sort();
                flags.dedup();
                let encoded = serde_json::to_string(&flags)?;
                if encoded != raw {
                    update.execute(params![id, encoded])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds or removes one user's reaction, with the same grouping and ordering rules as
    /// `zmodel::MessageView::{add_reaction, remove_reaction}`.
    pub fn update_message_reaction(
        &mut self,
        id: MessageId,
        add: bool,
        reaction_type: &str,
        emoji_code: &str,
        emoji_name: &str,
        user_id: UserId,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT reactions FROM messages WHERE id = ?1",
                params![id.0 as i64],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(());
        };
        let mut reactions: Vec<ReactionView> = serde_json::from_str(&raw).unwrap_or_default();
        let pos = reactions
            .iter()
            .position(|r| r.reaction_type == reaction_type && r.emoji_code == emoji_code);
        if add {
            let i = match pos {
                Some(i) => i,
                None => {
                    reactions.push(ReactionView {
                        emoji_name: emoji_name.to_owned(),
                        emoji_code: emoji_code.to_owned(),
                        reaction_type: reaction_type.to_owned(),
                        user_ids: Vec::new(),
                    });
                    reactions.len() - 1
                }
            };
            let users = &mut reactions[i].user_ids;
            if let Err(at) = users.binary_search(&user_id) {
                users.insert(at, user_id);
            }
        } else if let Some(i) = pos {
            reactions[i].user_ids.retain(|u| *u != user_id);
            if reactions[i].user_ids.is_empty() {
                reactions.remove(i);
            }
        }
        reactions.sort_by(|a, b| {
            (&a.reaction_type, &a.emoji_code).cmp(&(&b.reaction_type, &b.emoji_code))
        });
        tx.execute(
            "UPDATE messages SET reactions = ?2 WHERE id = ?1",
            params![id.0 as i64, serde_json::to_string(&reactions)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Appends a widget event to its message unless one with the same `id` is stored.
    pub fn append_submessage(&mut self, sub: &StoredSubmessage) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT submessages FROM messages WHERE id = ?1",
                params![sub.message_id as i64],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(());
        };
        let mut subs: Vec<StoredSubmessage> = serde_json::from_str(&raw).unwrap_or_default();
        if subs.iter().any(|s| s.id == sub.id) {
            return Ok(());
        }
        subs.push(sub.clone());
        subs.sort_by_key(|s| s.id);
        tx.execute(
            "UPDATE messages SET submessages = ?2 WHERE id = ?1",
            params![sub.message_id as i64, serde_json::to_string(&subs)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces a fetched range of a Conversation with `messages` in one transaction.
    ///
    /// Rows in the covered range that the server no longer returns are deleted, except those
    /// in `keep_live_ids` (messages that arrived by event while the fetch was in flight).
    /// With `found_oldest && found_newest` the range is the whole Conversation; with only
    /// `found_newest` it is every ID from the smallest fetched one upward; otherwise it is the
    /// span from the smallest to the largest fetched ID. Other Conversations are untouched.
    pub fn reconcile_conversation_messages(
        &mut self,
        conversation: &ConversationKey,
        messages: &[StoredMessage],
        found_oldest: bool,
        found_newest: bool,
        keep_live_ids: &[MessageId],
    ) -> Result<(), StoreError> {
        let key = encode_key(conversation)?;
        let keep: BTreeSet<i64> = messages
            .iter()
            .map(|m| m.id)
            .chain(keep_live_ids.iter().copied())
            .map(|id| id.0 as i64)
            .collect();
        let min_id = messages.iter().map(|m| m.id.0 as i64).min();
        let max_id = messages.iter().map(|m| m.id.0 as i64).max();
        let range = if found_oldest && found_newest {
            Some((i64::MIN, i64::MAX))
        } else if found_newest {
            min_id.map(|lo| (lo, i64::MAX))
        } else {
            min_id.zip(max_id)
        };
        let tx = self.conn.transaction()?;
        if let Some((lo, hi)) = range {
            let doomed: Vec<i64> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT id FROM messages WHERE conversation = ?1 AND id BETWEEN ?2 AND ?3",
                )?;
                stmt.query_map(params![key, lo, hi], |r| r.get::<_, i64>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut delete = tx.prepare_cached("DELETE FROM messages WHERE id = ?1")?;
            for id in doomed.into_iter().filter(|id| !keep.contains(id)) {
                delete.execute(params![id])?;
            }
        }
        upsert_in(&tx, messages)?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces the cached sidebar state in one transaction, so removed items do not linger.
    pub fn save_sidebar_snapshot(&mut self, snapshot: &SidebarSnapshot) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        {
            let mut meta = tx.prepare_cached(
                "INSERT INTO account_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            )?;
            meta.execute(params!["realm_name", snapshot.realm_name])?;
            meta.execute(params!["feature_level", snapshot.feature_level.to_string()])?;
            match snapshot.user_id {
                Some(id) => meta.execute(params!["user_id", id.0.to_string()])?,
                None => tx.execute("DELETE FROM account_meta WHERE key = 'user_id'", [])?,
            };
        }
        for table in [
            "users",
            "channels",
            "topics",
            "user_topics",
            "dm_conversations",
            "custom_emoji",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO users (id, full_name, is_bot, is_active) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for u in &snapshot.users {
                stmt.execute(params![u.id.0 as i64, u.full_name, u.is_bot, u.is_active])?;
            }
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO channels (id, name, subscribed, muted, pinned, color)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for c in &snapshot.channels {
                stmt.execute(params![
                    c.id.0 as i64,
                    c.name,
                    c.subscribed,
                    c.muted,
                    c.pinned,
                    c.color
                ])?;
            }
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO topics (channel_id, name, max_message_id) VALUES (?1, ?2, ?3)",
            )?;
            for (channel, topics) in &snapshot.topics {
                for t in topics {
                    stmt.execute(params![channel.0 as i64, t.name, t.max_message_id.0 as i64])?;
                }
            }
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO user_topics (channel_id, topic_name, visibility_policy)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (channel, topic, policy) in &snapshot.user_topics {
                stmt.execute(params![channel.0 as i64, topic, policy.as_api()])?;
            }
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO dm_conversations (user_ids, max_message_id) VALUES (?1, ?2)",
            )?;
            for dm in &snapshot.dm_conversations {
                let mut ids = dm.user_ids.clone();
                ids.sort();
                stmt.execute(params![
                    serde_json::to_string(&ids)?,
                    dm.max_message_id.0 as i64
                ])?;
            }
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO custom_emoji (id, name, source_url, deactivated)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for e in &snapshot.custom_emoji {
                stmt.execute(params![e.id, e.name, e.source_url, e.deactivated])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Reads the cached sidebar state. Users and channels are ordered by ID, topics by
    /// descending `max_message_id` within each channel, DM conversations by descending
    /// `max_message_id`, and custom emoji by name, then ID.
    pub fn load_sidebar_snapshot(&self) -> Result<SidebarSnapshot, StoreError> {
        let meta = |key: &str| -> Result<Option<String>, StoreError> {
            Ok(self
                .conn
                .query_row(
                    "SELECT value FROM account_meta WHERE key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()?)
        };
        let realm_name = meta("realm_name")?.unwrap_or_default();
        let user_id = meta("user_id")?
            .and_then(|v| v.parse::<u64>().ok())
            .map(UserId);
        let feature_level = meta("feature_level")?
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);

        let users = self
            .conn
            .prepare_cached("SELECT id, full_name, is_bot, is_active FROM users ORDER BY id")?
            .query_map([], |r| {
                Ok(UserSummary {
                    id: UserId(r.get::<_, i64>(0)? as u64),
                    full_name: r.get(1)?,
                    is_bot: r.get(2)?,
                    is_active: r.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let channels = self
            .conn
            .prepare_cached(
                "SELECT id, name, subscribed, muted, pinned, color FROM channels ORDER BY id",
            )?
            .query_map([], |r| {
                Ok(ChannelSummary {
                    id: ChannelId(r.get::<_, i64>(0)? as u64),
                    name: r.get(1)?,
                    subscribed: r.get(2)?,
                    muted: r.get(3)?,
                    pinned: r.get(4)?,
                    color: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut topics: Vec<(ChannelId, Vec<TopicSummary>)> = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT channel_id, name, max_message_id FROM topics
                 ORDER BY channel_id, max_message_id DESC, name",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    ChannelId(r.get::<_, i64>(0)? as u64),
                    TopicSummary {
                        name: r.get(1)?,
                        max_message_id: MessageId(r.get::<_, i64>(2)? as u64),
                    },
                ))
            })?;
            for row in rows {
                let (channel, topic) = row?;
                match topics.last_mut() {
                    Some((last, list)) if *last == channel => list.push(topic),
                    _ => topics.push((channel, vec![topic])),
                }
            }
        }

        let user_topics = self
            .conn
            .prepare_cached(
                "SELECT channel_id, topic_name, visibility_policy FROM user_topics
                 ORDER BY channel_id, topic_name",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
            .filter_map(|row| match row {
                Err(e) => Some(Err(StoreError::from(e))),
                Ok((channel, topic, policy)) => u8::try_from(policy)
                    .ok()
                    .and_then(|p| VisibilityPolicy::try_from(p).ok())
                    .map(|p| Ok((ChannelId(channel), topic, p))),
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut dm_conversations = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT user_ids, max_message_id FROM dm_conversations
                 ORDER BY max_message_id DESC, user_ids",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (ids, max) = row?;
                match serde_json::from_str::<Vec<UserId>>(&ids) {
                    Ok(user_ids) => dm_conversations.push(CachedDmConversation {
                        user_ids,
                        max_message_id: MessageId(max as u64),
                    }),
                    Err(_) => tracing::warn!("skipping DM conversation with unreadable key"),
                }
            }
        }

        let custom_emoji = self
            .conn
            .prepare_cached(
                "SELECT id, name, source_url, deactivated FROM custom_emoji ORDER BY name, id",
            )?
            .query_map([], |r| {
                Ok(CustomEmoji {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    source_url: r.get(2)?,
                    deactivated: r.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(SidebarSnapshot {
            realm_name,
            user_id,
            feature_level,
            users,
            channels,
            topics,
            user_topics,
            dm_conversations,
            custom_emoji,
        })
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

    /// The newest `limit` cached messages matching the FTS5 `MATCH` expression `fts_expr`,
    /// from any Conversation, oldest first. Phrases, `NOT`, and the other operators apply
    /// before the limit. Rows whose Conversation key cannot be read are skipped.
    pub fn search_messages_fts(
        &self,
        fts_expr: &str,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        if fts_expr.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.conversation, {JOINED_MESSAGE_COLUMNS}
             FROM messages_fts f JOIN messages m ON m.id = f.rowid
             WHERE messages_fts MATCH ?1 ORDER BY m.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![fts_expr, limit as i64], |r| {
            Ok((r.get::<_, String>(0)?, read_message_row_at(r, 1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (key, row) = row?;
            match serde_json::from_str::<ConversationKey>(&key) {
                Ok(conversation) => out.push(stored_from_row(&conversation, row)),
                Err(_) => tracing::warn!("skipping a search hit with an unreadable conversation"),
            }
        }
        out.reverse();
        Ok(out)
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
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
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

    fn text_row(id: u64, conversation: &ConversationKey, text: &str) -> StoredMessage {
        StoredMessage {
            id: MessageId(id),
            conversation: conversation.clone(),
            sender_id: UserId(2),
            sender_name: "Two".to_owned(),
            timestamp: id as i64,
            content_html: format!("<p>{text}</p>"),
            plain_text: text.to_owned(),
            flags: vec!["read".to_owned()],
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
        }
    }

    fn hit_ids(hits: &[StoredMessage]) -> Vec<u64> {
        hits.iter().map(|m| m.id.0).collect()
    }

    #[test]
    fn fts_search_matches_exact_phrases_only() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(9), "animals");
        store.upsert_messages(&[
            text_row(1, &conv, "the red fox"),
            text_row(2, &conv, "fox red"),
            text_row(3, &conv, "a red and brown fox"),
        ])?;
        let hits = store.search_messages_fts("\"red fox\"", 10)?;
        assert_eq!(hit_ids(&hits), vec![1]);
        assert_eq!(hits[0].conversation, conv);
        assert_eq!(
            hit_ids(&store.search_messages_fts("\"red\" \"fox\"", 10)?),
            vec![1, 2, 3]
        );
        assert!(store.search_messages_fts("  ", 10)?.is_empty());
        assert!(store.search_messages_fts("\"fox\"", 0)?.is_empty());
        Ok(())
    }

    #[test]
    fn fts_search_applies_negation_before_the_limit() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(9), "zoo");
        store.upsert_messages(&[
            text_row(1, &conv, "zebra one"),
            text_row(2, &conv, "zebra two"),
            text_row(3, &conv, "zebra three"),
            text_row(4, &conv, "zebra cat"),
            text_row(5, &conv, "zebra cat again"),
            text_row(6, &conv, "zebra notes"),
            text_row(7, &conv, "zebra no"),
        ])?;
        // The two newest matches are older than the newest `zebra cat` rows.
        assert_eq!(
            hit_ids(&store.search_messages_fts("\"zebra\" NOT \"cat\"", 2)?),
            vec![6, 7]
        );
        let hits = store.search_messages_fts("\"zebra\" NOT \"cat\" NOT \"no\"", 3)?;
        assert_eq!(
            hit_ids(&hits),
            vec![2, 3, 6],
            "`no` must not exclude `notes`"
        );
        Ok(())
    }

    #[test]
    fn fts_search_spans_conversations_and_keeps_row_details() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let topic = ConversationKey::channel_topic(ChannelId(9), "release");
        let dm = ConversationKey::direct_message([UserId(2), UserId(3)]);
        let mut rich = text_row(10, &dm, "otter in a direct message");
        rich.flags = vec!["read".to_owned(), "starred".to_owned()];
        rich.last_edit_timestamp = Some(99);
        rich.reactions = vec![zmodel::ReactionView {
            emoji_name: "tada".to_owned(),
            emoji_code: "1f389".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
            user_ids: vec![UserId(3)],
        }];
        rich.submessages = vec![StoredSubmessage {
            id: 1,
            message_id: 10,
            sender_id: 2,
            msg_type: "widget".to_owned(),
            content: "{}".to_owned(),
        }];
        store.upsert_messages(&[
            text_row(4, &topic, "otter in a topic"),
            rich.clone(),
            text_row(11, &topic, "no match here"),
        ])?;
        let hits = store.search_messages_fts("\"otter\"", 10)?;
        assert_eq!(hit_ids(&hits), vec![4, 10]);
        assert_eq!(hits[0].conversation, topic);
        assert_eq!(hits[1], rich);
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

    fn stored(conv: &ConversationKey, id: u64) -> StoredMessage {
        StoredMessage {
            id: MessageId(id),
            conversation: conv.clone(),
            sender_id: UserId(1),
            sender_name: "S".to_owned(),
            timestamp: id as i64,
            content_html: format!("<p>m{id}</p>"),
            plain_text: format!("m{id} needle"),
            flags: Vec::new(),
            last_edit_timestamp: None,
            reactions: Vec::new(),
            submessages: Vec::new(),
        }
    }

    #[test]
    fn v1_database_migrates_to_v2() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v1.sqlite3");
        let conv = ConversationKey::channel_topic(ChannelId(3), "old");
        let draft_key = DraftKey::NewTopic {
            channel_id: ChannelId(3),
        };
        {
            let conn = Connection::open(&path)?;
            conn.execute_batch("PRAGMA journal_mode = WAL;")?;
            conn.execute_batch(MIGRATIONS[0])?;
            conn.pragma_update(None, "user_version", 1)?;
            conn.execute(
                "INSERT INTO messages (id, conversation, sender_id, sender_name, timestamp, content_html, plain_text, flags)
                 VALUES (7, ?1, 1, 'S', 7, '<p>x</p>', 'legacy zebra', '[]')",
                params![encode_key(&conv)?],
            )?;
            conn.execute(
                "INSERT INTO drafts (key, text) VALUES (?1, 'draft body')",
                params![encode_key(&draft_key)?],
            )?;
            conn.execute(
                "INSERT INTO sync_state (key, value) VALUES ('last_event_id', '42')",
                [],
            )?;
        }
        let store = AccountStore::open(&path)?;
        assert_eq!(store.schema_version()?, SCHEMA_VERSION);
        for table in [
            "account_meta",
            "users",
            "channels",
            "topics",
            "user_topics",
            "dm_conversations",
            "custom_emoji",
        ] {
            let n: i64 = store.conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |r| r.get(0),
            )?;
            assert_eq!(n, 1, "missing table {table}");
        }
        let recent = store.load_recent_messages(&conv, 10)?;
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].plain_text, "legacy zebra");
        assert_eq!(store.search_fts("zebra", 10)?, vec![MessageId(7)]);
        assert_eq!(
            store.load_drafts()?,
            vec![(draft_key, DraftText("draft body".to_owned()))]
        );
        assert_eq!(store.sync_value("last_event_id")?.as_deref(), Some("42"));
        Ok(())
    }

    #[test]
    fn v3_database_migrates_to_v4() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v3.sqlite3");
        let conv = ConversationKey::channel_topic(ChannelId(3), "old");
        {
            let conn = Connection::open(&path)?;
            conn.execute_batch("PRAGMA journal_mode = WAL;")?;
            for (version, sql) in (1..).zip(&MIGRATIONS[..3]) {
                conn.execute_batch(sql)?;
                conn.pragma_update(None, "user_version", version)?;
            }
            conn.execute_batch(
                "INSERT INTO users (id, full_name, is_bot) VALUES (1, 'Me', 0), (2, 'Robot', 1);
                 INSERT INTO channels (id, name, subscribed, muted, pinned, color)
                 VALUES (3, 'general', 1, 0, 1, '#ffffff');",
            )?;
            conn.execute(
                "INSERT INTO messages (id, conversation, sender_id, sender_name, timestamp,
                                       content_html, plain_text, flags, last_edit_timestamp)
                 VALUES (7, ?1, 1, 'Me', 7, '<p>x</p>', 'legacy zebra', '[\"read\"]', 9)",
                params![encode_key(&conv)?],
            )?;
        }

        let mut store = AccountStore::open(&path)?;
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 4);
        let mut snap = store.load_sidebar_snapshot()?;
        let user = |id: u64, name: &str, is_bot: bool| UserSummary {
            id: UserId(id),
            full_name: name.to_owned(),
            is_bot,
            is_active: true,
        };
        assert_eq!(snap.users, [user(1, "Me", false), user(2, "Robot", true)]);
        assert_eq!(snap.channels.len(), 1);
        assert_eq!(snap.channels[0].name, "general");
        assert!(snap.channels[0].subscribed && snap.channels[0].pinned);
        assert!(snap.custom_emoji.is_empty());

        snap.users[1].is_active = false;
        snap.custom_emoji = vec![CustomEmoji {
            id: "1".to_owned(),
            name: "party".to_owned(),
            source_url: "/user_avatars/2/emoji/images/1.png".to_owned(),
            deactivated: true,
        }];
        store.save_sidebar_snapshot(&snap)?;
        drop(store);
        let store = AccountStore::open(&path)?;
        assert_eq!(store.load_sidebar_snapshot()?, snap);

        let recent = store.load_recent_messages(&conv, 10)?;
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].content_html, "<p>x</p>");
        assert_eq!(recent[0].flags, ["read"]);
        assert_eq!(recent[0].last_edit_timestamp, Some(9));
        assert_eq!(store.search_fts("zebra", 10)?, vec![MessageId(7)]);
        Ok(())
    }

    #[test]
    fn sidebar_snapshot_round_trip_and_replace() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let channel = |id: u64, name: &str| ChannelSummary {
            id: ChannelId(id),
            name: name.to_owned(),
            subscribed: true,
            muted: id == 2,
            pinned: id == 1,
            color: (id == 1).then(|| "#ff0000".to_owned()),
        };
        let topic = |name: &str, max: u64| TopicSummary {
            name: name.to_owned(),
            max_message_id: MessageId(max),
        };
        let emoji = |id: &str, name: &str, deactivated: bool| CustomEmoji {
            id: id.to_owned(),
            name: name.to_owned(),
            source_url: format!("https://cdn.zune.test/{id}.png"),
            deactivated,
        };
        let snap = SidebarSnapshot {
            realm_name: "Secret Realm".to_owned(),
            user_id: Some(UserId(5)),
            feature_level: 400,
            users: vec![
                UserSummary {
                    id: UserId(5),
                    full_name: "Alice Hidden".to_owned(),
                    is_bot: false,
                    is_active: true,
                },
                UserSummary {
                    id: UserId(9),
                    full_name: "Robo Hidden".to_owned(),
                    is_bot: true,
                    is_active: false,
                },
            ],
            channels: vec![channel(1, "general-hidden"), channel(2, "random-hidden")],
            topics: vec![
                (
                    ChannelId(1),
                    vec![
                        topic("older-hidden", 10),
                        topic("newest-hidden", 99),
                        topic("mid", 50),
                    ],
                ),
                (ChannelId(2), vec![topic("solo", 5)]),
            ],
            user_topics: vec![
                (ChannelId(1), "mid".to_owned(), VisibilityPolicy::Muted),
                (ChannelId(2), "solo".to_owned(), VisibilityPolicy::Followed),
            ],
            dm_conversations: vec![
                CachedDmConversation {
                    user_ids: vec![UserId(9), UserId(5)],
                    max_message_id: MessageId(20),
                },
                CachedDmConversation {
                    user_ids: vec![UserId(5), UserId(6)],
                    max_message_id: MessageId(30),
                },
            ],
            custom_emoji: vec![
                emoji("9", "zebra-hidden", false),
                emoji("2", "apple-hidden", true),
                emoji("10", "apple-hidden", false),
            ],
        };
        store.save_sidebar_snapshot(&snap)?;
        let loaded = store.load_sidebar_snapshot()?;
        assert_eq!(loaded.realm_name, "Secret Realm");
        assert_eq!(loaded.user_id, Some(UserId(5)));
        assert_eq!(loaded.feature_level, 400);
        assert_eq!(loaded.users, snap.users);
        assert_eq!(loaded.channels, snap.channels);
        let names: Vec<&str> = loaded.topics[0].1.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["newest-hidden", "mid", "older-hidden"]);
        assert_eq!(loaded.topics[1].0, ChannelId(2));
        assert_eq!(loaded.user_topics, snap.user_topics);
        assert_eq!(
            loaded.dm_conversations,
            vec![
                CachedDmConversation {
                    user_ids: vec![UserId(5), UserId(6)],
                    max_message_id: MessageId(30),
                },
                CachedDmConversation {
                    user_ids: vec![UserId(5), UserId(9)],
                    max_message_id: MessageId(20),
                },
            ]
        );

        assert_eq!(
            loaded.custom_emoji,
            vec![
                emoji("10", "apple-hidden", false),
                emoji("2", "apple-hidden", true),
                emoji("9", "zebra-hidden", false),
            ]
        );

        let debug = format!("{snap:?}");
        for secret in [
            "Secret", "Alice", "Robo", "hidden", "Hidden", "solo", "mid", "cdn", "png",
        ] {
            assert!(!debug.contains(secret), "Debug leaked {secret}: {debug}");
        }
        assert!(debug.contains("custom_emoji: 3"), "{debug}");

        let small = SidebarSnapshot {
            realm_name: "Other".to_owned(),
            user_id: None,
            feature_level: 401,
            users: vec![snap.users[0].clone()],
            channels: vec![channel(2, "random-hidden")],
            topics: vec![(ChannelId(2), vec![topic("solo", 6)])],
            user_topics: Vec::new(),
            dm_conversations: Vec::new(),
            custom_emoji: vec![emoji("9", "renamed", false)],
        };
        store.save_sidebar_snapshot(&small)?;
        let loaded = store.load_sidebar_snapshot()?;
        assert_eq!(loaded, small);
        Ok(())
    }

    #[test]
    fn load_messages_before_pages_oldest_first() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        let b = ConversationKey::channel_topic(ChannelId(1), "b");
        let rows: Vec<StoredMessage> = (1..=10)
            .map(|id| stored(if id % 2 == 0 { &a } else { &b }, id))
            .collect();
        store.upsert_messages(&rows)?;
        let ids = |v: Vec<StoredMessage>| v.iter().map(|m| m.id.0).collect::<Vec<_>>();
        assert_eq!(
            ids(store.load_messages_before(&a, MessageId(10), 2)?),
            [6, 8]
        );
        assert_eq!(
            ids(store.load_messages_before(&a, MessageId(8), 10)?),
            [2, 4, 6]
        );
        assert_eq!(
            ids(store.load_messages_before(&b, MessageId(10), 3)?),
            [5, 7, 9]
        );
        assert!(store.load_messages_before(&a, MessageId(2), 5)?.is_empty());
        assert!(store.load_messages_before(&a, MessageId(10), 0)?.is_empty());
        Ok(())
    }

    fn sub(id: u64, message_id: u64) -> StoredSubmessage {
        StoredSubmessage {
            id,
            message_id,
            sender_id: 1,
            msg_type: "widget".to_owned(),
            content: format!("secret-sub-{id}"),
        }
    }

    fn ids(store: &AccountStore, conv: &ConversationKey) -> Result<Vec<u64>, StoreError> {
        Ok(store
            .load_recent_messages(conv, 100)?
            .iter()
            .map(|m| m.id.0)
            .collect())
    }

    #[test]
    fn v2_database_migrates_to_v3() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v2.sqlite3");
        let conv = ConversationKey::channel_topic(ChannelId(3), "old");
        {
            let conn = Connection::open(&path)?;
            conn.execute_batch("PRAGMA journal_mode = WAL;")?;
            for sql in &MIGRATIONS[..2] {
                conn.execute_batch(sql)?;
            }
            conn.pragma_update(None, "user_version", 2)?;
            conn.execute(
                "INSERT INTO messages (id, conversation, sender_id, sender_name, timestamp, content_html, plain_text, flags)
                 VALUES (7, ?1, 1, 'S', 7, '<p>x</p>', 'legacy zebra', '[\"read\"]')",
                params![encode_key(&conv)?],
            )?;
        }
        let store = AccountStore::open(&path)?;
        assert_eq!(store.schema_version()?, SCHEMA_VERSION);
        let rows = store.load_recent_messages(&conv, 10)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].plain_text, "legacy zebra");
        assert_eq!(rows[0].flags, vec!["read".to_owned()]);
        assert_eq!(rows[0].last_edit_timestamp, None);
        assert!(rows[0].reactions.is_empty());
        assert!(rows[0].submessages.is_empty());
        assert_eq!(store.search_fts("zebra", 10)?, vec![MessageId(7)]);
        Ok(())
    }

    #[test]
    fn new_fields_round_trip() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        let mut m = stored(&conv, 1);
        m.last_edit_timestamp = Some(99);
        m.reactions = vec![ReactionView {
            emoji_name: "smile".to_owned(),
            emoji_code: "1f642".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
            user_ids: vec![UserId(2)],
        }];
        m.submessages = vec![sub(5, 1)];
        store.upsert_messages(std::slice::from_ref(&m))?;
        assert_eq!(store.load_recent_messages(&conv, 5)?, vec![m.clone()]);
        assert_eq!(store.load_messages_before(&conv, MessageId(2), 5)?, vec![m]);
        Ok(())
    }

    #[test]
    fn debug_redacts_message_content() {
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        let mut m = stored(&conv, 1);
        m.sender_name = "Alice Private".to_owned();
        m.content_html = "<p>html-secret</p>".to_owned();
        m.plain_text = "plain-secret".to_owned();
        m.submessages = vec![sub(5, 1)];
        let out = format!("{m:?}");
        for hidden in ["Alice Private", "html-secret", "plain-secret", "secret-sub"] {
            assert!(!out.contains(hidden), "{hidden} leaked: {out}");
        }
        assert!(out.contains("submessages_len"));
        let sub_out = format!("{:?}", sub(5, 1));
        assert!(!sub_out.contains("secret-sub"));
        assert!(sub_out.contains("[REDACTED]"));
        assert!(sub_out.contains("content_len"));
    }

    #[test]
    fn delete_messages_removes_rows_and_fts() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        store.upsert_messages(&[stored(&conv, 1), stored(&conv, 2), stored(&conv, 3)])?;
        store.delete_messages(&[MessageId(1), MessageId(3), MessageId(99)])?;
        assert_eq!(ids(&store, &conv)?, vec![2]);
        assert_eq!(store.search_fts("needle", 10)?, vec![MessageId(2)]);
        Ok(())
    }

    #[test]
    fn update_message_content_edit_and_rendering_only() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        store.upsert_messages(&[stored(&conv, 1)])?;
        store.update_message_content(
            MessageId(1),
            "<p>new</p>",
            "fresh walrus",
            Some(50),
            false,
        )?;
        let m = &store.load_recent_messages(&conv, 1)?[0];
        assert_eq!(m.content_html, "<p>new</p>");
        assert_eq!(m.last_edit_timestamp, Some(50));
        assert_eq!(store.search_fts("walrus", 10)?, vec![MessageId(1)]);
        assert!(store.search_fts("needle", 10)?.is_empty());

        store.update_message_content(MessageId(1), "<p>r</p>", "rendered otter", Some(77), true)?;
        let m = &store.load_recent_messages(&conv, 1)?[0];
        assert_eq!(m.plain_text, "rendered otter");
        assert_eq!(m.last_edit_timestamp, Some(50));
        assert_eq!(store.search_fts("otter", 10)?, vec![MessageId(1)]);

        store.update_message_content(MessageId(1), "<p>n</p>", "none edit", None, false)?;
        assert_eq!(
            store.load_recent_messages(&conv, 1)?[0].last_edit_timestamp,
            Some(50)
        );
        Ok(())
    }

    #[test]
    fn move_messages_changes_conversation() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        let b = ConversationKey::channel_topic(ChannelId(1), "b");
        store.upsert_messages(&[stored(&a, 1), stored(&a, 2), stored(&a, 3)])?;
        store.move_messages(&[MessageId(1), MessageId(3)], &b)?;
        assert_eq!(ids(&store, &a)?, vec![2]);
        assert_eq!(ids(&store, &b)?, vec![1, 3]);
        Ok(())
    }

    #[test]
    fn update_message_flags_variants() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        store.upsert_messages(&[stored(&conv, 1), stored(&conv, 2), stored(&conv, 3)])?;
        let flags = |store: &AccountStore| -> Result<Vec<Vec<String>>, StoreError> {
            Ok(store
                .load_recent_messages(&conv, 10)?
                .into_iter()
                .map(|m| m.flags)
                .collect())
        };
        store.update_message_flags(&[MessageId(2)], false, true, "starred")?;
        store.update_message_flags(&[MessageId(2)], false, true, "read")?;
        store.update_message_flags(&[MessageId(2)], false, true, "read")?;
        assert_eq!(
            flags(&store)?,
            vec![
                vec![],
                vec!["read".to_owned(), "starred".to_owned()],
                vec![]
            ]
        );
        store.update_message_flags(&[MessageId(1), MessageId(3)], false, true, "read")?;
        assert_eq!(flags(&store)?[0], vec!["read".to_owned()]);
        assert_eq!(flags(&store)?[2], vec!["read".to_owned()]);
        store.update_message_flags(&[], true, false, "read")?;
        assert_eq!(
            flags(&store)?,
            vec![vec![], vec!["starred".to_owned()], vec![]]
        );
        store.update_message_flags(&[], true, true, "mentioned")?;
        assert!(
            flags(&store)?
                .iter()
                .all(|f| f.contains(&"mentioned".to_owned()))
        );
        store.update_message_flags(&[MessageId(2)], false, false, "starred")?;
        assert_eq!(flags(&store)?[1], vec!["mentioned".to_owned()]);
        Ok(())
    }

    #[test]
    fn update_message_reaction_groups_and_cleans_up() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        store.upsert_messages(&[stored(&conv, 1)])?;
        let get = |store: &AccountStore| -> Result<Vec<ReactionView>, StoreError> {
            Ok(store.load_recent_messages(&conv, 1)?.remove(0).reactions)
        };
        store.update_message_reaction(
            MessageId(1),
            true,
            "unicode_emoji",
            "1f44d",
            "+1",
            UserId(9),
        )?;
        store.update_message_reaction(
            MessageId(1),
            true,
            "unicode_emoji",
            "1f44d",
            "+1",
            UserId(3),
        )?;
        store.update_message_reaction(
            MessageId(1),
            true,
            "unicode_emoji",
            "1f44d",
            "+1",
            UserId(3),
        )?;
        store.update_message_reaction(
            MessageId(1),
            true,
            "realm_emoji",
            "12",
            "party",
            UserId(4),
        )?;
        store.update_message_reaction(
            MessageId(1),
            true,
            "unicode_emoji",
            "1f389",
            "tada",
            UserId(4),
        )?;
        let r = get(&store)?;
        let keys: Vec<_> = r
            .iter()
            .map(|r| (r.reaction_type.as_str(), r.emoji_code.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("realm_emoji", "12"),
                ("unicode_emoji", "1f389"),
                ("unicode_emoji", "1f44d")
            ]
        );
        assert_eq!(r[2].user_ids, vec![UserId(3), UserId(9)]);
        store.update_message_reaction(
            MessageId(1),
            false,
            "unicode_emoji",
            "1f44d",
            "+1",
            UserId(3),
        )?;
        assert_eq!(get(&store)?[2].user_ids, vec![UserId(9)]);
        store.update_message_reaction(
            MessageId(1),
            false,
            "unicode_emoji",
            "1f44d",
            "+1",
            UserId(9),
        )?;
        store.update_message_reaction(
            MessageId(1),
            false,
            "unicode_emoji",
            "1f44d",
            "+1",
            UserId(9),
        )?;
        assert_eq!(get(&store)?.len(), 2);
        Ok(())
    }

    #[test]
    fn append_submessage_dedupes_and_sorts() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        store.upsert_messages(&[stored(&conv, 1)])?;
        store.append_submessage(&sub(9, 1))?;
        store.append_submessage(&sub(4, 1))?;
        store.append_submessage(&sub(9, 1))?;
        store.append_submessage(&sub(6, 1))?;
        let subs = store.load_recent_messages(&conv, 1)?.remove(0).submessages;
        assert_eq!(subs.iter().map(|s| s.id).collect::<Vec<_>>(), vec![4, 6, 9]);
        Ok(())
    }

    #[test]
    fn reconcile_full_range_replaces_conversation() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        let b = ConversationKey::channel_topic(ChannelId(1), "b");
        store.upsert_messages(&[stored(&a, 1), stored(&a, 2), stored(&a, 3), stored(&b, 10)])?;
        store.reconcile_conversation_messages(
            &a,
            &[stored(&a, 2), stored(&a, 4)],
            true,
            true,
            &[],
        )?;
        assert_eq!(ids(&store, &a)?, vec![2, 4]);
        assert_eq!(ids(&store, &b)?, vec![10]);
        Ok(())
    }

    #[test]
    fn reconcile_newest_only_keeps_live_ids() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        store.upsert_messages(&[
            stored(&a, 1),
            stored(&a, 5),
            stored(&a, 6),
            stored(&a, 7),
            stored(&a, 8),
        ])?;
        store.reconcile_conversation_messages(
            &a,
            &[stored(&a, 5), stored(&a, 7)],
            false,
            true,
            &[MessageId(8)],
        )?;
        assert_eq!(ids(&store, &a)?, vec![1, 5, 7, 8]);
        Ok(())
    }

    #[test]
    fn reconcile_middle_range_and_cross_conversation_safety() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        let b = ConversationKey::channel_topic(ChannelId(1), "b");
        store.upsert_messages(&[
            stored(&a, 1),
            stored(&a, 3),
            stored(&a, 4),
            stored(&a, 5),
            stored(&a, 9),
            stored(&b, 4_000),
        ])?;
        // Row 4 is in a's range [3, 5] and not returned, so it goes; b is untouched.
        store.reconcile_conversation_messages(
            &a,
            &[stored(&a, 3), stored(&a, 5)],
            false,
            false,
            &[],
        )?;
        assert_eq!(ids(&store, &a)?, vec![1, 3, 5, 9]);
        assert_eq!(ids(&store, &b)?, vec![4_000]);
        // An empty fetch without found flags deletes nothing.
        store.reconcile_conversation_messages(&a, &[], false, false, &[])?;
        assert_eq!(ids(&store, &a)?, vec![1, 3, 5, 9]);
        Ok(())
    }
}
