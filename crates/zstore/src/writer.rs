//! The background thread that writes Drafts and the sidebar cache.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};

use crate::StoreError;
use crate::sidebar::SidebarWrite;
use crate::store::{DRAFT_DEBOUNCE, SNAPSHOT_DEBOUNCE, configure};

/// How long a failed write waits before the next attempt.
const RETRY_DELAY: Duration = Duration::from_secs(1);

pub(crate) enum WriteOp {
    SaveDraft(String, String),
    ClearDraft(String),
    Sidebar(SidebarWrite),
    /// Forget the queued sidebar writes, because newer state is about to be saved directly.
    DiscardSidebar(mpsc::Sender<()>),
    /// Write everything now. Answers whether no sidebar write is left in the queue.
    Flush(mpsc::Sender<bool>),
}

/// Handle to the writer thread. Dropping it commits what is queued and joins the thread.
pub(crate) struct Writer {
    tx: Option<mpsc::Sender<WriteOp>>,
    handle: Option<JoinHandle<()>>,
}

impl Writer {
    pub(crate) fn spawn(path: &Path) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        configure(&mut conn)?;
        let (tx, rx) = mpsc::channel::<WriteOp>();
        let handle = thread::Builder::new()
            .name("zstore-writer".to_owned())
            .spawn(move || writer_loop(&conn, &rx))?;
        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
        })
    }

    pub(crate) fn send(&self, op: WriteOp) -> Result<(), StoreError> {
        self.tx
            .as_ref()
            .ok_or(StoreError::WriterGone)?
            .send(op)
            .map_err(|_| StoreError::WriterGone)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Queued writes and when each kind is due. A kind with nothing queued has no due time.
#[derive(Default)]
struct Pending {
    /// Draft text per key, `None` to delete the row.
    drafts: BTreeMap<String, Option<String>>,
    drafts_due: Option<Instant>,
    /// In the order they were queued. Only the first can be a snapshot.
    sidebar: Vec<SidebarWrite>,
    sidebar_due: Option<Instant>,
}

impl Pending {
    /// Every edit pushes the Draft write back, so it happens once typing pauses.
    fn queue_draft(&mut self, key: String, text: Option<String>, now: Instant) {
        self.drafts.insert(key, text);
        self.drafts_due = Some(now + DRAFT_DEBOUNCE);
    }

    /// The first change sets the due time and later ones do not move it, so a steady stream of
    /// events cannot hold the write back. A snapshot replaces everything queued before it.
    fn queue_sidebar(&mut self, write: SidebarWrite, now: Instant) {
        if matches!(write, SidebarWrite::Snapshot(_)) {
            self.sidebar.clear();
        }
        self.sidebar.push(write);
        self.sidebar_due.get_or_insert(now + SNAPSHOT_DEBOUNCE);
    }

    fn next_due(&self) -> Option<Instant> {
        self.drafts_due.into_iter().chain(self.sidebar_due).min()
    }

    fn write_due(&mut self, conn: &Connection, now: Instant) {
        if self.drafts_due.is_some_and(|due| due <= now) {
            self.write_drafts(conn);
        }
        if self.sidebar_due.is_some_and(|due| due <= now) {
            self.write_sidebar(conn);
        }
    }

    fn write_all(&mut self, conn: &Connection) {
        self.write_drafts(conn);
        self.write_sidebar(conn);
    }

    /// On failure the batch stays queued. The error text holds no Draft content.
    fn write_drafts(&mut self, conn: &Connection) {
        if self.drafts.is_empty() {
            return;
        }
        let result = in_transaction(conn, |tx| {
            for (key, text) in &self.drafts {
                match text {
                    Some(text) => tx.execute(
                        "INSERT INTO drafts (key, text) VALUES (?1, ?2)
                         ON CONFLICT (key) DO UPDATE SET text = excluded.text, updated_at = unixepoch()",
                        params![key, text],
                    )?,
                    None => tx.execute("DELETE FROM drafts WHERE key = ?1", params![key])?,
                };
            }
            Ok(())
        });
        self.drafts_due = match result {
            Ok(()) => {
                self.drafts.clear();
                None
            }
            Err(e) => {
                tracing::warn!(error = %e, drafts = self.drafts.len(), "draft write failed");
                Some(Instant::now() + RETRY_DELAY)
            }
        };
    }

    /// On failure the batch stays queued.
    fn write_sidebar(&mut self, conn: &Connection) {
        if self.sidebar.is_empty() {
            return;
        }
        let result = in_transaction(conn, |tx| {
            self.sidebar.iter().try_for_each(|write| write.apply(tx))
        });
        self.sidebar_due = match result {
            Ok(()) => {
                self.sidebar.clear();
                None
            }
            Err(e) => {
                tracing::warn!(error = %e, "sidebar cache write failed");
                Some(Instant::now() + RETRY_DELAY)
            }
        };
    }
}

fn in_transaction(
    conn: &Connection,
    write: impl FnOnce(&Connection) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let tx = conn.unchecked_transaction()?;
    write(&tx)?;
    tx.commit()?;
    Ok(())
}

/// Runs until every [`Writer`] sender is gone. Queued writes are committed before a flush is
/// acknowledged and before the thread ends.
fn writer_loop(conn: &Connection, rx: &mpsc::Receiver<WriteOp>) {
    let mut pending = Pending::default();
    loop {
        let next = match pending.next_due() {
            Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let now = Instant::now();
        match next {
            Ok(WriteOp::SaveDraft(key, text)) => pending.queue_draft(key, Some(text), now),
            Ok(WriteOp::ClearDraft(key)) => pending.queue_draft(key, None, now),
            Ok(WriteOp::Sidebar(write)) => pending.queue_sidebar(write, now),
            Ok(WriteOp::Flush(ack)) => {
                pending.write_all(conn);
                let _ = ack.send(pending.sidebar.is_empty());
            }
            Ok(WriteOp::DiscardSidebar(ack)) => {
                pending.sidebar.clear();
                pending.sidebar_due = None;
                let _ = ack.send(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                pending.write_all(conn);
                return;
            }
        }
        pending.write_due(conn, now);
    }
}

#[cfg(test)]
mod tests {
    use zmodel::{UserId, UserSummary};

    use super::*;
    use crate::SidebarSnapshot;

    fn snapshot(realm_name: &str) -> SidebarWrite {
        SidebarWrite::Snapshot(Box::new(SidebarSnapshot {
            realm_name: realm_name.to_owned(),
            user_id: None,
            feature_level: 0,
            users: Vec::new(),
            channels: Vec::new(),
            topics: Vec::new(),
            user_topics: Vec::new(),
            dm_conversations: Vec::new(),
            custom_emoji: Vec::new(),
        }))
    }

    fn user(id: u64) -> SidebarWrite {
        SidebarWrite::UpsertUser(UserSummary {
            id: UserId(id),
            full_name: "U".to_owned(),
            is_bot: false,
            is_active: true,
        })
    }

    #[test]
    fn a_snapshot_replaces_queued_sidebar_writes_but_not_later_ones() {
        let mut pending = Pending::default();
        let start = Instant::now();
        for write in [snapshot("one"), user(1), snapshot("two"), user(2)] {
            pending.queue_sidebar(write, start);
        }
        assert!(matches!(
            pending.sidebar.as_slice(),
            [SidebarWrite::Snapshot(s), SidebarWrite::UpsertUser(u)]
                if s.realm_name == "two" && u.id == UserId(2)
        ));
    }

    #[test]
    fn a_stream_of_events_does_not_postpone_the_sidebar_write() {
        let mut pending = Pending::default();
        let start = Instant::now();
        pending.queue_sidebar(user(1), start);
        pending.queue_sidebar(user(2), start + SNAPSHOT_DEBOUNCE / 2);
        assert_eq!(pending.next_due(), Some(start + SNAPSHOT_DEBOUNCE));
        // Draft edits do move theirs.
        pending.queue_draft("k".to_owned(), None, start);
        pending.queue_draft("k".to_owned(), None, start + DRAFT_DEBOUNCE / 2);
        assert_eq!(pending.next_due(), Some(start + DRAFT_DEBOUNCE * 3 / 2));
    }

    #[test]
    fn a_failed_write_stays_queued() -> Result<(), StoreError> {
        // No tables, so every write fails.
        let conn = Connection::open_in_memory()?;
        let mut pending = Pending::default();
        let start = Instant::now();
        pending.queue_sidebar(user(1), start);
        pending.queue_draft("k".to_owned(), Some("text".to_owned()), start);
        pending.write_all(&conn);
        assert_eq!((pending.sidebar.len(), pending.drafts.len()), (1, 1));
        assert!(pending.next_due() >= Some(start + RETRY_DELAY));

        conn.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, full_name, is_bot, is_active);
             CREATE TABLE drafts (key TEXT PRIMARY KEY, text, updated_at);",
        )?;
        pending.write_all(&conn);
        assert!(pending.sidebar.is_empty() && pending.drafts.is_empty());
        assert_eq!(pending.next_due(), None);
        Ok(())
    }
}
