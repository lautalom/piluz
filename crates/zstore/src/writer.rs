//! The background thread that writes Drafts and the sidebar cache, and prunes old messages.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use zmodel::{ChannelId, UserId};

use crate::sidebar::{SidebarWrite, write_snapshot};
use crate::store::{DRAFT_DEBOUNCE, SNAPSHOT_DEBOUNCE, configure};
use crate::{SidebarSnapshot, StoreError};

/// How long the first failed write waits before the next attempt. The wait doubles with each
/// failure in a row, up to [`MAX_RETRY_DELAY`].
const MIN_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
/// The most messages one prune transaction deletes. It holds the write lock for a few
/// milliseconds, far below the busy timeout of a write on the UI thread.
pub(crate) const PRUNE_BATCH_SIZE: usize = 1_000;
/// How long a prune waits before its first batch, so that the reads at startup finish first.
const PRUNE_START_DELAY: Duration = Duration::from_millis(50);
/// The pause between two batches, in which other writes get the lock.
const PRUNE_BATCH_PAUSE: Duration = Duration::from_millis(20);

pub(crate) enum WriteOp {
    SaveDraft(String, String),
    ClearDraft(String),
    Sidebar(SidebarWrite),
    /// Forget the queued sidebar writes, because newer state is about to be saved directly.
    DiscardSidebar(mpsc::Sender<()>),
    /// Delete the messages past the newest `max_messages`, except those of the Conversation with
    /// the key `keep_conversation`. Replaces a prune that is still running.
    PruneOldMessages {
        max_messages: usize,
        keep_conversation: Option<String>,
    },
    /// Write the queued Drafts and sidebar changes now, and forget a queued prune.
    Flush(mpsc::Sender<Flushed>),
}

/// The outcome of a [`WriteOp::Flush`] for each queue. After an error that queue still holds its
/// writes.
pub(crate) struct Flushed {
    pub(crate) drafts: Result<(), StoreError>,
    pub(crate) sidebar: Result<(), StoreError>,
}

/// Handle to the writer thread. Dropping it writes the queued Drafts and sidebar changes, gives up
/// a queued prune, and joins the thread.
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

/// When a queue is written next.
#[derive(Default)]
struct Schedule {
    /// `None` when nothing is queued.
    due: Option<Instant>,
    /// Failed attempts since the last one that worked.
    failures: u32,
    /// Set after a failure. Newly queued writes do not bring the next attempt forward of this.
    retry_at: Option<Instant>,
}

impl Schedule {
    /// Moves the write to `at`, even if it was due earlier.
    fn postpone_to(&mut self, at: Instant) {
        self.due = Some(self.retry_at.map_or(at, |retry| retry.max(at)));
    }

    /// Sets the write to `at` unless it already has a time.
    fn start_at(&mut self, at: Instant) {
        self.due.get_or_insert(at);
    }

    fn is_due(&self, now: Instant) -> bool {
        self.due.is_some_and(|due| due <= now)
    }

    /// Plans the next attempt after one that failed at `now`, and returns the wait.
    fn failed(&mut self, now: Instant) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let delay = retry_delay(self.failures);
        self.retry_at = Some(now + delay);
        self.due = self.retry_at;
        delay
    }
}

/// The wait after `failures` failed attempts in a row: 1, 2, 4, up to 32 s, then 60 s.
fn retry_delay(failures: u32) -> Duration {
    MIN_RETRY_DELAY
        .saturating_mul(2_u32.saturating_pow(failures.saturating_sub(1)))
        .min(MAX_RETRY_DELAY)
}

/// The table and primary key that a single-row write changes. Rows are written in the order of
/// this enum, so `ChannelTopics` has to come before `Topic`.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum RowKey {
    User(UserId),
    Channel(ChannelId),
    /// Every Topic of a Channel, for the removal of its list.
    ChannelTopics(ChannelId),
    Topic(ChannelId, String),
    TopicPolicy(ChannelId, String),
    /// Sorted, as in the table.
    Dm(Vec<UserId>),
    CustomEmoji(String),
}

/// Queued sidebar writes, at most one per row, so repeated changes to the same rows do not grow
/// the queue while writes keep failing.
#[derive(Default)]
struct SidebarQueue {
    /// Written before `rows`, which are all newer.
    snapshot: Option<Box<SidebarSnapshot>>,
    rows: BTreeMap<RowKey, SidebarWrite>,
}

