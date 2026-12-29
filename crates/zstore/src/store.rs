//! One Account's SQLite database.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, params, params_from_iter,
};
use zmodel::{
    AccountState, CachedMessage, ChannelId, ChannelSummary, ConversationKey, CustomEmoji,
    DmPreview, DraftKey, DraftText, MessageId, MessageView, ParsedSearch, ReactionView,
    RowCondition, TopicSummary, UserId, UserSummary, VisibilityPolicy, dm_preview_snippet,
};

use crate::sidebar::{SidebarWrite, write_snapshot};
use crate::writer::{WriteOp, Writer};
use crate::{CachedDmConversation, SidebarSnapshot, StoreError, StoreStats, private};

/// Current schema version, stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 4;
/// Page cache bound per database on the UI connection, in KiB (`PRAGMA cache_size = -2048`).
pub const CACHE_SIZE_KIB: i64 = 2 * 1024;
/// Page cache bound for the background writer connection, in KiB.
pub(crate) const WRITER_CACHE_SIZE_KIB: i64 = 512;
/// WAL size cap after checkpoint, in bytes (4 MiB).
const JOURNAL_SIZE_LIMIT_BYTES: i64 = 4 * 1024 * 1024;
/// Drafts are written at most this often per key.
pub const DRAFT_DEBOUNCE: Duration = Duration::from_millis(50);
/// Queued sidebar writes are committed together at most this long after the first one.
pub const SNAPSHOT_DEBOUNCE: Duration = Duration::from_millis(250);
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// How many messages of one Account `app` keeps cached, for
/// [`AccountStore::queue_prune_old_messages`].
pub const DEFAULT_MAX_CACHED_MESSAGES: usize = 100_000;

/// Single-query preview fetch joining `dm_conversations` to the newest cached message per DM via
/// `messages_by_conversation`.
const DM_PREVIEWS_SQL: &str =
    "SELECT d.user_ids, m.id, m.sender_id, m.sender_name, m.timestamp, m.plain_text
     FROM dm_conversations d
     JOIN messages m ON m.id = (
         SELECT m2.id FROM messages m2
         WHERE m2.conversation = '{\"DirectMessage\":' || d.user_ids || '}'
         ORDER BY m2.id DESC LIMIT 1
     )
     ORDER BY d.max_message_id DESC, d.user_ids";

/// The newest cached message of one Conversation up to a message ID, through
/// `messages_by_conversation`.
const DM_PREVIEW_SQL: &str = "SELECT id, sender_id, sender_name, timestamp, plain_text
     FROM messages WHERE conversation = ?1 AND id <= ?2
     ORDER BY id DESC LIMIT 1";

const FTS_UPDATE_TRIGGER_SQL: &str = "CREATE TRIGGER messages_fts_update AFTER UPDATE OF plain_text ON messages \
WHEN old.plain_text IS NOT new.plain_text BEGIN \
INSERT INTO messages_fts (messages_fts, rowid, plain_text) VALUES ('delete', old.id, old.plain_text); \
INSERT INTO messages_fts (rowid, plain_text) VALUES (new.id, new.plain_text); \
END";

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
CREATE TRIGGER messages_fts_update AFTER UPDATE OF plain_text ON messages
WHEN old.plain_text IS NOT new.plain_text BEGIN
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

macro_rules! message_columns {
    () => {
        "id, sender_id, sender_name, timestamp, content_html, plain_text, flags, last_edit_timestamp, reactions, submessages"
    };
}

macro_rules! joined_message_columns {
    () => {
        "m.id, m.sender_id, m.sender_name, m.timestamp, m.content_html, m.plain_text, m.flags, m.last_edit_timestamp, m.reactions, m.submessages"
    };
}

const LOAD_RECENT_SQL: &str = concat!(
    "SELECT ",
    message_columns!(),
    " FROM messages WHERE conversation = ?1 ORDER BY id DESC LIMIT ?2"
);
const LOAD_BEFORE_SQL: &str = concat!(
    "SELECT ",
    message_columns!(),
    " FROM messages WHERE conversation = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3"
);
/// The query of a cache search that finds `words` by their FTS5 expression, or every message
/// without them. It has no `LIMIT`: the caller stops reading once it has enough, which it can only
/// tell after looking at each row.
///
/// With words it sorts by `f.rowid`, which FTS5 walks newest first. Sorting by the equal `m.id`
/// reads and sorts every match. Without them it walks the table by its key.
fn search_sql(words: bool, conditions: &[String]) -> String {
    let mut sql = concat!(
        "SELECT m.conversation, ",
        joined_message_columns!(),
        " FROM "
    )
    .to_owned();
    sql.push_str(if words {
        "messages_fts f JOIN messages m ON m.id = f.rowid WHERE messages_fts MATCH ?"
    } else {
        "messages m WHERE 1"
    });
    for condition in conditions {
        sql.push_str(" AND ");
        sql.push_str(condition);
    }
    sql.push_str(if words {
        " ORDER BY f.rowid DESC"
    } else {
        " ORDER BY m.id DESC"
    });
    sql
}

/// How the `conversation` of every message in `channel` starts.
fn channel_prefix(channel: ChannelId) -> Result<String, StoreError> {
    let mut key = encode_key(&ConversationKey::channel_topic(channel, ""))?;
    let end = key.find("\"topic\"").unwrap_or(key.len());
    key.truncate(end);
    Ok(key)
}

/// `condition` as SQL on the row `m`, with its parameters added to `values`. A JSON string of
/// letters stands in `flags` exactly as it is written here.
fn condition_sql(condition: &RowCondition, values: &mut Vec<Value>) -> Result<String, StoreError> {
    let placeholders = |n: usize| vec!["?"; n].join(", ");
    Ok(match condition {
        RowCondition::Channel(ids) if ids.is_empty() => "0".to_owned(),
        RowCondition::Channel(ids) => {
            let mut tests = Vec::new();
            for id in ids {
                values.push(Value::Text(channel_prefix(*id)?));
                tests.push("instr(m.conversation, ?) = 1");
            }
            format!("({})", tests.join(" OR "))
        }
        RowCondition::Sender(ids) => {
            values.extend(ids.iter().map(|id| Value::Integer(id.0 as i64)));
            format!("m.sender_id IN ({})", placeholders(ids.len()))
        }
        RowCondition::Conversation(key) => {
            values.push(Value::Text(encode_key(key)?));
            "m.conversation = ?".to_owned()
        }
        RowCondition::Direct(direct) => {
            let test = if *direct { "=" } else { "<>" };
            format!("instr(m.conversation, '{{\"DirectMessage\"') {test} 1")
        }
        RowCondition::Flag(name, set) => {
            values.push(Value::Text(format!("\"{name}\"")));
            let test = if *set { ">" } else { "=" };
            format!("instr(m.flags, ?) {test} 0")
        }
        RowCondition::Reactions(some) => {
            let test = if *some { "<>" } else { "=" };
            format!("m.reactions {test} '[]'")
        }
        RowCondition::Html(text) => {
            values.push(Value::Text((*text).to_owned()));
            "instr(m.content_html, ?) > 0".to_owned()
        }
    })
}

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

/// A row that starts with its Conversation key, or `None` when that key cannot be read.
fn stored_with_conversation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<StoredMessage>> {
    let key: String = r.get(0)?;
    let Ok(conversation) = serde_json::from_str::<ConversationKey>(&key) else {
        tracing::warn!("skipping a cached message with an unreadable conversation");
        return Ok(None);
    };
    Ok(Some(stored_from_row(
        &conversation,
        read_message_row_at(r, 1)?,
    )))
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
            reactions = excluded.reactions, submessages = excluded.submessages
         WHERE messages.conversation IS NOT excluded.conversation
            OR messages.sender_id IS NOT excluded.sender_id
            OR messages.sender_name IS NOT excluded.sender_name
            OR messages.timestamp IS NOT excluded.timestamp
            OR messages.content_html IS NOT excluded.content_html
            OR messages.plain_text IS NOT excluded.plain_text
            OR messages.flags IS NOT excluded.flags
            OR messages.last_edit_timestamp IS NOT excluded.last_edit_timestamp
            OR messages.reactions IS NOT excluded.reactions
            OR messages.submessages IS NOT excluded.submessages",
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

/// A preview from the columns `id`, `sender_id`, `sender_name`, `timestamp`, and `plain_text`, of
/// which the first is column `at`.
fn dm_preview_row(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<DmPreview> {
    Ok(DmPreview {
        message_id: MessageId(r.get::<_, i64>(at)? as u64),
        sender_id: UserId(r.get::<_, i64>(at + 1)? as u64),
        sender_name: r.get(at + 2)?,
        timestamp: r.get(at + 3)?,
        preview_text: dm_preview_snippet(&r.get::<_, String>(at + 4)?),
    })
}

pub(crate) fn encode_key<T: serde::Serialize>(key: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(key)?)
}

/// The `sync_state` key that holds the ID of the first message of a Conversation, given the
/// Conversation as `messages.conversation` holds it.
fn oldest_key(conversation: &str) -> String {
    format!("oldest:{conversation}")
}

fn delete_sync_value(conn: &Connection, key: &str) -> Result<(), StoreError> {
    conn.prepare_cached("DELETE FROM sync_state WHERE key = ?1")?
        .execute(params![key])?;
    Ok(())
}

/// Deletes the oldest messages past the newest `max_messages`, at most `limit` of them and none of
/// the Conversation `keep`, and returns how many. Each Conversation that loses one also loses its
/// [`oldest_key`], so `conn` must be in a transaction.
pub(crate) fn delete_oldest(
    conn: &Connection,
    max_messages: i64,
    keep: Option<&str>,
    limit: Option<usize>,
) -> Result<usize, StoreError> {
    let limit = limit.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
    let mut deleted = 0;
    let mut conversations = BTreeSet::new();
    {
        // The innermost subquery finds the newest message past the limit. It is NULL, and nothing
        // is deleted, if another connection brought the count under the limit meanwhile. A
        // negative LIMIT is none.
        let mut stmt = conn.prepare_cached(
            "DELETE FROM messages
             WHERE id IN (
                 SELECT id FROM messages
                 WHERE id <= (SELECT id FROM messages ORDER BY id DESC LIMIT 1 OFFSET ?1)
                   AND (?2 IS NULL OR conversation <> ?2)
                 ORDER BY id ASC
                 LIMIT ?3
             )
             RETURNING conversation",
        )?;
        let mut rows = stmt.query(params![max_messages, keep, limit])?;
        while let Some(row) = rows.next()? {
            deleted += 1;
            conversations.insert(row.get::<_, String>(0)?);
        }
    }
    for conversation in &conversations {
        delete_sync_value(conn, &oldest_key(conversation))?;
    }
    Ok(deleted)
}

/// Fails if a newer version of Piluz wrote the database.
fn check_schema(conn: &Connection) -> Result<u32, StoreError> {
    let found = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    Ok(found)
}

pub(crate) fn configure(conn: &mut Connection) -> Result<(), StoreError> {
    configure_with_cache(conn, CACHE_SIZE_KIB)
}

pub(crate) fn configure_with_cache(
    conn: &mut Connection,
    cache_kib: i64,
) -> Result<(), StoreError> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // Take the write lock at the start. A deferred transaction that reads first fails with
    // SQLITE_BUSY_SNAPSHOT, without waiting, when the other connection commits before it writes.
    conn.set_transaction_behavior(TransactionBehavior::Immediate);
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::WalUnavailable(mode));
    }
    conn.execute_batch(&format!(
        "PRAGMA synchronous = NORMAL; PRAGMA cache_size = -{cache_kib}; PRAGMA journal_size_limit = {JOURNAL_SIZE_LIMIT_BYTES}; PRAGMA temp_store = MEMORY; PRAGMA foreign_keys = ON;"
    ))?;
    Ok(())
}

