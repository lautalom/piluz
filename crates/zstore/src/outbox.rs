//! The saved outbox of one Account: messages submitted and not yet confirmed.
//!
//! It is a file of its own, `<account_id>.outbox.sqlite3`, so that the Account's database keeps its
//! schema version and an older Piluz can still open that after a rollback (ADR 0007). The older
//! version leaves this file alone, and the next newer one goes on from it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use zmodel::{MessageId, OutboxEntry, OutboxError, OutboxState};

use crate::store::{configure_with_cache, encode_key};
use crate::{StoreError, private};

/// Schema version of the outbox file, stored in `PRAGMA user_version`. A change has to leave the
/// file readable for the previous release, or go into a new file.
pub const OUTBOX_SCHEMA_VERSION: u32 = 1;

const OUTBOX_CACHE_SIZE_KIB: i64 = 128;

const SCHEMA: &str = "
CREATE TABLE outbox (
    local_id TEXT PRIMARY KEY NOT NULL,
    seq INTEGER NOT NULL,
    idempotency_key TEXT NOT NULL,
    draft_key TEXT NOT NULL,
    conversation TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    state TEXT NOT NULL,
    error TEXT,
    retryable INTEGER NOT NULL DEFAULT 0,
    sent_at INTEGER,
    keyed INTEGER NOT NULL DEFAULT 0,
    after_id INTEGER
) WITHOUT ROWID;
CREATE INDEX outbox_by_seq ON outbox (seq);
";

const UPSERT_SQL: &str = "
INSERT OR REPLACE INTO outbox (
    local_id, seq, idempotency_key, draft_key, conversation, body, created_at, state, error,
    retryable, sent_at, keyed, after_id
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)";

/// The outbox file of one Account, created with the first entry. Every write is on disk when the
/// call returns, also after a power failure: a message on its way that nobody remembers would be
/// sent twice.
pub struct OutboxStore {
    path: PathBuf,
    conn: Option<Connection>,
    /// The entries this process has read or written, by `local_id`. Not those it could not read.
    known: BTreeSet<String>,
}

impl OutboxStore {
    /// The outbox at `path`, which [`outbox_db_path`](crate::outbox_db_path) gives. Nothing is
    /// opened yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            conn: None,
            known: BTreeSet::new(),
        }
    }

    fn open(path: &Path) -> Result<Connection, StoreError> {
        if let Some(parent) = path.parent() {
            private::create_dir_all(parent)?;
        }
        private::prepare_database(path)?;
        let mut conn = Connection::open(path)?;
        private::restrict(path);
        let found: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found > OUTBOX_SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema {
                found,
                supported: OUTBOX_SCHEMA_VERSION,
            });
        }
        configure_with_cache(&mut conn, OUTBOX_CACHE_SIZE_KIB)?;
        conn.execute_batch("PRAGMA synchronous = FULL;")?;
        if found == 0 {
            let migrate = |conn: &mut Connection| -> rusqlite::Result<()> {
                let tx = conn.transaction()?;
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", OUTBOX_SCHEMA_VERSION)?;
                tx.commit()
            };
            migrate(&mut conn).map_err(|source| StoreError::Migration {
                version: OUTBOX_SCHEMA_VERSION,
                source: source.into(),
            })?;
        }
        Ok(conn)
    }

    /// The open file, or `None` if there is none and `create` is false.
    fn conn(&mut self, create: bool) -> Result<Option<&mut Connection>, StoreError> {
        if self.conn.is_none() && (create || self.path.is_file()) {
            self.conn = Some(Self::open(&self.path)?);
        }
        Ok(self.conn.as_mut())
    }

    /// Every entry, in the order they are sent. An entry that cannot be read is skipped and logged.
    pub fn load(&mut self) -> Result<Vec<OutboxEntry>, StoreError> {
        let Some(conn) = self.conn(false)? else {
            return Ok(Vec::new());
        };
        let mut stmt = conn.prepare_cached(
            "SELECT local_id, seq, idempotency_key, draft_key, conversation, body, created_at,
                    state, error, retryable, sent_at, keyed, after_id
             FROM outbox ORDER BY seq",
        )?;
        let rows = stmt.query_map([], |row| Ok(read_entry(row)))?;
        let mut entries = Vec::new();
        for row in rows {
            match row? {
                Ok(entry) => entries.push(entry),
                Err(_) => tracing::warn!("skipped an unreadable outbox entry"),
            }
        }
        drop(stmt);
        self.known = entries
            .iter()
            .map(|e: &OutboxEntry| e.local_id.clone())
            .collect();
        Ok(entries)
    }

    /// Adds `entry`, or replaces the one with its `local_id`.
    pub fn save(&mut self, entry: &OutboxEntry) -> Result<(), StoreError> {
        self.known.insert(entry.local_id.clone());
        match self.conn(true)? {
            Some(conn) => write_entry(conn, entry),
            None => Ok(()),
        }
    }

    pub fn delete(&mut self, local_id: &str) -> Result<(), StoreError> {
        if let Some(conn) = self.conn(false)? {
            conn.prepare_cached("DELETE FROM outbox WHERE local_id = ?1")?
                .execute(params![local_id])?;
        }
        Ok(())
    }

    /// Writes `entries` again and deletes every other entry this process knows of, which makes up
    /// for writes that failed, and folds the WAL into the file. An entry that could not be read
    /// stays.
    pub fn flush(&mut self, entries: &[OutboxEntry]) -> Result<(), StoreError> {
        let known = self.known.clone();
        let Some(conn) = self.conn(!entries.is_empty())? else {
            return Ok(());
        };
        let tx = conn.transaction()?;
        for local_id in &known {
            tx.execute("DELETE FROM outbox WHERE local_id = ?1", params![local_id])?;
        }
        for entry in entries {
            write_entry(&tx, entry)?;
        }
        tx.commit()?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}