impl SidebarQueue {
    /// Adds `write` and drops the queued ones it makes obsolete.
    fn push(&mut self, write: SidebarWrite) {
        let key = match &write {
            SidebarWrite::Snapshot(_) => {
                self.clear();
                if let SidebarWrite::Snapshot(snapshot) = write {
                    self.snapshot = Some(snapshot);
                }
                return;
            }
            SidebarWrite::RemoveChannel(id) => {
                // The Topic removal has its own entry, so that adding the Channel again replaces
                // only the Channel's row. Topics queued from now on are written after it.
                let id = *id;
                self.rows
                    .retain(|key, _| !matches!(key, RowKey::Topic(channel, _) if *channel == id));
                self.rows
                    .insert(RowKey::ChannelTopics(id), SidebarWrite::RemoveTopics(id));
                RowKey::Channel(id)
            }
            SidebarWrite::RemoveTopics(id) => RowKey::ChannelTopics(*id),
            SidebarWrite::UpsertUser(user) => RowKey::User(user.id),
            SidebarWrite::RemoveUser(id) => RowKey::User(*id),
            SidebarWrite::UpsertChannel(channel) => RowKey::Channel(channel.id),
            SidebarWrite::UpsertTopic(channel, topic) => {
                RowKey::Topic(*channel, topic.name.clone())
            }
            SidebarWrite::SetTopicPolicy(channel, topic, _) => {
                RowKey::TopicPolicy(*channel, topic.clone())
            }
            SidebarWrite::UpsertDm(dm) => {
                let mut ids = dm.user_ids.clone();
                ids.sort();
                RowKey::Dm(ids)
            }
            SidebarWrite::UpsertCustomEmoji(emoji) => RowKey::CustomEmoji(emoji.id.clone()),
        };
        self.rows.insert(key, write);
    }

    fn clear(&mut self) {
        self.snapshot = None;
        self.rows.clear();
    }

    fn is_empty(&self) -> bool {
        self.snapshot.is_none() && self.rows.is_empty()
    }

    fn apply(&self, conn: &Connection) -> Result<(), StoreError> {
        if let Some(snapshot) = &self.snapshot {
            write_snapshot(conn, snapshot)?;
        }
        self.rows.values().try_for_each(|write| write.apply(conn))
    }
}

/// Messages waiting to be deleted, a batch at a time.
struct PruneJob {
    max_messages: i64,
    keep_conversation: Option<String>,
    /// How many are deleted so far.
    deleted: usize,
}

impl PruneJob {
    /// Deletes the oldest messages past the limit, at most [`PRUNE_BATCH_SIZE`], and returns how
    /// many.
    fn delete_batch(&self, conn: &Connection) -> Result<usize, StoreError> {
        // Counts index entries, which are far smaller than the rows, and takes no write lock.
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
        if count <= self.max_messages {
            return Ok(0);
        }
        in_transaction(conn, |tx| {
            // The inner subquery finds the newest message past the limit. It is NULL, and nothing
            // is deleted, if the other connection brought the count under the limit meanwhile.
            Ok(tx.execute(
                "DELETE FROM messages
                 WHERE id IN (
                     SELECT id FROM messages
                     WHERE id <= (SELECT id FROM messages ORDER BY id DESC LIMIT 1 OFFSET ?1)
                       AND (?2 IS NULL OR conversation <> ?2)
                     ORDER BY id ASC
                     LIMIT ?3
                 )",
                params![
                    self.max_messages,
                    self.keep_conversation,
                    PRUNE_BATCH_SIZE as i64
                ],
            )?)
        })
    }
}

/// Queued writes and when each kind is due.
#[derive(Default)]
struct Pending {
    /// Draft text per key, `None` to delete the row.
    drafts: BTreeMap<String, Option<String>>,
    drafts_schedule: Schedule,
    sidebar: SidebarQueue,
    sidebar_schedule: Schedule,
    prune: Option<PruneJob>,
    prune_schedule: Schedule,
}

impl Pending {
    /// Every edit pushes the Draft write back, so it happens once typing pauses.
    fn queue_draft(&mut self, key: String, text: Option<String>, now: Instant) {
        self.drafts.insert(key, text);
        self.drafts_schedule.postpone_to(now + DRAFT_DEBOUNCE);
    }

    /// The first change sets the due time and later ones do not move it, so a steady stream of
    /// events cannot hold the write back.
    fn queue_sidebar(&mut self, write: SidebarWrite, now: Instant) {
        self.sidebar.push(write);
        self.sidebar_schedule.start_at(now + SNAPSHOT_DEBOUNCE);
    }