/// Replaces the legacy `AFTER UPDATE ON messages` trigger with the column-scoped variant without
/// bumping `PRAGMA user_version`, so older v4 releases can still open the database after rollback.
fn ensure_fts_update_trigger(conn: &mut Connection) -> Result<(), StoreError> {
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'messages_fts_update'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if sql
        .as_deref()
        .is_some_and(|s| !s.contains("AFTER UPDATE OF plain_text"))
    {
        let tx = conn.transaction()?;
        tx.execute_batch("DROP TRIGGER IF EXISTS messages_fts_update;")?;
        tx.execute_batch(FTS_UPDATE_TRIGGER_SQL)?;
        tx.commit()?;
    }
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let current = check_schema(conn)?;
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = index as u32 + 1;
        let step = |conn: &mut Connection| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()
        };
        step(conn).map_err(|source| StoreError::Migration {
            version,
            source: source.into(),
        })?;
        tracing::info!(version, "store schema migrated");
    }
    ensure_fts_update_trigger(conn)?;
    Ok(())
}

/// Deletes rows of the Conversation `key` with `low <= id <= high`, except those in `keep`.
/// Returns how many.
fn delete_missing(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    (low, high): (i64, i64),
    keep: &BTreeSet<i64>,
) -> Result<usize, StoreError> {
    let stored: Vec<i64> = tx
        .prepare_cached("SELECT id FROM messages WHERE conversation = ?1 AND id BETWEEN ?2 AND ?3")?
        .query_map(params![key, low, high], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut delete = tx.prepare_cached("DELETE FROM messages WHERE id = ?1")?;
    let mut deleted = 0;
    for id in stored.into_iter().filter(|id| !keep.contains(id)) {
        deleted += delete.execute(params![id])?;
    }
    Ok(deleted)
}

/// The inclusive row ID range for `[min_id, before_id)`, where `None` is unbounded.
fn row_range(min_id: Option<MessageId>, before_id: Option<MessageId>) -> (i64, i64) {
    let row_id = |id: MessageId| i64::try_from(id.0).unwrap_or(i64::MAX);
    (
        min_id.map_or(i64::MIN, row_id),
        before_id.map_or(i64::MAX, |id| row_id(id) - 1),
    )
}

/// One Account's database, opened in WAL mode with a bounded page cache.
pub struct AccountStore {
    conn: Connection,
    path: PathBuf,
    writer: Writer,
    /// Whether the writer thread may still hold a sidebar write.
    sidebar_queued: Cell<bool>,
}

impl fmt::Debug for AccountStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountStore").finish_non_exhaustive()
    }
}