/// Messages the server has are not saved: a new start loads them with the history.
fn write_entry(conn: &Connection, entry: &OutboxEntry) -> Result<(), StoreError> {
    let (state, error, retryable) = match &entry.state {
        OutboxState::Sent(_) => return Ok(()),
        OutboxState::Queued => ("queued", None, false),
        OutboxState::Sending { .. } | OutboxState::Unconfirmed => ("sending", None, false),
        OutboxState::Failed { error, retryable } => {
            ("failed", Some(encode_key(error)?), *retryable)
        }
    };
    conn.prepare_cached(UPSERT_SQL)?.execute(params![
        entry.local_id,
        i64::try_from(entry.seq).unwrap_or(i64::MAX),
        entry.idempotency_key,
        encode_key(&entry.draft_key)?,
        encode_key(&entry.conversation)?,
        entry.body,
        entry.created_at,
        state,
        error,
        retryable,
        entry.sent_at,
        entry.keyed,
        entry.after_id.and_then(|id| i64::try_from(id.0).ok()),
    ])?;
    Ok(())
}

fn read_entry(row: &rusqlite::Row<'_>) -> Result<OutboxEntry, StoreError> {
    let state: String = row.get(7)?;
    let error: Option<String> = row.get(8)?;
    let sent_at: Option<i64> = row.get(10)?;
    let state = match (state.as_str(), error) {
        ("failed", error) => OutboxState::Failed {
            error: match error {
                Some(json) => serde_json::from_str(&json)?,
                None => OutboxError::MaybeDelivered,
            },
            retryable: row.get(9)?,
        },
        ("queued", _) => OutboxState::Queued,
        // Any other state is one that a newer version may have added. What it says about the
        // message is not known here, so it is not sent without asking.
        _ => OutboxState::Unconfirmed,
    };
    let draft_key: String = row.get(3)?;
    let conversation: String = row.get(4)?;
    let after_id: Option<i64> = row.get(12)?;
    let created_at = row.get(6)?;
    let unconfirmed = state == OutboxState::Unconfirmed;
    Ok(OutboxEntry {
        local_id: row.get(0)?,
        seq: u64::try_from(row.get::<_, i64>(1)?).unwrap_or_default(),
        idempotency_key: row.get(2)?,
        draft_key: serde_json::from_str(&draft_key)?,
        conversation: serde_json::from_str(&conversation)?,
        body: row.get(5)?,
        created_at,
        state,
        sent_at: sent_at.or(unconfirmed.then_some(created_at)),
        keyed: row.get(11)?,
        after_id: after_id
            .and_then(|id| u64::try_from(id).ok())
            .map(MessageId),
        attempts: 0,
        retry_at_ms: None,
    })
}

#[cfg(test)]
mod tests {
    use zmodel::{AccountId, ChannelId, ConversationKey, DraftKey, UserId};

    use super::*;
    use crate::{AccountStore, SCHEMA_VERSION, account_db_path, outbox_db_path, remove_account_db};

    fn entry(seq: u64, state: OutboxState) -> OutboxEntry {
        OutboxEntry {
            seq,
            local_id: format!("local-{seq}"),
            idempotency_key: format!("key-{seq}"),
            draft_key: DraftKey::NewTopic {
                channel_id: ChannelId(3),
            },
            conversation: ConversationKey::channel_topic(ChannelId(3), "plans"),
            body: format!("text {seq}\n\u{1f44d}"),
            created_at: 1_800_000_000,
            state,
            sent_at: Some(1_800_000_001),
            keyed: true,
            after_id: Some(MessageId(77)),
            attempts: 0,
            retry_at_ms: None,
        }
    }

    fn failed(error: OutboxError, retryable: bool) -> OutboxState {
        OutboxState::Failed { error, retryable }
    }