    fn discard_sidebar(&mut self) {
        self.sidebar.clear();
        self.sidebar_schedule = Schedule::default();
    }

    /// The newest request counts. One that replaces a running prune goes on at its pace.
    fn queue_prune(
        &mut self,
        max_messages: usize,
        keep_conversation: Option<String>,
        now: Instant,
    ) {
        self.prune = Some(PruneJob {
            max_messages: i64::try_from(max_messages).unwrap_or(i64::MAX),
            keep_conversation,
            deleted: self.prune.as_ref().map_or(0, |job| job.deleted),
        });
        self.prune_schedule.start_at(now + PRUNE_START_DELAY);
    }

    fn discard_prune(&mut self) {
        self.prune = None;
        self.prune_schedule = Schedule::default();
    }

    fn next_due(&self) -> Option<Instant> {
        [
            &self.drafts_schedule,
            &self.sidebar_schedule,
            &self.prune_schedule,
        ]
        .into_iter()
        .filter_map(|schedule| schedule.due)
        .min()
    }

    /// Failures are logged and tried again later.
    fn write_due(&mut self, conn: &Connection, now: Instant) {
        if self.drafts_schedule.is_due(now) {
            let _ = self.write_drafts(conn);
        }
        if self.sidebar_schedule.is_due(now) {
            let _ = self.write_sidebar(conn);
        }
        if self.prune_schedule.is_due(now) {
            self.prune_batch(conn);
        }
    }

    /// Deletes one batch of old messages, then plans the next one or ends the prune. A batch that
    /// is not full was the last one.
    fn prune_batch(&mut self, conn: &Connection) {
        let Some(job) = &mut self.prune else {
            return;
        };
        match job.delete_batch(conn) {
            Ok(deleted) => {
                job.deleted += deleted;
                if deleted < PRUNE_BATCH_SIZE {
                    if job.deleted > 0 {
                        tracing::info!(deleted = job.deleted, "pruned cached messages");
                    }
                    self.discard_prune();
                } else {
                    self.prune_schedule = Schedule::default();
                    self.prune_schedule
                        .start_at(Instant::now() + PRUNE_BATCH_PAUSE);
                }
            }
            Err(e) => {
                let retry = self.prune_schedule.failed(Instant::now());
                tracing::warn!(
                    error = %e,
                    retry_secs = retry.as_secs(),
                    "cache prune failed"
                );
            }
        }
    }

    /// Writes the Drafts and the sidebar without waiting for their due times. One failing does
    /// not stop the other. A prune is given up, because the caller waits: it can take long, and
    /// the next start asks for it again.
    fn write_all(&mut self, conn: &Connection) -> Flushed {
        self.discard_prune();
        Flushed {
            drafts: self.write_drafts(conn),
            sidebar: self.write_sidebar(conn),
        }
    }

    /// On failure the batch stays queued. The error text holds no Draft content.
    fn write_drafts(&mut self, conn: &Connection) -> Result<(), StoreError> {
        if self.drafts.is_empty() {
            return Ok(());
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
        match &result {
            Ok(()) => {
                self.drafts.clear();
                self.drafts_schedule = Schedule::default();
            }
            Err(e) => {
                let retry = self.drafts_schedule.failed(Instant::now());
                tracing::warn!(
                    error = %e,
                    drafts = self.drafts.len(),
                    retry_secs = retry.as_secs(),
                    "draft write failed"
                );
            }
        }
        result
    }

    /// On failure the batch stays queued.
    fn write_sidebar(&mut self, conn: &Connection) -> Result<(), StoreError> {
        if self.sidebar.is_empty() {
            return Ok(());
        }
        let result = in_transaction(conn, |tx| self.sidebar.apply(tx));
        match &result {
            Ok(()) => self.discard_sidebar(),
            Err(e) => {
                let retry = self.sidebar_schedule.failed(Instant::now());
                tracing::warn!(
                    error = %e,
                    retry_secs = retry.as_secs(),
                    "sidebar cache write failed"
                );
            }
        }
        result
    }
}

fn in_transaction<T>(
    conn: &Connection,
    write: impl FnOnce(&Connection) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let written = write(&tx)?;
    tx.commit()?;
    Ok(written)
}

/// Runs until every [`Writer`] sender is gone. Queued Drafts and sidebar changes are tried before a
/// flush is answered, and once more before the thread ends.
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
            Ok(WriteOp::PruneOldMessages {
                max_messages,
                keep_conversation,
            }) => pending.queue_prune(max_messages, keep_conversation, now),
            Ok(WriteOp::Flush(ack)) => {
                let _ = ack.send(pending.write_all(conn));
            }
            Ok(WriteOp::DiscardSidebar(ack)) => {
                pending.discard_sidebar();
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
    use zmodel::{
        ChannelSummary, CustomEmoji, MessageId, TopicSummary, UserSummary, VisibilityPolicy,
    };

    use super::*;
    use crate::CachedDmConversation;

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
        named_user(id, "U")
    }