impl AccountStore {
    /// Opens or creates the database at `path`, enables WAL, `synchronous = NORMAL`, and a
    /// bounded `cache_size`, runs pending migrations, and starts the writer thread. A database
    /// with a newer schema is refused before anything is written to it.
    ///
    /// On Unix the database files are owner-only, and so are the directories this creates. When
    /// `path` comes from [`account_db_path`](crate::account_db_path), an existing `accounts/` is
    /// tightened too, and so is a data directory that already holds Piluz files.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            // Any other parent may be a directory that Piluz does not own.
            let is_accounts = parent
                .file_name()
                .is_some_and(|name| name == private::ACCOUNTS_DIR);
            if is_accounts && let Some(data_dir) = parent.parent() {
                private::restrict_data_dir(data_dir);
            }
            private::create_dir_all(parent)?;
            if is_accounts {
                private::restrict(parent);
            }
        }
        private::prepare_database(&path)?;
        let mut conn = Connection::open(&path)?;
        private::restrict(&path);
        check_schema(&conn)?;
        configure(&mut conn)?;
        migrate(&mut conn)?;
        Ok(Self {
            writer: Writer::spawn(&path)?,
            conn,
            path,
            sidebar_queued: Cell::new(false),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Releases unused SQLite page-cache memory on the UI connection.
    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Applies every migration above the stored `user_version`, each in its own transaction.
    pub fn apply_migrations(&mut self) -> Result<(), StoreError> {
        migrate(&mut self.conn)
    }

    /// Inserts or replaces messages in one transaction.
    pub fn upsert_messages(&mut self, messages: &[StoredMessage]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        upsert_in(&tx, messages)?;
        tx.commit()?;
        Ok(())
    }

    fn load_messages(
        &self,
        conversation: &ConversationKey,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params, read_message_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(stored_from_row(conversation, row?));
        }
        out.reverse();
        Ok(out)
    }

    /// The newest `limit` messages of a Conversation, oldest first.
    pub fn load_recent_messages(
        &self,
        conversation: &ConversationKey,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        self.load_messages(
            conversation,
            LOAD_RECENT_SQL,
            params![encode_key(conversation)?, limit as i64],
        )
    }

    /// Up to `limit` messages of a Conversation with an ID strictly below `before_id`, oldest
    /// first.
    pub fn load_messages_before(
        &self,
        conversation: &ConversationKey,
        before_id: MessageId,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        self.load_messages(
            conversation,
            LOAD_BEFORE_SQL,
            params![encode_key(conversation)?, before_id.0 as i64, limit as i64],
        )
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

    /// Deletes cached messages older than the newest `max_messages`, in one transaction, and
    /// returns how many. The search index follows through its delete trigger.
    ///
    /// Every message of `keep_conversation` stays, however old, so the cache can hold that
    /// Conversation's older messages on top of `max_messages`. Message IDs grow with time, so
    /// the oldest messages are the ones with the lowest IDs. A Conversation that loses a message
    /// also loses its [`conversation_found_oldest`](Self::conversation_found_oldest).
    ///
    /// Nothing else calls this: `open` and `upsert_messages` never prune.
    pub fn prune_old_messages(
        &mut self,
        max_messages: usize,
        keep_conversation: Option<&ConversationKey>,
    ) -> Result<usize, StoreError> {
        let max = i64::try_from(max_messages).unwrap_or(i64::MAX);
        // Counts index entries, which are far smaller than the rows, and takes no write lock.
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
        if count <= max {
            return Ok(0);
        }
        let keep = keep_conversation.map(encode_key).transpose()?;
        let tx = self.conn.transaction()?;
        let deleted = delete_oldest(&tx, max, keep.as_deref(), None)?;
        tx.commit()?;
        Ok(deleted)
    }

    /// [`prune_old_messages`](Self::prune_old_messages) on the writer thread, for a cache that may
    /// be far past the limit. Returns at once. Each batch of up to 1,000 messages is its own
    /// transaction, with a pause after it, so other writes do not wait for the whole prune. A
    /// failed batch is logged and tried again, first after a second and then up to a minute.
    ///
    /// [`flush_drafts`](Self::flush_drafts), [`load_drafts`](Self::load_drafts), which calls it,
    /// and dropping the store give up what is left of a prune instead of waiting for it. The
    /// batches done so far stay deleted, and the next prune continues from there.
    pub fn queue_prune_old_messages(
        &self,
        max_messages: usize,
        keep_conversation: Option<&ConversationKey>,
    ) -> Result<(), StoreError> {
        self.writer.send(WriteOp::PruneOldMessages {
            max_messages,
            keep_conversation: keep_conversation.map(encode_key).transpose()?,
        })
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
        tx.prepare_cached(
            "UPDATE messages SET content_html = ?2, plain_text = ?3,
                last_edit_timestamp = COALESCE(?4, last_edit_timestamp)
             WHERE id = ?1",
        )?
        .execute(params![
            id.0 as i64,
            content_html,
            plain_text,
            (!rendering_only).then_some(last_edit_timestamp).flatten()
        ])?;
        tx.commit()?;
        Ok(())
    }

    /// Moves messages to another Conversation in one transaction. One that is not cached may be
    /// older than the messages of `conversation` that are, so that Conversation then loses its
    /// [`conversation_found_oldest`](Self::conversation_found_oldest).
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
            let mut all_cached = true;
            for id in ids {
                all_cached &= stmt.execute(params![id.0 as i64, key])? > 0;
            }
            if !all_cached {
                delete_sync_value(&tx, &oldest_key(&key))?;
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
        let targets: Vec<(i64, String)> = if all {
            let mut all_stmt = tx.prepare_cached("SELECT id, flags FROM messages")?;
            all_stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        } else {
            let mut stmt = tx.prepare_cached("SELECT id, flags FROM messages WHERE id = ?1")?;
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
            .prepare_cached("SELECT reactions FROM messages WHERE id = ?1")?
            .query_row(params![id.0 as i64], |r| r.get(0))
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
        tx.prepare_cached("UPDATE messages SET reactions = ?2 WHERE id = ?1")?
            .execute(params![id.0 as i64, serde_json::to_string(&reactions)?])?;
        tx.commit()?;
        Ok(())
    }

    /// Appends a widget event to its message unless one with the same `id` is stored.
    pub fn append_submessage(&mut self, sub: &StoredSubmessage) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let raw: Option<String> = tx
            .prepare_cached("SELECT submessages FROM messages WHERE id = ?1")?
            .query_row(params![sub.message_id as i64], |r| r.get(0))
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
        tx.prepare_cached("UPDATE messages SET submessages = ?2 WHERE id = ?1")?
            .execute(params![
                sub.message_id as i64,
                serde_json::to_string(&subs)?
            ])?;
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
        let min_id = messages.iter().map(|m| m.id).min();
        let past_max = messages
            .iter()
            .map(|m| MessageId(m.id.0.saturating_add(1)))
            .max();
        let range = if found_oldest && found_newest {
            Some(row_range(None, None))
        } else if found_newest {
            min_id.map(|min| row_range(Some(min), None))
        } else {
            min_id.map(|min| row_range(Some(min), past_max))
        };
        let tx = self.conn.transaction()?;
        if let Some(range) = range {
            delete_missing(&tx, &key, range, &keep)?;
        }
        upsert_in(&tx, messages)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes the cached messages of `conversation` with an ID in `[min_id, before_id)` that
    /// are in neither `kept_ids` nor `live_ids`, and returns how many. `None` leaves that end
    /// of the range open. Newer rows and other Conversations are untouched.
    ///
    /// For a page of older history fetched before the message `before_id`: `kept_ids` are the
    /// IDs on the page, `min_id` is the smallest of them, or `None` when the page reached the
    /// oldest message, `found_oldest` is whether the server said it did, and `live_ids` are
    /// messages that arrived by event during the fetch. A page with no messages that did not
    /// reach the oldest one covers no range, so nothing is deleted for it.
    pub fn reconcile_conversation_range(
        &self,
        conversation: &ConversationKey,
        kept_ids: &[MessageId],
        min_id: Option<MessageId>,
        before_id: Option<MessageId>,
        found_oldest: bool,
        live_ids: &[MessageId],
    ) -> Result<usize, StoreError> {
        if kept_ids.is_empty() && min_id.is_none() && !found_oldest {
            return Ok(0);
        }
        let key = encode_key(conversation)?;
        let keep = kept_ids
            .iter()
            .chain(live_ids)
            .map(|id| id.0 as i64)
            .collect();
        let tx = self.conn.unchecked_transaction()?;
        let deleted = delete_missing(&tx, &key, row_range(min_id, before_id), &keep)?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Replaces the cached sidebar state in one transaction, so removed items do not linger.
    ///
    /// Runs on the calling thread and rewrites every row, so it suits examples and tests that fill
    /// a cache. `app`'s `AppHost` runs on the UI thread and uses
    /// [`save_snapshot_async`](Self::save_snapshot_async) and the single-row methods.
    pub fn save_sidebar_snapshot(&mut self, snapshot: &SidebarSnapshot) -> Result<(), StoreError> {
        if self.sidebar_queued.get() {
            // `snapshot` is newer than all of them, so none may be written after it.
            let (ack_tx, ack_rx) = mpsc::channel();
            self.writer.send(WriteOp::DiscardSidebar(ack_tx))?;
            ack_rx.recv().map_err(|_| StoreError::WriterGone)?;
            self.sidebar_queued.set(false);
        }
        let tx = self.conn.transaction()?;
        write_snapshot(&tx, snapshot)?;
        tx.commit()?;
        Ok(())
    }

    /// Queues `snapshot` for the writer thread, which replaces the cached sidebar state with it
    /// at most [`SNAPSHOT_DEBOUNCE`] later. Only the latest queued snapshot is written.
    ///
    /// This and the single-row methods below are applied in the order they were called. An `Ok`
    /// means queued: a write that fails is logged and tried again, after a wait that grows to a
    /// minute. [`flush_drafts`](Self::flush_drafts) and dropping the store both write what is
    /// queued without waiting. A crash can lose it, and the next registration brings it back.
    pub fn save_snapshot_async(&self, snapshot: SidebarSnapshot) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::Snapshot(Box::new(snapshot)))
    }

    /// Queues one user's row, as [`save_snapshot_async`](Self::save_snapshot_async) does.
    pub fn upsert_user(&self, user: &UserSummary) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::UpsertUser(user.clone()))
    }

    /// Queues the removal of one user's row.
    pub fn remove_user(&self, id: UserId) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::RemoveUser(id))
    }

    /// Queues one Channel's row. Its Topics are left alone.
    pub fn upsert_channel(&self, channel: &ChannelSummary) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::UpsertChannel(channel.clone()))
    }

    /// Queues the removal of a Channel and its Topic list. Its messages and visibility policies
    /// stay.
    pub fn remove_channel(&self, id: ChannelId) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::RemoveChannel(id))
    }

    /// Queues replacing one Channel's Topic list without touching any other sidebar table.
    pub fn queue_replace_channel_topics(
        &self,
        channel: ChannelId,
        topics: Vec<TopicSummary>,
    ) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::ReplaceChannelTopics(channel, topics))
    }

    /// Queues one Topic's row, replacing the stored `max_message_id` even with a lower one.
    pub fn upsert_topic_meta(
        &self,
        channel: ChannelId,
        topic: &TopicSummary,
    ) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::UpsertTopic(channel, topic.clone()))
    }

    /// Queues one Direct Message Conversation's row. The order of `user_ids` does not matter.
    pub fn upsert_dm_meta(&self, dm: &CachedDmConversation) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::UpsertDm(dm.clone()))
    }

    /// Queues a Topic's visibility policy. [`VisibilityPolicy::None`] removes the stored one.
    pub fn upsert_user_topic_policy(
        &self,
        channel: ChannelId,
        topic: &str,
        policy: VisibilityPolicy,
    ) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::SetTopicPolicy(
            channel,
            topic.to_owned(),
            policy,
        ))
    }

    /// Queues one custom emoji's row.
    pub fn upsert_custom_emoji(&self, emoji: &CustomEmoji) -> Result<(), StoreError> {
        self.queue_sidebar(SidebarWrite::UpsertCustomEmoji(emoji.clone()))
    }

    fn queue_sidebar(&self, write: SidebarWrite) -> Result<(), StoreError> {
        self.writer.send(WriteOp::Sidebar(write))?;
        self.sidebar_queued.set(true);
        Ok(())
    }

    /// Reads the cached sidebar state. Users and channels are ordered by ID, topics by
    /// descending `max_message_id` within each channel, DM conversations by descending
    /// `max_message_id`, and custom emoji by name, then ID. Queued sidebar writes are committed
    /// first. Fails when [`flush_drafts`](Self::flush_drafts) does.
    pub fn load_sidebar_snapshot(&self) -> Result<SidebarSnapshot, StoreError> {
        if self.sidebar_queued.get() {
            self.flush_drafts()?;
        }
        Self::read_sidebar_snapshot(&self.conn)
    }

    pub fn load_sidebar_snapshot_read_only(path: &Path) -> Result<SidebarSnapshot, StoreError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        check_schema(&conn)?;
        Self::read_sidebar_snapshot(&conn)
    }

    fn read_sidebar_snapshot(conn: &Connection) -> Result<SidebarSnapshot, StoreError> {
        let meta = |key: &str| -> Result<Option<String>, StoreError> {
            Ok(conn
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

        let users = conn
            .prepare_cached("SELECT id, full_name, is_bot, is_active FROM users ORDER BY id")?
            .query_map([], |r| {
                Ok(UserSummary {
                    id: UserId(r.get::<_, i64>(0)? as u64),
                    full_name: r.get(1)?,
                    is_bot: r.get(2)?,
                    is_active: r.get(3)?,
                    avatar_url: None,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let channels = conn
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
                    // Not cached. `/register` brings both.
                    description: String::new(),
                    invite_only: false,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut topics: Vec<(ChannelId, Vec<TopicSummary>)> = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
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

        let user_topics = conn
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
            let mut stmt = conn.prepare_cached(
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

        let custom_emoji = conn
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

    /// The newest cached message of every cached Direct Message Conversation, in the order of
    /// [`load_sidebar_snapshot`](Self::load_sidebar_snapshot). Conversations without a cached
    /// message are left out. Queued sidebar writes are committed first. Fails when
    /// [`flush_drafts`](Self::flush_drafts) does.
    pub fn load_dm_previews(&self) -> Result<Vec<(ConversationKey, DmPreview)>, StoreError> {
        if self.sidebar_queued.get() {
            self.flush_drafts()?;
        }
        let mut stmt = self.conn.prepare_cached(DM_PREVIEWS_SQL)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, dm_preview_row(r, 1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (ids, preview) = row?;
            let Ok(user_ids) = serde_json::from_str::<Vec<UserId>>(&ids) else {
                tracing::warn!("skipping DM conversation with unreadable key");
                continue;
            };
            out.push((ConversationKey::direct_message(user_ids), preview));
        }
        Ok(out)
    }

    /// The newest cached message of each of `dms` with at most the message ID given with it, in the
    /// order of `dms`. Conversations without one are left out. Reads one row for each of `dms`, for
    /// a list that shows a page of many, and does not wait for queued writes.
    pub fn load_dm_previews_of(
        &self,
        dms: &[(ConversationKey, MessageId)],
    ) -> Result<Vec<(ConversationKey, DmPreview)>, StoreError> {
        let mut stmt = self.conn.prepare_cached(DM_PREVIEW_SQL)?;
        let mut out = Vec::with_capacity(dms.len());
        for (key, up_to) in dms {
            let up_to = i64::try_from(up_to.0).unwrap_or(i64::MAX);
            let newest = stmt
                .query_row(params![encode_key(key)?, up_to], |r| dm_preview_row(r, 0))
                .optional()?;
            out.extend(newest.map(|preview| (key.clone(), preview)));
        }
        Ok(out)
    }

    /// Queues a draft write; edits to the same key within [`DRAFT_DEBOUNCE`] coalesce into
    /// one write on the background writer thread.
    pub fn save_draft_debounced(&self, key: &DraftKey, text: &DraftText) -> Result<(), StoreError> {
        self.writer
            .send(WriteOp::SaveDraft(encode_key(key)?, text.0.clone()))
    }

    /// Queues removal of a draft, ordered after any pending save of the same key.
    pub fn clear_draft(&self, key: &DraftKey) -> Result<(), StoreError> {
        self.writer.send(WriteOp::ClearDraft(encode_key(key)?))
    }

    /// Blocks until queued Draft and sidebar writes are committed. Tries both, and returns an
    /// error if either fails. What was not written stays queued and is tried again later. Gives up
    /// a queued [prune](Self::queue_prune_old_messages).
    pub fn flush_drafts(&self) -> Result<(), StoreError> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.writer.send(WriteOp::Flush(ack_tx))?;
        let flushed = ack_rx.recv().map_err(|_| StoreError::WriterGone)?;
        self.sidebar_queued.set(flushed.sidebar.is_err());
        flushed.drafts.and(flushed.sidebar)
    }

    /// Every saved draft, after committing queued writes. Fails when
    /// [`flush_drafts`](Self::flush_drafts) does.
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

    /// [`Self::search_messages`] for an FTS5 `MATCH` expression alone.
    #[cfg(test)]
    fn search_messages_fts(
        &self,
        fts_expr: &str,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        if fts_expr.trim().is_empty() {
            return Ok(Vec::new());
        }
        self.search_rows(Some(fts_expr), &[], Vec::new(), limit, |_| true)
    }

    /// The cached messages with these IDs, in no particular order. IDs that are not cached, and rows
    /// whose Conversation key cannot be read, are left out.
    pub fn load_messages_by_id(&self, ids: &[MessageId]) -> Result<Vec<StoredMessage>, StoreError> {
        let mut stmt = self.conn.prepare_cached(concat!(
            "SELECT m.conversation, ",
            joined_message_columns!(),
            " FROM messages m WHERE m.id = ?1"
        ))?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let mut rows = stmt.query(params![id.0 as i64])?;
            if let Some(row) = rows.next()? {
                out.extend(stored_with_conversation(row)?);
            }
        }
        Ok(out)
    }

    /// The newest `limit` cached messages that `search` finds, oldest first: those with its words
    /// that pass its operators. `acct` is the Account of this cache, the one `search` was parsed
    /// for. An operator the cache cannot apply is left out, and a search with nothing else finds
    /// nothing.
    ///
    /// Rows are read newest first, one at a time, until there are `limit` matches or none are left,
    /// so memory holds the matches only.
    pub fn search_messages(
        &self,
        search: &ParsedSearch,
        acct: &AccountState,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        if !search.searches_cache() {
            return Ok(Vec::new());
        }
        let mut values = Vec::new();
        let mut conditions = search
            .filter
            .row_conditions()
            .iter()
            .map(|condition| condition_sql(condition, &mut values))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(excluded) = &search.fts_excluded {
            conditions.push(
                "m.id NOT IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?)"
                    .to_owned(),
            );
            values.push(Value::Text(excluded.clone()));
        }
        self.search_rows(
            search.fts_query.as_deref(),
            &conditions,
            values,
            limit,
            |m| {
                let message = CachedMessage {
                    conversation: &m.conversation,
                    sender_id: m.sender_id,
                    sender_name: &m.sender_name,
                    flags: &m.flags,
                    content_html: &m.content_html,
                    has_reactions: !m.reactions.is_empty(),
                };
                search.filter.matches(acct, &message)
            },
        )
    }

    /// Runs [`search_sql`] with the parameters `values` of `conditions`, and keeps the first
    /// `limit` rows that `accept` takes. They come back oldest first.
    fn search_rows(
        &self,
        words: Option<&str>,
        conditions: &[String],
        values: Vec<Value>,
        limit: usize,
        accept: impl Fn(&StoredMessage) -> bool,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut out = Vec::new();
        if limit == 0 {
            return Ok(out);
        }
        let sql = search_sql(words.is_some(), conditions);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let words = words.map(|w| Value::Text(w.to_owned()));
        let mut rows = stmt.query(params_from_iter(words.into_iter().chain(values)))?;
        while let Some(row) = rows.next()? {
            if let Some(message) = stored_with_conversation(row)?
                && accept(&message)
            {
                out.push(message);
                if out.len() == limit {
                    break;
                }
            }
        }
        out.reverse();
        Ok(out)
    }

    /// Reads a value from the `sync_state` table (for example the last event ID).
    pub fn sync_value(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .prepare_cached("SELECT value FROM sync_state WHERE key = ?1")?
            .query_row(params![key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_sync_value(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn
            .prepare_cached(
                "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![key, value])?;
        Ok(())
    }

    /// Whether the cache has the first message of the Conversation `key`, so that the server has
    /// nothing older. The message that
    /// [`set_conversation_found_oldest`](Self::set_conversation_found_oldest) saved has to be
    /// cached in that Conversation still: storing it can have failed, and an earlier release
    /// deletes messages without touching this.
    pub fn conversation_found_oldest(&self, key: &ConversationKey) -> Result<bool, StoreError> {
        let conversation = encode_key(key)?;
        let value = self.sync_value(&oldest_key(&conversation))?;
        let Some(id) = value.and_then(|v| v.parse::<u64>().ok()) else {
            return Ok(false);
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE conversation = ?1 AND id = ?2)",
        )?;
        Ok(stmt.query_row(params![conversation, id as i64], |r| r.get(0))?)
    }

    /// Saves which message is the first of the Conversation `key`, or with `None` that it is not
    /// known or there is none.
    pub fn set_conversation_found_oldest(
        &self,
        key: &ConversationKey,
        oldest_message_id: Option<MessageId>,
    ) -> Result<(), StoreError> {
        let key = oldest_key(&encode_key(key)?);
        match oldest_message_id {
            Some(id) => self.set_sync_value(&key, &id.0.to_string()),
            None => delete_sync_value(&self.conn, &key),
        }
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
    use std::time::Instant;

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

    /// Sorting every match before the limit takes hundreds of milliseconds for a common word in a
    /// full cache, on the UI thread.
    #[test]
    fn fts_search_stops_at_the_limit_without_sorting_every_match() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(9), "animals");
        // Written out of order, so insertion order cannot pass for ID order.
        let rows: Vec<_> = (1..=40)
            .map(|i| text_row((i * 7) % 41, &conv, "a common word"))
            .collect();
        store.upsert_messages(&rows)?;
        let plan: Vec<String> = store
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {}", search_sql(true, &[])))?
            .query_map(params!["\"common\""], |r| r.get("detail"))?
            .collect::<Result<_, _>>()?;
        assert!(!plan.is_empty());
        assert!(
            !plan
                .iter()
                .any(|step| step.contains("USE TEMP B-TREE FOR ORDER BY")),
            "{plan:?}"
        );
        let hits = store.search_messages_fts("\"common\"", 3)?;
        assert_eq!(hit_ids(&hits), vec![38, 39, 40]);
        Ok(())
    }

    /// The Account the operator tests search: user 1, with "General" (9), the muted "Noise" (10),
    /// and Alice (2).
    fn search_acct() -> AccountState {
        let mut acct =
            AccountState::new(zmodel::AccountId("a".to_owned()), "https://chat.zune.test");
        acct.user_id = Some(UserId(1));
        for (id, name) in [(9, "General"), (10, "Noise"), (91, "Ninety")] {
            let channel = ChannelSummary {
                id: ChannelId(id),
                name: name.to_owned(),
                subscribed: true,
                muted: id == 10,
                pinned: false,
                color: None,
                description: String::new(),
                invite_only: false,
            };
            acct.unread.set_channel_muted(channel.id, channel.muted);
            acct.channels.insert(channel.id, channel);
        }
        acct.unread
            .set_topic_policy(ChannelId(10), "watched", VisibilityPolicy::Followed);
        for (id, name) in [(1, "Me"), (2, "Alice"), (3, "Bob")] {
            let user = UserSummary {
                id: UserId(id),
                full_name: name.to_owned(),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            };
            acct.users.insert(user.id, user);
        }
        acct
    }

    fn search(store: &AccountStore, query: &str, limit: usize) -> Result<Vec<u64>, StoreError> {
        let acct = search_acct();
        let parsed = zmodel::parse_search_query(query, &acct);
        Ok(hit_ids(&store.search_messages(&parsed, &acct, limit)?))
    }

    /// One message for each operator to find.
    fn save_operator_rows(store: &mut AccountStore) -> Result<(), StoreError> {
        let topic = |channel, name: &str| ConversationKey::channel_topic(ChannelId(channel), name);
        let dm = |users: &[u64]| ConversationKey::direct_message(users.iter().copied().map(UserId));
        let general = topic(9, "Plans");
        let mut rows = vec![
            text_row(1, &general, "walrus one"),
            text_row(2, &topic(10, "chatter"), "walrus two"),
            text_row(3, &topic(10, "Watched"), "otter three"),
            text_row(4, &dm(&[1, 2]), "walrus four"),
            text_row(5, &dm(&[1, 2, 3]), "otter five"),
            text_row(6, &dm(&[1]), "walrus six"),
            text_row(7, &topic(91, "{\"DirectMessage\""), "walrus seven"),
            text_row(8, &general, "otter eight"),
        ];
        for row in &mut rows {
            row.flags = vec!["read".to_owned()];
            row.sender_id = UserId(3);
            row.sender_name = "Bob".to_owned();
        }
        rows[0].flags = vec!["read".to_owned(), "starred".to_owned()];
        rows[1].flags = vec!["stream_wildcard_mentioned".to_owned()];
        rows[3].flags = vec!["has_alert_word".to_owned(), "read".to_owned()];
        rows[3].sender_id = UserId(2);
        rows[3].sender_name = "Alice before".to_owned();
        rows[7].content_html = "<p><a href=\"/user_uploads/2/a.pdf\">a.pdf</a></p>".to_owned();
        rows[7].reactions = vec![ReactionView {
            emoji_name: "tada".to_owned(),
            emoji_code: "1f389".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
            user_ids: vec![UserId(3)],
        }];
        store.upsert_messages(&rows)
    }

    /// Every operator with words, without them, and negated. The SQL conditions and the filter have
    /// to agree, so each expected list is what the filter alone would find, too.
    #[test]
    fn operators_apply_with_and_without_words() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        save_operator_rows(&mut store)?;
        for (query, expected) in [
            ("channel:general", &[1, 8][..]),
            ("channel:9", &[1, 8]),
            ("channel:nowhere", &[]),
            ("topic:plans", &[1, 8]),
            ("sender:alice", &[4]),
            ("from:2", &[4]),
            ("dm:alice", &[4]),
            ("dm:alice,bob", &[5]),
            ("dm:me", &[6]),
            ("is:starred", &[1]),
            ("is:unread", &[2]),
            ("is:mentioned", &[2]),
            ("is:dm", &[4, 5, 6]),
            ("is:private", &[4, 5, 6]),
            ("is:alerted", &[4]),
            ("is:followed", &[3]),
            ("is:muted", &[2]),
            ("has:link", &[8]),
            ("has:attachment", &[8]),
            ("has:image", &[]),
            ("has:reaction", &[8]),
            ("channel:noise is:unread", &[2]),
            ("is:dm -dm:me -is:alerted", &[5]),
        ] {
            assert_eq!(search(&store, query, 10)?, expected, "{query}");
            let parsed = zmodel::parse_search_query(query, &search_acct());
            let all = store.search_rows(None, &[], Vec::new(), 10, |m| {
                let message = CachedMessage {
                    conversation: &m.conversation,
                    sender_id: m.sender_id,
                    sender_name: &m.sender_name,
                    flags: &m.flags,
                    content_html: &m.content_html,
                    has_reactions: !m.reactions.is_empty(),
                };
                parsed.filter.matches(&search_acct(), &message)
            })?;
            assert_eq!(hit_ids(&all), expected, "{query} without SQL conditions");

            let with_word = search(&store, &format!("walrus {query}"), 10)?;
            let walrus = [1, 2, 4, 6, 7];
            let both: Vec<u64> = walrus
                .into_iter()
                .filter(|id| expected.contains(id))
                .collect();
            assert_eq!(with_word, both, "walrus {query}");
            if !query.contains(' ') {
                let others: Vec<u64> = (1..=8).filter(|id| !expected.contains(id)).collect();
                assert_eq!(
                    search(&store, &format!("-{query}"), 10)?,
                    others,
                    "-{query}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn negated_words_need_no_plain_word() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        save_operator_rows(&mut store)?;
        assert_eq!(search(&store, "-walrus", 10)?, [3, 5, 8]);
        assert_eq!(search(&store, "-walrus -\"otter five\"", 10)?, [3, 8]);
        assert_eq!(search(&store, "-walrus is:dm", 10)?, [5]);
        // Whole words only, as with a plain word.
        assert_eq!(search(&store, "-wal -otter", 10)?, [1, 2, 4, 6, 7]);
        assert_eq!(search(&store, "walrus -one is:starred", 10)?, [0; 0]);
        Ok(())
    }

    /// The Account does not know whose address it is, so the rest of the query decides, if any.
    #[test]
    fn an_operator_the_cache_cannot_apply_is_left_out() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        save_operator_rows(&mut store)?;
        assert_eq!(search(&store, "sender:x@y.test", 10)?, [0; 0]);
        assert_eq!(search(&store, "sender:x@y.test is:starred", 10)?, [1]);
        assert_eq!(search(&store, "", 10)?, [0; 0]);
        assert_eq!(search(&store, "is:dm", 0)?, [0; 0]);
        Ok(())
    }

    /// The limit counts matches, not the rows looked at, and keeps the newest.
    #[test]
    fn the_limit_applies_after_the_operators() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let plans = ConversationKey::channel_topic(ChannelId(9), "plans");
        let noise = ConversationKey::channel_topic(ChannelId(10), "x");
        let mut rows: Vec<_> = (1..=60)
            .map(|i| text_row(i, if i <= 5 { &plans } else { &noise }, "walrus"))
            .collect();
        for row in &mut rows[..3] {
            row.flags = vec!["starred".to_owned()];
        }
        store.upsert_messages(&rows)?;
        for words in ["", "walrus "] {
            for (filter, expected) in [
                ("channel:general", [3, 4, 5]),
                ("topic:plans", [3, 4, 5]),
                ("is:unread", [1, 2, 3]),
                ("is:starred", [1, 2, 3]),
                ("-is:starred", [58, 59, 60]),
            ] {
                let query = format!("{words}{filter}");
                assert_eq!(search(&store, &query, 3)?, expected, "{query}");
            }
        }
        Ok(())
    }

    /// Without a sort SQLite reads row by row, so a search ends at its limit.
    #[test]
    fn operator_searches_walk_the_newest_rows_without_a_sort() -> Result<(), StoreError> {
        let (_dir, store) = open_temp()?;
        let acct = search_acct();
        for query in [
            "is:starred",
            "is:dm",
            "-is:unread",
            "channel:general",
            "sender:alice",
            "dm:alice",
            "has:reaction",
            "has:link",
            "-walrus",
        ] {
            let parsed = zmodel::parse_search_query(query, &acct);
            let mut values = Vec::new();
            let mut conditions = Vec::new();
            for condition in parsed.filter.row_conditions() {
                conditions.push(condition_sql(&condition, &mut values)?);
            }
            for words in [false, true] {
                let sql = format!("EXPLAIN QUERY PLAN {}", search_sql(words, &conditions));
                let first = words.then(|| Value::Text("\"walrus\"".to_owned()));
                let mut stmt = store.conn.prepare(&sql)?;
                let plan: Vec<String> = stmt
                    .query_map(
                        params_from_iter(first.into_iter().chain(values.clone())),
                        |r| r.get("detail"),
                    )?
                    .collect::<Result<_, _>>()?;
                assert!(
                    !plan.is_empty() && !plan.iter().any(|step| step.contains("ORDER BY")),
                    "{query}: {plan:?}"
                );
            }
        }
        Ok(())
    }

    fn save_dms(
        store: &mut AccountStore,
        dms: Vec<CachedDmConversation>,
    ) -> Result<(), StoreError> {
        store.save_sidebar_snapshot(&SidebarSnapshot {
            dm_conversations: dms,
            ..sidebar("Realm", &[1, 2])
        })
    }

    #[test]
    fn fts_update_trigger_upgrades_in_place_and_skips_non_text_updates() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("legacy.sqlite3");
        {
            let mut conn = Connection::open(&path)?;
            configure(&mut conn)?;
            migrate(&mut conn)?;
            conn.execute_batch(
                "DROP TRIGGER messages_fts_update;
                 CREATE TRIGGER messages_fts_update AFTER UPDATE ON messages BEGIN
                     INSERT INTO messages_fts (messages_fts, rowid, plain_text) VALUES ('delete', old.id, old.plain_text);
                     INSERT INTO messages_fts (rowid, plain_text) VALUES (new.id, new.plain_text);
                 END;",
            )?;
        }
        let mut store = AccountStore::open(&path)?;
        assert_eq!(store.schema_version()?, SCHEMA_VERSION);
        let trigger_sql: String = store.conn.query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'messages_fts_update'",
            [],
            |r| r.get(0),
        )?;
        assert!(trigger_sql.contains("AFTER UPDATE OF plain_text"));

        let conv = ConversationKey::channel_topic(ChannelId(1), "perf");
        let row = text_row(1, &conv, "alpha needle");
        store.upsert_messages(std::slice::from_ref(&row))?;
        let before = store.conn.total_changes();
        store.upsert_messages(std::slice::from_ref(&row))?;
        assert_eq!(
            store.conn.total_changes(),
            before,
            "unchanged upsert is skipped"
        );

        let before = store.conn.total_changes();
        store.update_message_flags(&[MessageId(1)], false, true, "starred")?;
        assert_eq!(
            store.conn.total_changes() - before,
            1,
            "flag update must not fire FTS delete+insert"
        );
        assert_eq!(store.search_fts("needle", 10)?, [MessageId(1)]);

        store.update_message_content(
            MessageId(1),
            "<p>beta target</p>",
            "beta target",
            Some(2),
            false,
        )?;
        assert!(store.search_fts("needle", 10)?.is_empty());
        assert_eq!(store.search_fts("target", 10)?, [MessageId(1)]);
        Ok(())
    }

    #[test]
    fn dm_previews_hold_the_newest_message_of_each_dm() -> Result<(), StoreError> {
        assert_eq!(SCHEMA_VERSION, 4, "previews need no migration");
        let (_dir, mut store) = open_temp()?;
        let pair = ConversationKey::direct_message([UserId(1), UserId(2)]);
        let group = ConversationKey::direct_message([UserId(1), UserId(2), UserId(3)]);
        let own = ConversationKey::direct_message([UserId(1)]);
        let topic = ConversationKey::channel_topic(ChannelId(9), "planning");
        let long = "word ".repeat(100);
        store.upsert_messages(&[
            text_row(12, &pair, "  newest\n\n of\tthe pair "),
            text_row(10, &pair, "older"),
            text_row(20, &group, &long),
            text_row(5, &own, "note to self"),
            text_row(99, &topic, "not a Direct Message"),
        ])?;
        // Nothing of `[1, 4]` is cached.
        save_dms(
            &mut store,
            vec![
                dm(&[1], 5),
                dm(&[1, 2], 12),
                dm(&[1, 2, 3], 20),
                dm(&[1, 4], 30),
            ],
        )?;
        let previews = store.load_dm_previews()?;
        let keys: Vec<_> = previews.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, [&group, &pair, &own]);
        assert_eq!(
            previews[1].1,
            DmPreview {
                message_id: MessageId(12),
                sender_id: UserId(2),
                sender_name: "Two".to_owned(),
                preview_text: "newest of the pair".to_owned(),
                timestamp: 12,
            }
        );
        assert_eq!(previews[0].1.preview_text, dm_preview_snippet(&long));
        assert_eq!(previews[0].1.preview_text.chars().count(), 161);
        assert!(previews[0].1.preview_text.ends_with('…'));
        Ok(())
    }

    #[test]
    fn dm_previews_of_some_read_only_those_and_nothing_newer() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let with = |id| ConversationKey::direct_message([UserId(1), UserId(id)]);
        let rows: Vec<_> = (0..300)
            .map(|n| text_row(10 + n, &with(2 + n % 100), &format!("message {n}")))
            .collect();
        store.upsert_messages(&rows)?;
        let shown = |dms: &[(ConversationKey, MessageId)]| -> Result<Vec<_>, StoreError> {
            let previews = store.load_dm_previews_of(dms)?;
            let shown = previews.into_iter();
            Ok(shown
                .map(|(key, p)| (key, p.message_id.0, p.preview_text))
                .collect())
        };
        let any = MessageId(u64::MAX);
        assert_eq!(
            shown(&[(with(4), any), (with(500), any), (with(2), MessageId(209))])?,
            [
                (with(4), 212, "message 202".to_owned()),
                // Message 210 was deleted on the server.
                (with(2), 110, "message 100".to_owned()),
            ]
        );
        assert!(shown(&[])?.is_empty());

        // The same as reading them all.
        let dms = (2..102).map(|id| dm(&[1, id], 208 + id)).collect();
        save_dms(&mut store, dms)?;
        let all = store.load_dm_previews()?;
        assert_eq!(all.len(), 100);
        let keys: Vec<_> = all.iter().map(|(key, _)| (key.clone(), any)).collect();
        assert_eq!(store.load_dm_previews_of(&keys)?, all);

        let plan: Vec<String> = store
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {DM_PREVIEW_SQL}"))?
            .query_map(params!["", 0], |r| r.get("detail"))?
            .collect::<Result<_, _>>()?;
        assert!(
            matches!(&plan[..], [step] if step.contains("SEARCH")
                && step.contains("messages_by_conversation (conversation=? AND id<?)")),
            "{plan:?}"
        );
        Ok(())
    }

    #[test]
    fn dm_previews_include_queued_dms_and_skip_unreadable_keys() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        assert!(store.load_dm_previews()?.is_empty());
        let conv = ConversationKey::direct_message([UserId(1), UserId(2)]);
        store.upsert_messages(&[text_row(3, &conv, "hi")])?;
        store.conn.execute(
            "INSERT INTO dm_conversations (user_ids, max_message_id) VALUES ('1,2', 50)",
            [],
        )?;
        store.upsert_dm_meta(&dm(&[1, 2], 3))?;
        let previews = store.load_dm_previews()?;
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].0, conv);
        assert_eq!(previews[0].1.message_id, MessageId(3));
        Ok(())
    }

    /// The single query joins every Direct Message to its newest message through the index.
    #[test]
    fn dm_previews_read_one_message_through_the_index() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::direct_message([UserId(1), UserId(2)]);
        let rows: Vec<_> = (1..=40).map(|id| text_row(id, &conv, "hi")).collect();
        store.upsert_messages(&rows)?;
        let plan: Vec<String> = store
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {DM_PREVIEWS_SQL}"))?
            .query_map([], |r| r.get("detail"))?
            .collect::<Result<_, _>>()?;
        assert!(
            plan.iter()
                .any(|step| step.contains("SEARCH") && step.contains("messages_by_conversation")),
            "{plan:?}"
        );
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
    fn messages_load_by_id_across_conversations() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let topic = ConversationKey::channel_topic(ChannelId(9), "release");
        let dm = ConversationKey::direct_message([UserId(2), UserId(3)]);
        let rows = [stored(&topic, 4), stored(&dm, 10), stored(&topic, 11)];
        store.upsert_messages(&rows)?;
        let mut found = store.load_messages_by_id(&[MessageId(10), MessageId(7), MessageId(4)])?;
        found.sort_by_key(|m| m.id);
        assert_eq!(found, rows[..2]);
        assert!(store.load_messages_by_id(&[])?.is_empty());
        Ok(())
    }

    #[test]
    fn a_read_only_snapshot_matches_and_never_creates_a_database() -> Result<(), StoreError> {
        let (dir, mut store) = open_temp()?;
        let mut snapshot = store.load_sidebar_snapshot()?;
        snapshot.realm_name = "Zune".to_owned();
        store.save_sidebar_snapshot(&snapshot)?;
        let path = store.path().to_path_buf();
        assert_eq!(
            AccountStore::load_sidebar_snapshot_read_only(&path)?,
            snapshot,
            "while Piluz runs"
        );
        drop(store);
        assert_eq!(
            AccountStore::load_sidebar_snapshot_read_only(&path)?,
            snapshot,
            "after Piluz quit"
        );
        let missing = dir.path().join("missing.sqlite3");
        assert!(AccountStore::load_sidebar_snapshot_read_only(&missing).is_err());
        assert!(!missing.exists());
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
            avatar_url: None,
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
            description: String::new(),
            invite_only: false,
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
                    avatar_url: None,
                },
                UserSummary {
                    id: UserId(9),
                    full_name: "Robo Hidden".to_owned(),
                    is_bot: true,
                    is_active: false,
                    avatar_url: None,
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

    /// Every indexed message ID, straight from the FTS5 table. `search_fts` joins `messages`,
    /// which would hide leftovers.
    fn indexed(store: &AccountStore) -> Result<Vec<i64>, StoreError> {
        store.conn.execute(
            "INSERT INTO messages_fts (messages_fts, rank) VALUES ('integrity-check', 1)",
            [],
        )?;
        let mut stmt = store.conn.prepare(
            "SELECT rowid FROM messages_fts WHERE messages_fts MATCH 'needle' ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    #[test]
    fn pruning_keeps_the_newest_messages_and_one_conversation() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let open = ConversationKey::channel_topic(ChannelId(1), "open");
        let other = ConversationKey::channel_topic(ChannelId(1), "other");
        let dm = ConversationKey::direct_message([UserId(1), UserId(2)]);
        // The open Conversation has the two oldest messages and one of the newest.
        let rows: Vec<_> = (1..=12)
            .map(|id| match id {
                1 | 2 | 11 => stored(&open, id),
                3 | 9 => stored(&dm, id),
                _ => stored(&other, id),
            })
            .collect();
        store.upsert_messages(&rows)?;

        assert_eq!(store.prune_old_messages(5, Some(&open))?, 5);
        assert_eq!(ids(&store, &open)?, [1, 2, 11]);
        assert_eq!(ids(&store, &other)?, [8, 10, 12]);
        assert_eq!(ids(&store, &dm)?, [9]);
        assert_eq!(indexed(&store)?, [1, 2, 8, 9, 10, 11, 12]);

        // Seven are left because two of them are kept. Asking again changes nothing.
        assert_eq!(store.prune_old_messages(5, Some(&open))?, 0);
        assert_eq!(store.stats()?.message_count, 7);

        assert_eq!(store.prune_old_messages(5, None)?, 2);
        assert_eq!(indexed(&store)?, [8, 9, 10, 11, 12]);
        assert_eq!(store.prune_old_messages(0, None)?, 5);
        assert!(indexed(&store)?.is_empty());
        Ok(())
    }

    #[test]
    fn pruning_does_nothing_up_to_the_limit() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        assert_eq!(store.prune_old_messages(0, None)?, 0);
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        store.upsert_messages(&(1..=4).map(|id| stored(&conv, id)).collect::<Vec<_>>())?;
        for max in [4, 5, DEFAULT_MAX_CACHED_MESSAGES, usize::MAX] {
            assert_eq!(store.prune_old_messages(max, None)?, 0, "{max}");
        }
        assert_eq!(indexed(&store)?, [1, 2, 3, 4]);

        // Neither opening the database nor adding messages prunes.
        let path = store.path().to_path_buf();
        drop(store);
        let mut store = AccountStore::open(path)?;
        store.upsert_messages(&[stored(&conv, 5)])?;
        assert_eq!(store.stats()?.message_count, 5);
        Ok(())
    }

    #[test]
    fn found_oldest_is_saved_and_taken_back() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(1), "a \"quoted\" topic");
        let other = ConversationKey::direct_message([UserId(1), UserId(2)]);
        store.upsert_messages(&[stored(&conv, 1), stored(&conv, 2), stored(&other, 3)])?;
        assert!(!store.conversation_found_oldest(&conv)?);
        store.set_conversation_found_oldest(&conv, None)?;
        store.set_conversation_found_oldest(&conv, Some(MessageId(2)))?;
        store.set_conversation_found_oldest(&conv, Some(MessageId(1)))?;
        assert!(store.conversation_found_oldest(&conv)?);
        assert!(!store.conversation_found_oldest(&other)?);

        let path = store.path().to_path_buf();
        drop(store);
        let store = AccountStore::open(path)?;
        assert!(store.conversation_found_oldest(&conv)?);
        let rows = |store: &AccountStore| -> Result<i64, StoreError> {
            let count = "SELECT COUNT(*) FROM sync_state WHERE key LIKE 'oldest:%'";
            Ok(store.conn.query_row(count, [], |r| r.get(0))?)
        };
        assert_eq!(rows(&store)?, 1);
        let value = store.sync_value(&oldest_key(&encode_key(&conv)?))?;
        assert_eq!(value.as_deref(), Some("1"), "the message ID in decimal");
        store.set_conversation_found_oldest(&conv, None)?;
        assert!(!store.conversation_found_oldest(&conv)?);
        assert_eq!(rows(&store)?, 0, "the row is deleted");
        assert_eq!(SCHEMA_VERSION, 4, "version 4 has the table already");
        Ok(())
    }

    /// Three Conversations with [`AccountStore::conversation_found_oldest`] set: `old` has the
    /// messages 1 to 10, `split` 11 to 20, and `new` 21 to 30.
    fn with_found_oldest()
    -> Result<(tempfile::TempDir, AccountStore, [ConversationKey; 3]), StoreError> {
        let (dir, mut store) = open_temp()?;
        let convs =
            ["old", "split", "new"].map(|t| ConversationKey::channel_topic(ChannelId(1), t));
        let rows: Vec<_> = (1..=30)
            .map(|id| stored(&convs[(id as usize - 1) / 10], id))
            .collect();
        store.upsert_messages(&rows)?;
        for (conv, first) in convs.iter().zip([1, 11, 21]) {
            store.set_conversation_found_oldest(conv, Some(MessageId(first)))?;
        }
        store.set_sync_value("active_conversation", "kept")?;
        Ok((dir, store, convs))
    }

    fn found_oldest(
        store: &AccountStore,
        convs: &[ConversationKey],
    ) -> Result<Vec<bool>, StoreError> {
        convs
            .iter()
            .map(|c| store.conversation_found_oldest(c))
            .collect()
    }

    /// The first messages saved in `sync_state`, in order.
    fn saved_first_messages(store: &AccountStore) -> Result<Vec<String>, StoreError> {
        let mut stmt = store.conn.prepare(
            "SELECT value FROM sync_state WHERE key LIKE 'oldest:%' ORDER BY CAST(value AS INTEGER)",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    #[test]
    fn pruning_takes_back_found_oldest_where_it_deletes() -> Result<(), StoreError> {
        let (_dir, mut store, convs) = with_found_oldest()?;
        assert_eq!(store.prune_old_messages(30, None)?, 0);
        assert_eq!(found_oldest(&store, &convs)?, [true, true, true]);
        // `old` is over the limit and kept, and `split` loses half of its messages.
        assert_eq!(store.prune_old_messages(15, Some(&convs[0]))?, 5);
        assert_eq!(found_oldest(&store, &convs)?, [true, false, true]);
        assert_eq!(saved_first_messages(&store)?, ["1", "21"]);
        assert_eq!(store.prune_old_messages(15, None)?, 10);
        assert_eq!(found_oldest(&store, &convs)?, [false, false, true]);
        assert_eq!(saved_first_messages(&store)?, ["21"]);
        assert_eq!(
            store.sync_value("active_conversation")?.as_deref(),
            Some("kept")
        );
        Ok(())
    }

    #[test]
    fn a_queued_prune_takes_back_found_oldest_where_it_deletes() -> Result<(), StoreError> {
        let (_dir, store, convs) = with_found_oldest()?;
        store.queue_prune_old_messages(15, Some(&convs[0]))?;
        wait_for_count(&store, 25)?;
        // The rows and the flag go in one transaction, so there is nothing more to wait for.
        assert_eq!(found_oldest(&store, &convs)?, [true, false, true]);
        assert_eq!(saved_first_messages(&store)?, ["1", "21"]);
        store.queue_prune_old_messages(15, None)?;
        wait_for_count(&store, 15)?;
        assert_eq!(found_oldest(&store, &convs)?, [false, false, true]);
        assert_eq!(saved_first_messages(&store)?, ["21"]);
        assert_eq!(
            store.sync_value("active_conversation")?.as_deref(),
            Some("kept")
        );
        Ok(())
    }

    #[test]
    fn moving_in_a_message_that_is_not_cached_takes_back_found_oldest() -> Result<(), StoreError> {
        let (_dir, mut store, convs) = with_found_oldest()?;
        store.move_messages(&[MessageId(2), MessageId(3)], &convs[1])?;
        assert_eq!(found_oldest(&store, &convs)?, [true, true, true]);
        store.move_messages(&[MessageId(4), MessageId(99)], &convs[1])?;
        assert_eq!(found_oldest(&store, &convs)?, [true, false, true]);
        Ok(())
    }

    #[test]
    fn found_oldest_needs_the_first_message_in_the_cache() -> Result<(), StoreError> {
        let conv = ConversationKey::channel_topic(ChannelId(1), "t");
        let other = ConversationKey::channel_topic(ChannelId(1), "other");
        let first = Some(MessageId(1));
        let page: Vec<_> = (1..=10).map(|id| stored(&conv, id)).collect();

        // A prune between storing the page and saving what it said.
        let (_dir, mut store) = open_temp()?;
        store.upsert_messages(&page)?;
        assert_eq!(store.prune_old_messages(5, None)?, 5);
        store.set_conversation_found_oldest(&conv, first)?;
        assert_eq!(ids(&store, &conv)?, [6, 7, 8, 9, 10]);
        assert!(!store.conversation_found_oldest(&conv)?);

        // A release that deletes messages and leaves the row.
        let (_dir, mut store) = open_temp()?;
        store.upsert_messages(&page)?;
        store.set_conversation_found_oldest(&conv, first)?;
        assert!(store.conversation_found_oldest(&conv)?);
        store
            .conn
            .execute("DELETE FROM messages WHERE id <= 5", [])?;
        let value = store.sync_value(&oldest_key(&encode_key(&conv)?))?;
        assert_eq!(value.as_deref(), Some("1"));
        assert!(!store.conversation_found_oldest(&conv)?);

        // The page was not stored. The same ID in another Conversation does not count.
        let (_dir, mut store) = open_temp()?;
        store.set_conversation_found_oldest(&conv, first)?;
        assert!(!store.conversation_found_oldest(&conv)?);
        store.upsert_messages(&[stored(&other, 1), stored(&conv, 2)])?;
        assert!(!store.conversation_found_oldest(&conv)?);
        store.move_messages(&[MessageId(1)], &conv)?;
        assert!(store.conversation_found_oldest(&conv)?);

        // Not an ID.
        store.set_sync_value(&oldest_key(&encode_key(&conv)?), "yes")?;
        assert!(!store.conversation_found_oldest(&conv)?);
        Ok(())
    }

    /// Waits until the cache holds `count` messages, for a prune on the writer thread.
    fn wait_for_count(store: &AccountStore, count: u64) -> Result<(), StoreError> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let now = store.stats()?.message_count;
            if now == count {
                return Ok(());
            }
            assert!(Instant::now() < deadline, "{now} messages, not {count}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_queued_prune_deletes_in_batches_and_keeps_one_conversation() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let open = ConversationKey::channel_topic(ChannelId(1), "open");
        let other = ConversationKey::channel_topic(ChannelId(1), "other");
        // The open Conversation has the ten oldest messages.
        let rows: Vec<_> = (1..=2_510)
            .map(|id| stored(if id <= 10 { &open } else { &other }, id))
            .collect();
        store.upsert_messages(&rows)?;

        store.queue_prune_old_messages(500, Some(&open))?;
        // Other writes get their turn while it runs.
        let mut sizes = BTreeSet::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !sizes.contains(&510) {
            assert!(Instant::now() < deadline, "{sizes:?}");
            sizes.insert(store.stats()?.message_count);
            store.set_sync_value("k", "v")?;
        }
        assert!(sizes.iter().any(|n| (511..2_510).contains(n)), "{sizes:?}");
        assert_eq!(ids(&store, &open)?, (1..=10).collect::<Vec<_>>());
        let left = [(1..=10), (2_011..=2_510)].into_iter().flatten();
        assert_eq!(indexed(&store)?, left.collect::<Vec<i64>>());

        // Nothing is left to do, and the next prune works too.
        store.queue_prune_old_messages(500, Some(&open))?;
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(store.stats()?.message_count, 510);
        store.queue_prune_old_messages(500, None)?;
        wait_for_count(&store, 500)?;
        assert_eq!(indexed(&store)?, (2_011..=2_510).collect::<Vec<_>>());
        store.queue_prune_old_messages(usize::MAX, None)?;
        store.queue_prune_old_messages(0, None)?;
        wait_for_count(&store, 0)
    }

    #[test]
    fn dropping_or_flushing_the_store_gives_up_a_queued_prune() -> Result<(), StoreError> {
        const ROWS: u64 = 20_000;
        for flush in [false, true] {
            let (_dir, mut store) = open_temp()?;
            let conv = ConversationKey::channel_topic(ChannelId(1), "t");
            let rows: Vec<_> = (1..=ROWS).map(|id| stored(&conv, id)).collect();
            store.upsert_messages(&rows)?;
            let key = DraftKey::Conversation(conv);
            store.queue_prune_old_messages(0, None)?;
            store.save_draft_debounced(&key, &DraftText("kept".to_owned()))?;
            while store.stats()?.message_count == ROWS {
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut waited = Duration::ZERO;
            if flush {
                let started = Instant::now();
                store.flush_drafts()?;
                waited += started.elapsed();
                let left = store.stats()?.message_count;
                std::thread::sleep(Duration::from_millis(200));
                assert_eq!(store.stats()?.message_count, left);
            }
            let path = store.path().to_path_buf();
            let started = Instant::now();
            drop(store);
            waited += started.elapsed();
            assert!(
                waited < Duration::from_secs(5),
                "flush {flush}: waited {waited:?}"
            );

            let store = AccountStore::open(path)?;
            // Whole batches are gone, and most of the messages are still there.
            let left = store.stats()?.message_count;
            assert!(left % 1_000 == 0 && left > 0 && left < ROWS, "{left}");
            assert_eq!(indexed(&store)?.len() as u64, left);
            assert_eq!(store.load_drafts()?.len(), 1);
        }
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

    #[test]
    fn reconcile_range_deletes_only_inside_the_page() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        let b = ConversationKey::channel_topic(ChannelId(1), "b");
        let rows: Vec<StoredMessage> = (1..=9)
            .map(|id| stored(&a, id))
            .chain([stored(&b, 40)])
            .collect();
        store.upsert_messages(&rows)?;
        let m = |ids: &[u64]| ids.iter().map(|id| MessageId(*id)).collect::<Vec<_>>();

        // A page before message 7 holds 3 and 5, and 6 arrived during the fetch. 4 is gone, 1 and
        // 2 are older than the page, and the anchor and everything newer stay.
        let deleted = store.reconcile_conversation_range(
            &a,
            &m(&[3, 5]),
            Some(MessageId(3)),
            Some(MessageId(7)),
            false,
            &m(&[6]),
        )?;
        assert_eq!(deleted, 1);
        assert_eq!(ids(&store, &a)?, [1, 2, 3, 5, 6, 7, 8, 9]);

        // The page before 5 reached the oldest message, so the range has no lower end.
        let deleted = store.reconcile_conversation_range(
            &a,
            &m(&[2]),
            None,
            Some(MessageId(5)),
            true,
            &[],
        )?;
        assert_eq!(deleted, 2);
        assert_eq!(ids(&store, &a)?, [2, 5, 6, 7, 8, 9]);

        // Without `before_id` the range runs to the newest message.
        let deleted = store.reconcile_conversation_range(
            &a,
            &m(&[8]),
            Some(MessageId(8)),
            None,
            false,
            &[],
        )?;
        assert_eq!(deleted, 1);
        assert_eq!(ids(&store, &a)?, [2, 5, 6, 7, 8]);

        // Empty ranges.
        for (min, before) in [(6, 6), (7, 3), (0, 0), (u64::MAX, u64::MAX)] {
            let (min, before) = (Some(MessageId(min)), Some(MessageId(before)));
            assert_eq!(
                store.reconcile_conversation_range(&a, &[], min, before, false, &[])?,
                0
            );
        }
        assert_eq!(ids(&store, &a)?, [2, 5, 6, 7, 8]);
        assert_eq!(ids(&store, &b)?, [40]);
        // Deleted rows leave the search index too.
        assert_eq!(store.search_fts("needle", 50)?.len(), 6);
        Ok(())
    }

    #[test]
    fn an_empty_page_deletes_only_when_it_reached_the_oldest_message() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let a = ConversationKey::channel_topic(ChannelId(1), "a");
        let b = ConversationKey::channel_topic(ChannelId(1), "b");
        let mut rows: Vec<StoredMessage> = (1..=6).map(|id| stored(&a, id)).collect();
        rows.push(stored(&b, 40));
        store.upsert_messages(&rows)?;
        let before = Some(MessageId(5));
        let live = [MessageId(3)];

        // Nothing is known about the older messages.
        for before in [before, None] {
            let deleted =
                store.reconcile_conversation_range(&a, &[], None, before, false, &live)?;
            assert_eq!(deleted, 0);
        }
        assert_eq!(ids(&store, &a)?, [1, 2, 3, 4, 5, 6]);

        // The server has no message before 5.
        let deleted = store.reconcile_conversation_range(&a, &[], None, before, true, &live)?;
        assert_eq!(deleted, 3);
        assert_eq!(ids(&store, &a)?, [3, 5, 6]);
        assert_eq!(ids(&store, &b)?, [40]);
        Ok(())
    }

    fn sidebar(realm_name: &str, users: &[u64]) -> SidebarSnapshot {
        SidebarSnapshot {
            realm_name: realm_name.to_owned(),
            user_id: Some(UserId(1)),
            feature_level: 400,
            users: users.iter().map(|id| user(*id, "User", true)).collect(),
            channels: vec![channel(1, "general")],
            topics: vec![(ChannelId(1), vec![topic("one", 10)])],
            user_topics: vec![(ChannelId(1), "one".to_owned(), VisibilityPolicy::Muted)],
            dm_conversations: vec![dm(&[1, 2], 5)],
            custom_emoji: vec![emoji("1", "party", false)],
        }
    }

    fn user(id: u64, full_name: &str, is_active: bool) -> UserSummary {
        UserSummary {
            id: UserId(id),
            full_name: full_name.to_owned(),
            is_bot: false,
            is_active,
            avatar_url: None,
        }
    }

    fn channel(id: u64, name: &str) -> ChannelSummary {
        ChannelSummary {
            id: ChannelId(id),
            name: name.to_owned(),
            subscribed: true,
            muted: false,
            pinned: false,
            color: None,
            description: String::new(),
            invite_only: false,
        }
    }

    fn topic(name: &str, max: u64) -> TopicSummary {
        TopicSummary {
            name: name.to_owned(),
            max_message_id: MessageId(max),
        }
    }

    fn dm(user_ids: &[u64], max: u64) -> CachedDmConversation {
        CachedDmConversation {
            user_ids: user_ids.iter().map(|id| UserId(*id)).collect(),
            max_message_id: MessageId(max),
        }
    }

    fn emoji(id: &str, name: &str, deactivated: bool) -> CustomEmoji {
        CustomEmoji {
            id: id.to_owned(),
            name: name.to_owned(),
            source_url: format!("/emoji/{id}.png"),
            deactivated,
        }
    }

    #[test]
    fn single_row_writes_change_only_their_row() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        store.save_sidebar_snapshot(&sidebar("Realm", &[1, 2]))?;

        store.upsert_user(&user(2, "Renamed", false))?;
        store.upsert_user(&user(3, "New", true))?;
        store.remove_user(UserId(1))?;
        store.upsert_channel(&channel(1, "renamed"))?;
        store.upsert_channel(&channel(2, "gone"))?;
        store.upsert_topic_meta(ChannelId(1), &topic("one", 12))?;
        store.upsert_topic_meta(ChannelId(1), &topic("two", 11))?;
        store.upsert_topic_meta(ChannelId(2), &topic("gone", 9))?;
        store.remove_channel(ChannelId(2))?;
        // The same Conversation in another order, and a new one.
        store.upsert_dm_meta(&dm(&[2, 1], 20))?;
        store.upsert_dm_meta(&dm(&[3], 6))?;
        store.upsert_user_topic_policy(ChannelId(1), "one", VisibilityPolicy::None)?;
        store.upsert_user_topic_policy(ChannelId(1), "two", VisibilityPolicy::Followed)?;
        store.upsert_custom_emoji(&emoji("1", "party", true))?;
        store.upsert_custom_emoji(&emoji("2", "wave", false))?;

        let expected = SidebarSnapshot {
            users: vec![user(2, "Renamed", false), user(3, "New", true)],
            channels: vec![channel(1, "renamed")],
            topics: vec![(ChannelId(1), vec![topic("one", 12), topic("two", 11)])],
            user_topics: vec![(ChannelId(1), "two".to_owned(), VisibilityPolicy::Followed)],
            dm_conversations: vec![dm(&[1, 2], 20), dm(&[3], 6)],
            custom_emoji: vec![emoji("1", "party", true), emoji("2", "wave", false)],
            ..sidebar("Realm", &[])
        };
        assert_eq!(store.load_sidebar_snapshot()?, expected);
        Ok(())
    }

    /// The cached sidebar as another connection sees it, without flushing `store`.
    fn committed_users(store: &AccountStore) -> Result<Vec<i64>, StoreError> {
        Ok(store
            .conn
            .prepare("SELECT id FROM users ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }

    #[test]
    fn async_snapshots_coalesce_and_flush() -> Result<(), StoreError> {
        let (_dir, store) = open_temp()?;
        for id in 1..=50 {
            store.save_snapshot_async(sidebar("Realm", &[id]))?;
        }
        store.flush_drafts()?;
        assert_eq!(committed_users(&store)?, [50]);
        assert!(!store.sidebar_queued.get());

        // Written without a flush once the debounce time has passed.
        store.save_snapshot_async(sidebar("Realm", &[7]))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while committed_users(&store)? != [7] {
            assert!(std::time::Instant::now() < deadline, "never written");
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    #[test]
    fn sidebar_writes_apply_in_call_order() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        // A row changed after a queued snapshot survives it.
        store.save_snapshot_async(sidebar("Realm", &[1]))?;
        store.upsert_user(&user(2, "Later", true))?;
        assert_eq!(store.load_sidebar_snapshot()?.users.len(), 2);
        // A queued snapshot does not overwrite a direct save that came after it.
        store.save_snapshot_async(sidebar("Old", &[3]))?;
        store.save_sidebar_snapshot(&sidebar("New", &[4]))?;
        store.flush_drafts()?;
        assert_eq!(store.load_sidebar_snapshot()?, sidebar("New", &[4]));
        Ok(())
    }

    #[test]
    fn a_failed_queued_snapshot_never_replaces_a_newer_direct_save() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        // The queued write fails while the table is missing, and stays queued after a flush.
        store
            .conn
            .execute_batch("ALTER TABLE users RENAME TO hidden;")?;
        store.save_snapshot_async(sidebar("Old", &[1]))?;
        assert!(matches!(store.flush_drafts(), Err(StoreError::Sqlite(_))));
        assert!(store.sidebar_queued.get());
        store
            .conn
            .execute_batch("ALTER TABLE hidden RENAME TO users;")?;

        store.save_sidebar_snapshot(&sidebar("New", &[2]))?;
        store.flush_drafts()?;
        assert!(!store.sidebar_queued.get());
        assert_eq!(store.load_sidebar_snapshot()?, sidebar("New", &[2]));
        Ok(())
    }

    #[test]
    fn a_flush_reports_a_failure_in_either_queue() -> Result<(), StoreError> {
        let (_dir, store) = open_temp()?;
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t"));
        let failed = |result: Result<(), StoreError>| matches!(result, Err(StoreError::Sqlite(_)));

        // Drafts cannot be written. The sidebar still is.
        store
            .conn
            .execute_batch("ALTER TABLE drafts RENAME TO hidden;")?;
        store.save_draft_debounced(&key, &DraftText("unsent".to_owned()))?;
        store.upsert_user(&user(1, "User", true))?;
        assert!(failed(store.flush_drafts()));
        assert!(!store.sidebar_queued.get());
        assert_eq!(committed_users(&store)?, [1]);
        assert!(failed(store.load_drafts().map(drop)));
        store
            .conn
            .execute_batch("ALTER TABLE hidden RENAME TO drafts;")?;
        assert_eq!(store.load_drafts()?.len(), 1);

        // The other way round. The read fails too, so it cannot pass off old rows as current.
        store
            .conn
            .execute_batch("ALTER TABLE custom_emoji RENAME TO hidden;")?;
        store.upsert_custom_emoji(&emoji("1", "party", false))?;
        store.save_draft_debounced(&key, &DraftText("newer".to_owned()))?;
        assert!(failed(store.flush_drafts()));
        assert!(store.sidebar_queued.get());
        assert!(failed(store.load_sidebar_snapshot().map(drop)));
        let text: String = store
            .conn
            .query_row("SELECT text FROM drafts", [], |r| r.get(0))?;
        assert_eq!(text, "newer");
        store
            .conn
            .execute_batch("ALTER TABLE hidden RENAME TO custom_emoji;")?;
        assert_eq!(store.load_sidebar_snapshot()?.custom_emoji.len(), 1);
        store.flush_drafts()
    }

    #[test]
    fn dropping_the_store_commits_queued_writes() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a1.sqlite3");
        let key = DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(1), "t"));
        let store = AccountStore::open(&path)?;
        store.save_draft_debounced(&key, &DraftText("unsent".to_owned()))?;
        store.save_snapshot_async(sidebar("Realm", &[1]))?;
        store.upsert_user(&user(2, "Later", true))?;
        drop(store);

        let store = AccountStore::open(&path)?;
        assert_eq!(committed_users(&store)?, [1, 2]);
        assert_eq!(store.load_drafts()?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_newer_schema_is_refused_and_left_alone() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("future.sqlite3");
        let conn = Connection::open(&path)?;
        conn.execute_batch("CREATE TABLE from_the_future (id INTEGER);")?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)?;
        drop(conn);
        let before = std::fs::read(&path)?;

        assert!(matches!(
            AccountStore::open(&path),
            Err(StoreError::UnsupportedSchema { found, supported })
                if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ));
        assert!(std::fs::read(&path)? == before, "the file changed");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn database_files_and_directories_are_owner_only() -> Result<(), StoreError> {
        use std::fs::{Permissions, metadata, set_permissions};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().join("piluz");
        let accounts = data_dir.join("accounts");
        let db = accounts.join("a1.sqlite3");
        let side = |suffix: &str| accounts.join(format!("a1.sqlite3{suffix}"));
        let expect_private = || -> std::io::Result<()> {
            for (path, private) in [
                (&data_dir, 0o700),
                (&accounts, 0o700),
                (&db, 0o600),
                (&side("-wal"), 0o600),
                (&side("-shm"), 0o600),
            ] {
                let mode = metadata(path)?.permissions().mode() & 0o777;
                assert_eq!(mode, private, "{path:?} is {mode:o}");
            }
            Ok(())
        };

        let store = AccountStore::open(&db)?;
        store.set_sync_value("k", "v")?;
        expect_private()?;

        // Loosen everything as an older version left it. The first store is still open, so the
        // `-wal` and `-shm` files are there to be tightened.
        for path in [&data_dir, &accounts] {
            set_permissions(path, Permissions::from_mode(0o755))?;
        }
        for path in [&db, &side("-wal"), &side("-shm")] {
            set_permissions(path, Permissions::from_mode(0o644))?;
        }
        let second = AccountStore::open(&db)?;
        expect_private()?;
        assert_eq!(second.sync_value("k")?.as_deref(), Some("v"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_database_behind_a_dangling_link_is_owner_only() -> Result<(), StoreError> {
        use std::fs::metadata;
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("target.sqlite3");
        let link = dir.path().join("a1.sqlite3");
        symlink(&target, &link)?;
        let store = AccountStore::open(&link)?;
        store.set_sync_value("k", "v")?;
        for name in ["target.sqlite3", "target.sqlite3-wal", "target.sqlite3-shm"] {
            let mode = metadata(dir.path().join(name))?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{name} is {mode:o}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_data_directory_is_tightened_only_with_piluz_files() -> Result<(), StoreError> {
        use std::fs::{Permissions, metadata, set_permissions};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let accounts = dir.path().join("accounts");
        let mode = |path: &Path| -> std::io::Result<u32> {
            Ok(metadata(path)?.permissions().mode() & 0o777)
        };
        set_permissions(dir.path(), Permissions::from_mode(0o770))?;
        AccountStore::open(accounts.join("a1.sqlite3"))?;
        assert_eq!((mode(dir.path())?, mode(&accounts)?), (0o770, 0o700));
        // Now it holds `accounts/`.
        AccountStore::open(accounts.join("a1.sqlite3"))?;
        assert_eq!(mode(dir.path())?, 0o700);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_outside_the_layout_keeps_its_mode() -> Result<(), StoreError> {
        use std::fs::{Permissions, metadata, set_permissions};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        set_permissions(dir.path(), Permissions::from_mode(0o755))?;
        AccountStore::open(dir.path().join("a1.sqlite3"))?;
        let mode = metadata(dir.path())?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        Ok(())
    }

    #[test]
    fn user_topic_policy_updates_and_deletes_match_topic_case_insensitively()
    -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let mut snap = store.load_sidebar_snapshot()?;
        snap.user_topics
            .push((ChannelId(1), "release".to_owned(), VisibilityPolicy::Muted));
        store.save_sidebar_snapshot(&snap)?;

        store.upsert_user_topic_policy(ChannelId(1), "Release", VisibilityPolicy::Followed)?;
        store.flush_drafts()?;
        let after_update = store.load_sidebar_snapshot()?;
        assert_eq!(
            after_update.user_topics.len(),
            1,
            "{:?}",
            after_update.user_topics
        );
        assert_eq!(after_update.user_topics[0].2, VisibilityPolicy::Followed);

        store.upsert_user_topic_policy(ChannelId(1), "RELEASE", VisibilityPolicy::None)?;
        store.flush_drafts()?;
        let after_delete = store.load_sidebar_snapshot()?;
        assert!(
            after_delete.user_topics.is_empty(),
            "{:?}",
            after_delete.user_topics
        );

        // Non-ASCII uppercase rows written by an older release or snapshot fold with Unicode.
        store.conn.execute(
            "INSERT INTO user_topics (channel_id, topic_name, visibility_policy) VALUES (?1, ?2, ?3)",
            params![2_i64, "Équipe", VisibilityPolicy::Muted.as_api()],
        )?;
        store.upsert_user_topic_policy(ChannelId(2), "équipe", VisibilityPolicy::Followed)?;
        store.flush_drafts()?;
        let unicode_update = store.load_sidebar_snapshot()?;
        assert_eq!(
            unicode_update.user_topics.len(),
            1,
            "{:?}",
            unicode_update.user_topics
        );
        assert_eq!(unicode_update.user_topics[0].1, "équipe");
        assert_eq!(unicode_update.user_topics[0].2, VisibilityPolicy::Followed);

        store.upsert_user_topic_policy(ChannelId(2), "ÉQUIPE", VisibilityPolicy::None)?;
        store.flush_drafts()?;
        let unicode_delete = store.load_sidebar_snapshot()?;
        assert!(
            unicode_delete.user_topics.is_empty(),
            "{:?}",
            unicode_delete.user_topics
        );
        Ok(())
    }

    #[test]
    fn dm_meta_deduplicates_user_ids_for_coalescing_and_preview_join() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let dm_conv = ConversationKey::direct_message([UserId(1), UserId(2)]);
        store.upsert_messages(&[text_row(10, &dm_conv, "hello dm")])?;
        store.upsert_dm_meta(&dm(&[2, 1, 2], 10))?;
        store.upsert_dm_meta(&dm(&[1, 2], 10))?;
        store.flush_drafts()?;
        let snap = store.load_sidebar_snapshot()?;
        assert_eq!(
            snap.dm_conversations.len(),
            1,
            "{:?}",
            snap.dm_conversations
        );
        assert_eq!(
            snap.dm_conversations[0].user_ids,
            vec![UserId(1), UserId(2)]
        );
        let previews = store.load_dm_previews()?;
        assert_eq!(previews.len(), 1, "{previews:?}");
        assert_eq!(previews[0].1.message_id, MessageId(10));
        Ok(())
    }

    #[test]
    fn queue_replace_channel_topics_replaces_one_channel_and_coalesces_ordering()
    -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let mut snap = store.load_sidebar_snapshot()?;
        snap.topics.push((
            ChannelId(1),
            vec![TopicSummary {
                name: "old".to_owned(),
                max_message_id: MessageId(1),
            }],
        ));
        snap.topics.push((
            ChannelId(2),
            vec![TopicSummary {
                name: "keep".to_owned(),
                max_message_id: MessageId(2),
            }],
        ));
        snap.users.push(UserSummary {
            id: UserId(1),
            full_name: "Ada".to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        });
        store.save_sidebar_snapshot(&snap)?;

        store.upsert_topic_meta(
            ChannelId(1),
            &TopicSummary {
                name: "stale".to_owned(),
                max_message_id: MessageId(3),
            },
        )?;
        store.queue_replace_channel_topics(
            ChannelId(1),
            vec![TopicSummary {
                name: "t1".to_owned(),
                max_message_id: MessageId(4),
            }],
        )?;
        store.upsert_topic_meta(
            ChannelId(1),
            &TopicSummary {
                name: "newer".to_owned(),
                max_message_id: MessageId(5),
            },
        )?;
        store.flush_drafts()?;
        let loaded = store.load_sidebar_snapshot()?;
        let ch1: Vec<&str> = loaded
            .topics
            .iter()
            .find(|(c, _)| *c == ChannelId(1))
            .map(|(_, v)| v.iter().map(|t| t.name.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(ch1, ["newer", "t1"]);
        assert_eq!(
            loaded
                .topics
                .iter()
                .find(|(c, _)| *c == ChannelId(2))
                .map(|(_, v)| v.len()),
            Some(1)
        );
        assert_eq!(loaded.users.len(), 1);

        store.queue_replace_channel_topics(
            ChannelId(1),
            vec![TopicSummary {
                name: "t2".to_owned(),
                max_message_id: MessageId(6),
            }],
        )?;
        store.remove_channel(ChannelId(1))?;
        store.flush_drafts()?;
        let after_remove = store.load_sidebar_snapshot()?;
        assert!(after_remove.topics.iter().all(|(c, _)| *c != ChannelId(1)));
        Ok(())
    }

    #[test]
    fn fts5_stays_consistent_across_upsert_delete_reconcile_and_skips_unchanged_text()
    -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(3), "fts");
        let mut m1 = text_row(1, &conv, "alpha unique");
        let m2 = text_row(2, &conv, "beta unique");
        let m3 = text_row(3, &conv, "gamma unique");
        let m4 = text_row(4, &conv, "delta unique");
        store.upsert_messages(&[m1.clone(), m2, m3, m4])?;

        let before = store.conn.total_changes();
        m1.flags = vec!["starred".to_owned()];
        store.upsert_messages(&[m1.clone()])?;
        assert_eq!(store.conn.total_changes() - before, 1);

        m1.plain_text = "alpha rewritten".to_owned();
        store.upsert_messages(&[m1])?;
        assert!(store.search_fts("unique alpha", 10)?.is_empty());
        assert_eq!(store.search_fts("rewritten", 10)?, vec![MessageId(1)]);

        store.delete_messages(&[MessageId(2)])?;
        assert!(store.search_fts("beta", 10)?.is_empty());

        store.reconcile_conversation_messages(
            &conv,
            &[
                text_row(1, &conv, "alpha rewritten"),
                text_row(4, &conv, "delta unique"),
            ],
            true,
            true,
            &[],
        )?;
        assert!(store.search_fts("gamma", 10)?.is_empty());

        store.reconcile_conversation_range(
            &conv,
            &[],
            Some(MessageId(4)),
            Some(MessageId(5)),
            false,
            &[],
        )?;
        assert!(store.search_fts("delta", 10)?.is_empty());

        store.conn.execute(
            "INSERT INTO messages_fts(messages_fts) VALUES('integrity-check')",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn found_oldest_turns_false_after_delete_move_out_and_reconcile() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let other = ConversationKey::channel_topic(ChannelId(3), "other");
        let cases = [
            ConversationKey::channel_topic(ChannelId(3), "c1"),
            ConversationKey::channel_topic(ChannelId(3), "c2"),
            ConversationKey::channel_topic(ChannelId(3), "c3"),
            ConversationKey::channel_topic(ChannelId(3), "c4"),
        ];
        for (i, conv) in cases.iter().enumerate() {
            let base = (i as u64 + 1) * 100;
            store.upsert_messages(&[
                text_row(base + 10, conv, "first"),
                text_row(base + 20, conv, "second"),
            ])?;
            store.set_conversation_found_oldest(conv, Some(MessageId(base + 10)))?;
            assert!(store.conversation_found_oldest(conv)?);
        }
        store.delete_messages(&[MessageId(110)])?;
        store.move_messages(&[MessageId(210)], &other)?;
        store.reconcile_conversation_messages(
            &cases[2],
            &[text_row(320, &cases[2], "second")],
            true,
            true,
            &[],
        )?;
        store.reconcile_conversation_range(
            &cases[3],
            &[],
            None,
            Some(MessageId(415)),
            true,
            &[],
        )?;
        for conv in &cases {
            assert!(!store.conversation_found_oldest(conv)?, "{conv:?}");
        }
        Ok(())
    }

    #[test]
    fn replacing_queued_prune_updates_keep_conversation() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv_a = ConversationKey::channel_topic(ChannelId(3), "a");
        let conv_b = ConversationKey::channel_topic(ChannelId(3), "b");
        let mut batch = Vec::new();
        for i in 1..=6 {
            batch.push(text_row(i, &conv_a, "a"));
            batch.push(text_row(10 + i, &conv_b, "b"));
        }
        store.upsert_messages(&batch)?;
        store.queue_prune_old_messages(6, Some(&conv_a))?;
        store.queue_prune_old_messages(6, Some(&conv_b))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !store.load_recent_messages(&conv_a, 20)?.is_empty()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(store.load_recent_messages(&conv_a, 20)?.is_empty());
        assert_eq!(store.load_recent_messages(&conv_b, 20)?.len(), 6);
        Ok(())
    }

    #[test]
    fn load_drafts_and_sidebar_snapshot_cancel_queued_prune() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(3), "keep");
        let batch: Vec<_> = (1..=6).map(|i| text_row(i, &conv, "m")).collect();
        store.upsert_messages(&batch)?;
        store.queue_prune_old_messages(2, None)?;
        let _ = store.load_drafts()?;
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert_eq!(store.load_recent_messages(&conv, 10)?.len(), 6);

        store.upsert_user(&UserSummary {
            id: UserId(1),
            full_name: "Ada".to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        })?;
        store.queue_prune_old_messages(2, None)?;
        let _ = store.load_sidebar_snapshot()?;
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert_eq!(store.load_recent_messages(&conv, 10)?.len(), 6);

        // Positive control: an uncancelled prune runs on the writer thread.
        store.queue_prune_old_messages(2, None)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while store.load_recent_messages(&conv, 10)?.len() > 2
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(store.load_recent_messages(&conv, 10)?.len(), 2);
        Ok(())
    }

    #[test]
    fn read_paths_skip_corrupt_rows() -> Result<(), StoreError> {
        let (_dir, mut store) = open_temp()?;
        let conv = ConversationKey::channel_topic(ChannelId(3), "valid");
        store.upsert_messages(&[text_row(1, &conv, "needle")])?;
        store.save_draft_debounced(
            &DraftKey::Conversation(conv.clone()),
            &DraftText("ok".to_owned()),
        )?;
        store.flush_drafts()?;
        store.conn.execute_batch(
            "INSERT INTO drafts (key, text, updated_at) VALUES ('not-json', 'bad', 1);
             INSERT INTO messages (id, conversation, sender_id, sender_name, timestamp, content_html, plain_text, flags, last_edit_timestamp)
               VALUES (2, 'bad', 1, 'X', 2, '<p>needle</p>', 'needle', '[]', NULL);
             INSERT INTO user_topics (channel_id, topic_name, visibility_policy) VALUES (3, 'good', 1), (3, 'bad', 99);
             INSERT INTO dm_conversations (user_ids, max_message_id) VALUES ('[1,2]', 10), ('bad', 11);",
        )?;
        let drafts = store.load_drafts()?;
        assert_eq!(drafts.len(), 1);
        let hits = store.search_messages_fts("needle", 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, MessageId(1));
        let snap = store.load_sidebar_snapshot()?;
        assert_eq!(snap.user_topics.len(), 1);
        assert_eq!(snap.user_topics[0].1, "good");
        assert_eq!(snap.dm_conversations.len(), 1);
        assert_eq!(
            snap.dm_conversations[0].user_ids,
            vec![UserId(1), UserId(2)]
        );
        Ok(())
    }
}