    #[test]
    fn entries_come_back_in_order_with_everything_that_is_saved() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.outbox.sqlite3");
        let mut store = OutboxStore::new(&path);
        assert!(store.load()?.is_empty());
        store.delete("none")?;
        store.flush(&[])?;
        assert!(!path.exists(), "created with the first entry");

        let mut dm = entry(1, OutboxState::Queued);
        dm.conversation = ConversationKey::direct_message([UserId(1), UserId(2)]);
        dm.draft_key = DraftKey::Conversation(dm.conversation.clone());
        dm.sent_at = None;
        dm.keyed = false;
        dm.after_id = None;
        let refused = OutboxError::Refused("HTTP 400".to_owned());
        let entries = [
            dm,
            entry(2, failed(refused, false)),
            entry(3, failed(OutboxError::MaybeDelivered, true)),
            entry(4, OutboxState::Unconfirmed),
        ];
        for i in [2, 0, 3, 1] {
            store.save(&entries[i])?;
        }
        // No clean end: the file is read while the first connection is still open, as it is after
        // `kill -9`.
        assert_eq!(OutboxStore::new(&path).load()?, entries);

        // A request that was running may have arrived.
        store.save(&entry(1, OutboxState::Sending { first: true }))?;
        let loaded = store.load()?;
        assert_eq!(loaded.len(), 4);
        assert_eq!(loaded[0], entry(1, OutboxState::Unconfirmed));
        store.delete("local-1")?;
        store.save(&entry(5, OutboxState::Sent(MessageId(9))))?;
        assert_eq!(store.load()?, entries[1..]);

        // A flush makes up for writes that failed.
        store.flush(&entries[..2])?;
        assert_eq!(store.load()?, entries[..2]);
        store.flush(&[])?;
        assert!(store.load()?.is_empty());
        Ok(())
    }

    #[test]
    fn the_account_database_stays_as_the_previous_release_left_it() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let id = AccountId("a1".to_owned());
        let db = account_db_path(dir.path(), &id)?;
        let outbox = outbox_db_path(dir.path(), &id)?;
        let mut store = OutboxStore::new(&outbox);
        {
            let account = AccountStore::open(&db)?;
            store.save(&entry(1, OutboxState::Queued))?;
            assert_eq!(account.schema_version()?, 4);
            assert_eq!(SCHEMA_VERSION, 4);
        }
        let tables: i64 = Connection::open(&db)?.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE '%outbox%'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(tables, 0);
        assert_eq!(OutboxStore::new(&outbox).load()?.len(), 1);

        drop(store);
        remove_account_db(dir.path(), &id)?;
        assert!(!outbox.exists());
        assert_eq!(std::fs::read_dir(dir.path().join("accounts"))?.count(), 0);
        Ok(())
    }

    #[test]
    fn a_file_of_a_newer_version_is_left_alone() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.outbox.sqlite3");
        OutboxStore::new(&path).save(&entry(1, OutboxState::Queued))?;
        Connection::open(&path)?.pragma_update(None, "user_version", OUTBOX_SCHEMA_VERSION + 1)?;
        let before = std::fs::read(&path)?;
        let mut store = OutboxStore::new(&path);
        assert!(matches!(
            store.load(),
            Err(StoreError::UnsupportedSchema {
                found: 2,
                supported: 1
            })
        ));
        assert!(store.save(&entry(2, OutboxState::Queued)).is_err());
        assert!(store.flush(&[]).is_err());
        assert_eq!(std::fs::read(&path)?, before);
        Ok(())
    }

    #[test]
    fn an_unreadable_entry_does_not_hide_the_others() -> Result<(), StoreError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.outbox.sqlite3");
        let mut store = OutboxStore::new(&path);
        for seq in 1..4 {
            store.save(&entry(seq, OutboxState::Queued))?;
        }
        let conn = Connection::open(&path)?;
        conn.execute("UPDATE outbox SET conversation = '?' WHERE seq = 1", [])?;
        conn.execute(
            "UPDATE outbox SET state = 'paused', sent_at = NULL WHERE seq = 2",
            [],
        )?;
        let loaded = store.load()?;
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].state, OutboxState::Unconfirmed);
        assert_eq!(loaded[0].sent_at, Some(1_800_000_000));
        assert_eq!(loaded[1].state, OutboxState::Queued);

        // Nor does the end of this process delete it.
        store.flush(&loaded[1..])?;
        let count = |conn: &Connection| {
            conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get::<_, i64>(0))
        };
        assert_eq!(count(&conn)?, 2);
        OutboxStore::new(&path).flush(&[])?;
        assert_eq!(count(&conn)?, 2, "nothing was read");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.outbox.sqlite3");
        OutboxStore::new(&path).save(&entry(1, OutboxState::Queued))?;
        let mode = std::fs::metadata(&path)?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        Ok(())
    }
}