    fn named_user(id: u64, full_name: &str) -> SidebarWrite {
        SidebarWrite::UpsertUser(UserSummary {
            id: UserId(id),
            full_name: full_name.to_owned(),
            is_bot: false,
            is_active: true,
        })
    }

    fn channel(id: u64, name: &str) -> SidebarWrite {
        SidebarWrite::UpsertChannel(ChannelSummary {
            id: ChannelId(id),
            name: name.to_owned(),
            subscribed: true,
            muted: false,
            pinned: false,
            color: None,
        })
    }

    fn topic(channel: u64, name: &str, max: u64) -> SidebarWrite {
        SidebarWrite::UpsertTopic(
            ChannelId(channel),
            TopicSummary {
                name: name.to_owned(),
                max_message_id: MessageId(max),
            },
        )
    }

    fn dm(user_ids: &[u64], max: u64) -> SidebarWrite {
        SidebarWrite::UpsertDm(CachedDmConversation {
            user_ids: user_ids.iter().map(|id| UserId(*id)).collect(),
            max_message_id: MessageId(max),
        })
    }

    /// The tables that the tests below write to.
    const TABLES: &str = "
        CREATE TABLE users (id INTEGER PRIMARY KEY, full_name, is_bot, is_active);
        CREATE TABLE channels (id INTEGER PRIMARY KEY, name, subscribed, muted, pinned, color);
        CREATE TABLE topics (channel_id, name, max_message_id, PRIMARY KEY (channel_id, name));
        CREATE TABLE drafts (key TEXT PRIMARY KEY, text, updated_at);";

    #[test]
    fn a_snapshot_replaces_queued_sidebar_writes_but_not_later_ones() {
        let mut queue = SidebarQueue::default();
        for write in [snapshot("one"), user(1), snapshot("two"), user(2)] {
            queue.push(write);
        }
        assert!(queue.snapshot.is_some_and(|s| s.realm_name == "two"));
        assert!(queue.rows.into_keys().eq([RowKey::User(UserId(2))]));
    }

    #[test]
    fn repeated_changes_to_a_row_stay_one_write() {
        let mut queue = SidebarQueue::default();
        for n in 0..1_000 {
            queue.push(named_user(1, &format!("User {n}")));
            queue.push(channel(1, "general"));
            queue.push(topic(1, "one", n));
            queue.push(dm(if n % 2 == 0 { &[1, 2] } else { &[2, 1] }, n));
            queue.push(SidebarWrite::SetTopicPolicy(
                ChannelId(1),
                "one".to_owned(),
                VisibilityPolicy::Muted,
            ));
            queue.push(SidebarWrite::UpsertCustomEmoji(CustomEmoji {
                id: "1".to_owned(),
                name: "party".to_owned(),
                source_url: String::new(),
                deactivated: false,
            }));
        }
        assert_eq!(queue.rows.len(), 6);
        assert!(matches!(
            queue.rows.get(&RowKey::User(UserId(1))),
            Some(SidebarWrite::UpsertUser(u)) if u.full_name == "User 999"
        ));
        // Another row of the same table is a separate write, and a removal replaces an update.
        queue.push(topic(1, "two", 1));
        queue.push(SidebarWrite::RemoveUser(UserId(1)));
        assert_eq!(queue.rows.len(), 7);
        assert!(matches!(
            queue.rows.get(&RowKey::User(UserId(1))),
            Some(SidebarWrite::RemoveUser(_))
        ));
    }

    #[test]
    fn coalesced_removals_and_updates_apply_as_if_in_order() -> Result<(), StoreError> {
        let remove = |id| SidebarWrite::RemoveChannel(ChannelId(id));
        let remove_user = |id| SidebarWrite::RemoveUser(UserId(id));
        let sequences: [Vec<SidebarWrite>; 5] = [
            // Removed and added again: the old Topics go, those queued after the removal stay.
            vec![
                topic(1, "queued", 2),
                remove(1),
                channel(1, "again"),
                topic(1, "new", 3),
            ],
            vec![channel(1, "renamed"), topic(1, "new", 3), remove(1)],
            vec![
                remove(1),
                topic(1, "new", 3),
                remove(1),
                topic(1, "last", 4),
            ],
            vec![remove_user(1), user(1), user(2), remove_user(2)],
            vec![remove(1), channel(1, "again"), remove(2)],
        ];
        for (index, writes) in sequences.into_iter().enumerate() {
            let mut rows = Vec::new();
            let mut queue = SidebarQueue::default();
            let in_order = Connection::open_in_memory()?;
            let coalesced = Connection::open_in_memory()?;
            for conn in [&in_order, &coalesced] {
                conn.execute_batch(TABLES)?;
                for write in [
                    user(1),
                    channel(1, "old"),
                    channel(2, "other"),
                    topic(1, "old", 1),
                    topic(2, "other", 1),
                ] {
                    write.apply(conn)?;
                }
            }
            for write in writes {
                // One queue per write is the plain order, without anything to coalesce with.
                let mut single = SidebarQueue::default();
                single.push(write.clone());
                single.apply(&in_order)?;
                queue.push(write);
            }
            queue.apply(&coalesced)?;
            for conn in [&in_order, &coalesced] {
                rows.push(
                    conn.prepare(
                        "SELECT 'user', id, full_name FROM users
                         UNION ALL SELECT 'channel', id, name FROM channels
                         UNION ALL SELECT name, channel_id, max_message_id FROM topics
                         ORDER BY 1, 2",
                    )?
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, rusqlite::types::Value>(2)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?,
                );
            }
            assert_eq!(rows[0], rows[1], "sequence {index}");
        }
        Ok(())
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
    fn a_failed_write_stays_queued_and_is_reported() -> Result<(), StoreError> {
        // No tables, so every write fails.
        let conn = Connection::open_in_memory()?;
        let mut pending = Pending::default();
        let start = Instant::now();
        pending.queue_sidebar(user(1), start);
        pending.queue_draft("k".to_owned(), Some("text".to_owned()), start);
        let flushed = pending.write_all(&conn);
        assert!(flushed.drafts.is_err() && flushed.sidebar.is_err());
        assert_eq!((pending.sidebar.rows.len(), pending.drafts.len()), (1, 1));
        assert!(pending.next_due() >= Some(start + MIN_RETRY_DELAY));

        conn.execute_batch(TABLES)?;
        let flushed = pending.write_all(&conn);
        assert!(flushed.drafts.is_ok() && flushed.sidebar.is_ok());
        assert!(pending.sidebar.is_empty() && pending.drafts.is_empty());
        assert_eq!(pending.next_due(), None);
        Ok(())
    }

    #[test]
    fn retries_back_off_to_a_minute() {
        let start = Instant::now();
        let mut schedule = Schedule::default();
        let waits: Vec<u64> = (0..9).map(|_| schedule.failed(start).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(schedule.due, Some(start + MAX_RETRY_DELAY));
        assert_eq!(retry_delay(u32::MAX), MAX_RETRY_DELAY);
    }

    #[test]
    fn new_writes_do_not_shorten_the_backoff_and_a_success_resets_it() -> Result<(), StoreError> {
        let conn = Connection::open_in_memory()?;
        let mut pending = Pending::default();
        let start = Instant::now();
        for _ in 0..4 {
            pending.queue_sidebar(user(1), start);
            pending.queue_draft("k".to_owned(), None, start);
            let _ = pending.write_all(&conn);
        }
        // The fourth failure waits 8 s, also for edits made in the meantime.
        pending.queue_sidebar(user(2), start);
        pending.queue_draft("k".to_owned(), None, start);
        assert!(pending.next_due() >= Some(start + Duration::from_secs(8)));

        conn.execute_batch(TABLES)?;
        let _ = pending.write_all(&conn);
        assert_eq!(pending.next_due(), None);
        pending.queue_draft("k".to_owned(), None, start);
        assert_eq!(pending.next_due(), Some(start + DRAFT_DEBOUNCE));
        pending.queue_sidebar(user(1), start);
        assert_eq!(
            pending.sidebar_schedule.due,
            Some(start + SNAPSHOT_DEBOUNCE)
        );
        assert_eq!(pending.sidebar_schedule.failures, 0);
        Ok(())
    }
}
