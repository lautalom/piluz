//! M2 end to end against `zmock`: the full `AppHost` with SQLite, `zsync`, and the model.
//!
//! The tests use zmock's canned realm rather than the recorded 13.5 fixtures, because only
//! the canned `/register` is built from the current server state (unread messages and Topic
//! policies), which re-registration after an outage has to see. A `live-m2` Topic in the
//! `general` Channel is seeded before login, so it is the newest Topic and opens by itself.
//!
//! `live_events_arrive_within_a_second_and_persist` drives every live event type the client
//! handles (new message, edit, re-render, reactions, poll vote, typing, Topic mute, read
//! flags, deletion), each within 1 s, then restarts offline and reads the result back from
//! SQLite. `outage_and_bad_queue_id_recover_without_gaps_or_ghosts` blacks the server out,
//! expires every queue, changes the Topic while the client cannot see it, and checks that
//! re-registration converges on the server's state live and after an offline restart. Both
//! tests write through the redacting log subscriber and assert that no email, API key, or
//! message body reaches it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app::AppHost;
use rune::Waker;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{AccountId, ChannelId, ConnectionState, ConversationKey, MessageId, WidgetView};
use zplatform::MemorySecretStore;
use zstore::{AccountStore, StoredMessage, account_db_path};
use zui::MessageRow;

const EMAIL: &str = "m2.bob@zune.test";
const API_KEY: &str = "M2chaosKEYq1w2e3r4t5y6u7i8o9p0ZX";
/// zmock's canned `general` Channel.
const CHANNEL: ChannelId = ChannelId(5);
const TOPIC: &str = "live-m2";
/// zmock's canned other user. The logged-in user is the canned "Mock User", ID 10.
const FRIEND: u64 = 11;
const FRIEND_NAME: &str = "Mock Friend";
const ME: u64 = 10;
/// Messages in the seeded Topic before login.
const SEEDED: usize = 6;
const SEED_BODY: &str = "m2 seeded body: basalt";
const LIVE_BUDGET: Duration = Duration::from_secs(1);
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Distinctive text in the bodies these tests post. None of it may reach the log.
const LIVE_BODY: &str = "m2 live body: quartz heron";
const EDITED_BODY: &str = "m2 edited body: amber falcon";
const RERENDERED_BODY: &str = "m2 rerendered body: amber falcon v2";
const DELETED_BODY: &str = "m2 doomed body: slate otter";
const POLL_QUESTION: &str = "m2 poll question: which lunch spot";
const OUTAGE_BODY_A: &str = "m2 outage body one: cobalt lynx";
const OUTAGE_BODY_B: &str = "m2 outage body two: cobalt marten";
const OUTAGE_EDIT: &str = "m2 outage edit: cobalt ibis";
const AFTER_BODY: &str = "m2 after recovery: cobalt wren";
const BODY_SNIPPETS: &[&str] = &[
    LIVE_BODY,
    EDITED_BODY,
    RERENDERED_BODY,
    DELETED_BODY,
    POLL_QUESTION,
    "Tacos al pastor",
    OUTAGE_BODY_A,
    OUTAGE_BODY_B,
    OUTAGE_EDIT,
    AFTER_BODY,
    SEED_BODY,
];

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    fn contents(&self) -> String {
        let bytes = self.0.lock().map(|g| g.clone()).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("poisoned"))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedBuf {
    type Writer = SharedBuf;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Installs the redacting subscriber process-wide once, at TRACE, so logs from Tokio worker
/// threads and from both tests land in one buffer.
fn log_capture() -> &'static SharedBuf {
    static BUF: OnceLock<SharedBuf> = OnceLock::new();
    BUF.get_or_init(|| {
        let buf = SharedBuf::default();
        let subscriber =
            zplatform::logging::build_redacting_subscriber(buf.clone(), LevelFilter::TRACE);
        tracing::subscriber::set_global_default(subscriber).expect("one global subscriber");
        buf
    })
}

fn assert_logs_clean(logs: &SharedBuf) {
    let out = logs.contents();
    assert!(
        out.contains("organization added"),
        "capture missed the run:\n{out}"
    );
    for forbidden in [EMAIL, API_KEY, "Authorization", "Basic "] {
        assert!(!out.contains(forbidden), "{forbidden:?} leaked:\n{out}");
    }
    for snippet in BODY_SNIPPETS {
        assert!(
            !out.contains(snippet),
            "message body {snippet:?} leaked:\n{out}"
        );
    }
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime")
}

fn mock_config() -> MockConfig {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.username = EMAIL.to_owned();
    config.api_key = API_KEY.to_owned();
    config.poll_wait = Duration::from_millis(500);
    config
}

/// Starts zmock and seeds the `live-m2` Topic with [`SEEDED`] unread messages from the
/// friend. Returns the server and the seeded message IDs.
fn start_server(rt: &tokio::runtime::Runtime) -> (MockServer, Vec<u64>) {
    let server = rt
        .block_on(MockServer::spawn(mock_config()))
        .expect("zmock starts");
    let seeded = (0..SEEDED)
        .map(|n| post(&server, &format!("<p>{SEED_BODY} {n}</p>")))
        .collect();
    (server, seeded)
}

fn noop_waker() -> Waker {
    Arc::new(|| {})
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn topic() -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, TOPIC)
}

/// Polls `host` until `done` holds or `timeout` passes.
fn poll_until(host: &mut AppHost, timeout: Duration, done: impl Fn(&AppHost) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        host.poll_once();
        if done(host) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Runs `act`, then polls until `done` holds. Fails unless that takes under [`LIVE_BUDGET`].
/// Returns the latency.
fn live(
    host: &mut AppHost,
    what: &str,
    act: impl FnOnce(),
    done: impl Fn(&AppHost) -> bool,
) -> Duration {
    let started = Instant::now();
    act();
    wait_live(host, what, started, done)
}

/// Polls until `done` holds and fails unless that happens under [`LIVE_BUDGET`] after
/// `started`. Returns the latency.
fn wait_live(
    host: &mut AppHost,
    what: &str,
    started: Instant,
    done: impl Fn(&AppHost) -> bool,
) -> Duration {
    let seen = poll_until(host, LIVE_BUDGET * 3, done);
    let elapsed = started.elapsed();
    assert!(seen, "{what}: not seen within {:?}", LIVE_BUDGET * 3);
    assert!(
        elapsed < LIVE_BUDGET,
        "{what}: took {} ms",
        elapsed.as_millis()
    );
    println!("{what}: {} ms", elapsed.as_millis());
    elapsed
}

fn row(host: &AppHost, id: u64) -> Option<&MessageRow> {
    host.view
        .conversation
        .messages
        .iter()
        .find(|m| m.id == MessageId(id))
}

fn row_text(host: &AppHost, id: u64) -> String {
    row(host, id)
        .map(|m| m.body.plain_text())
        .unwrap_or_default()
}

fn window_ids(host: &AppHost) -> Vec<u64> {
    host.view
        .conversation
        .messages
        .iter()
        .map(|m| m.id.0)
        .collect()
}

fn model_flags(host: &AppHost, id: u64) -> Vec<String> {
    host.app_state
        .active()
        .and_then(|a| a.messages.get(MessageId(id)))
        .map(|m| m.flags.clone())
        .unwrap_or_default()
}

fn total_unread(host: &AppHost) -> usize {
    host.view.status.total_unread
}

fn connection(host: &AppHost) -> ConnectionState {
    host.app_state
        .active()
        .map(|a| a.connection)
        .unwrap_or_default()
}

fn poll_voters(host: &AppHost, id: u64, key: &str) -> Option<Vec<u64>> {
    match &row(host, id)?.widget {
        Some(WidgetView::Poll(poll)) => poll
            .options
            .iter()
            .find(|o| o.key == key)
            .map(|o| o.voter_ids.iter().map(|u| u.0).collect()),
        _ => None,
    }
}

fn thumbs(host: &AppHost, id: u64) -> Option<(usize, bool)> {
    row(host, id)?
        .reactions
        .iter()
        .find(|p| p.emoji_code == "1f44d" && p.reaction_type == "unicode_emoji")
        .map(|p| (p.count, p.reacted_by_me))
}

fn post(server: &MockServer, html: &str) -> u64 {
    server.post_as(FRIEND, FRIEND_NAME, CHANNEL.0, TOPIC, html, &[])
}

/// Logs in through the form against `server` and waits for the seeded Topic to open with
/// its messages and a registered queue.
fn connect(server: &MockServer, data_dir: &Path, seeded: &[u64]) -> (AppHost, AccountId) {
    let mut host = AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()));
    host.start_runtime(Some(noop_waker()));
    let login = &mut host.view.login;
    login.realm_url.replace_text(server.url().as_str());
    login.email.replace_text(EMAIL);
    login.api_key.replace_text(API_KEY);
    let submission = login.submission().expect("form complete");
    login.submitting = true;
    host.view.pending_login = Some(submission);
    let ready = poll_until(&mut host, SETUP_TIMEOUT, |h| {
        let id = h.app_state.active_account.clone();
        h.view.conversation.key == Some(topic())
            && window_ids(h) == seeded
            && connection(h) == ConnectionState::Connected
            && id.is_some_and(|id| h.last_queue_id(&id).is_some())
            && h.app_state
                .active()
                .is_some_and(|a| !a.messages.is_awaiting_resync())
    });
    assert!(
        ready,
        "sync did not finish: login error {:?}, {} messages, {:?}",
        host.view.login.error,
        host.view.conversation.messages.len(),
        connection(&host)
    );
    let account = host.app_state.accounts[0].id.clone();
    (host, account)
}

fn cached(data_dir: &Path, account: &AccountId) -> Vec<StoredMessage> {
    let store = AccountStore::open(account_db_path(data_dir, account).expect("path")).expect("db");
    store.load_recent_messages(&topic(), 50).expect("cached")
}

fn assert_ascending_unique(ids: &[u64], context: &str) {
    for pair in ids.windows(2) {
        assert!(
            pair[0] < pair[1],
            "{context}: not ascending or duplicated: {ids:?}"
        );
    }
}

#[test]
fn live_events_arrive_within_a_second_and_persist() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seeded) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, account) = connect(&server, &data_dir, &seeded);
    let mut latencies = Vec::new();

    // New message.
    let unread_before = total_unread(&host);
    let started = Instant::now();
    let msg = post(&server, &format!("<p>{LIVE_BODY}</p>"));
    latencies.push(wait_live(&mut host, "new message", started, |h| {
        row_text(h, msg).contains(LIVE_BODY) && total_unread(h) == unread_before + 1
    }));
    assert_eq!(window_ids(&host).last(), Some(&msg));
    assert_eq!(total_unread(&host), unread_before + 1);

    // Content edit.
    let edited_at = unix_now();
    latencies.push(live(
        &mut host,
        "content edit",
        || assert!(server.edit_message(msg, &format!("<p>{EDITED_BODY}</p>"), edited_at)),
        |h| row_text(h, msg).contains(EDITED_BODY),
    ));
    assert_eq!(
        row(&host, msg).and_then(|m| m.last_edit_timestamp),
        Some(edited_at)
    );

    // Rendering-only update: new HTML, same edit time.
    latencies.push(live(
        &mut host,
        "rendering-only update",
        || assert!(server.inject_render_only_update(msg, &format!("<p>{RERENDERED_BODY}</p>"))),
        |h| row_text(h, msg).contains(RERENDERED_BODY),
    ));
    assert_eq!(
        row(&host, msg).and_then(|m| m.last_edit_timestamp),
        Some(edited_at)
    );

    // Reactions: the friend's, then the user's own from another client, then the user's removed.
    latencies.push(live(
        &mut host,
        "reaction add (other user)",
        || assert!(server.add_reaction_as(msg, FRIEND, "thumbs_up", "1f44d", "unicode_emoji")),
        |h| thumbs(h, msg) == Some((1, false)),
    ));
    latencies.push(live(
        &mut host,
        "reaction add (self)",
        || assert!(server.add_reaction_as(msg, ME, "thumbs_up", "1f44d", "unicode_emoji")),
        |h| thumbs(h, msg) == Some((2, true)),
    ));
    latencies.push(live(
        &mut host,
        "reaction remove (self)",
        || assert!(server.remove_reaction_as(msg, ME, "thumbs_up", "1f44d", "unicode_emoji")),
        |h| thumbs(h, msg) == Some((1, false)),
    ));
    latencies.push(live(
        &mut host,
        "reaction remove (other user)",
        || assert!(server.remove_reaction_as(msg, FRIEND, "thumbs_up", "1f44d", "unicode_emoji")),
        |h| row(h, msg).is_some_and(|m| m.reactions.is_empty()),
    ));
    // One reaction stays for the persistence check.
    latencies.push(live(
        &mut host,
        "reaction add (kept)",
        || assert!(server.add_reaction_as(msg, FRIEND, "tada", "1f389", "unicode_emoji")),
        |h| row(h, msg).is_some_and(|m| m.reactions.len() == 1),
    ));

    // A `/poll` message, its widget, and a live vote.
    let started = Instant::now();
    let poll = post(&server, "<p>/poll</p>");
    latencies.push(wait_live(&mut host, "poll message", started, |h| {
        window_ids(h).last() == Some(&poll)
    }));
    let init = serde_json::json!({
        "widget_type": "poll",
        "extra_data": {"question": POLL_QUESTION, "options": ["Tacos al pastor", "Soup"]},
    })
    .to_string();
    latencies.push(live(
        &mut host,
        "poll widget",
        || {
            assert!(
                server
                    .append_submessage_as(poll, FRIEND, "widget", &init)
                    .is_some()
            )
        },
        |h| poll_voters(h, poll, "canned,0") == Some(Vec::new()),
    ));
    let vote = serde_json::json!({"type": "vote", "key": "canned,0", "vote": 1}).to_string();
    latencies.push(live(
        &mut host,
        "poll vote",
        || {
            assert!(
                server
                    .append_submessage_as(poll, FRIEND, "widget", &vote)
                    .is_some()
            )
        },
        |h| poll_voters(h, poll, "canned,0") == Some(vec![FRIEND]),
    ));

    // Typing: start, stop, then a start left to expire.
    let typers = |h: &AppHost| {
        h.app_state
            .active()
            .map(|a| a.active_typers(&topic()))
            .unwrap_or_default()
    };
    latencies.push(live(
        &mut host,
        "typing start",
        || server.send_typing_as(FRIEND, CHANNEL.0, TOPIC, true),
        |h| h.view.conversation.typing_label.is_some(),
    ));
    assert_eq!(typers(&host), vec![zmodel::UserId(FRIEND)]);
    latencies.push(live(
        &mut host,
        "typing stop",
        || server.send_typing_as(FRIEND, CHANNEL.0, TOPIC, false),
        |h| h.view.conversation.typing_label.is_none(),
    ));
    assert!(typers(&host).is_empty());
    latencies.push(live(
        &mut host,
        "typing start (to expire)",
        || server.send_typing_as(FRIEND, CHANNEL.0, TOPIC, true),
        |h| h.view.conversation.typing_label.is_some(),
    ));
    let expires_at = host
        .app_state
        .active()
        .and_then(|a| a.typing.get(&topic()))
        .and_then(|entries| entries.first())
        .map(|e| e.expires_at_ms)
        .expect("typing entry");
    assert!(!host.tick_now(expires_at - 1), "expired early");
    assert!(host.tick_now(expires_at + 1), "expiry not reported");
    assert!(typers(&host).is_empty());
    host.poll_once();
    assert!(host.view.conversation.typing_label.is_none());
    // An idle tick with nobody typing is not a change.
    assert!(!host.tick_now(expires_at + 10_000));

    // Topic mute and unmute.
    let unread = total_unread(&host);
    let topic_unread = host
        .app_state
        .active()
        .map(|a| a.unread.topic_unread_count(CHANNEL, TOPIC))
        .unwrap_or_default();
    assert!(topic_unread > 0);
    latencies.push(live(
        &mut host,
        "topic mute",
        || server.set_user_topic_server(CHANNEL.0, TOPIC, 1),
        |h| total_unread(h) == unread - topic_unread,
    ));
    latencies.push(live(
        &mut host,
        "topic unmute",
        || server.set_user_topic_server(CHANNEL.0, TOPIC, 0),
        |h| total_unread(h) == unread,
    ));

    // Read flag from another client: add, remove, add again (kept).
    latencies.push(live(
        &mut host,
        "flag read add",
        || server.update_flags_server(&[msg], true, "read"),
        |h| total_unread(h) == unread - 1 && model_flags(h, msg).contains(&"read".to_owned()),
    ));
    latencies.push(live(
        &mut host,
        "flag read remove",
        || server.update_flags_server(&[msg], false, "read"),
        |h| total_unread(h) == unread && !model_flags(h, msg).contains(&"read".to_owned()),
    ));
    latencies.push(live(
        &mut host,
        "flag read add (kept)",
        || server.update_flags_server(&[msg], true, "read"),
        |h| total_unread(h) == unread - 1 && model_flags(h, msg).contains(&"read".to_owned()),
    ));

    // Deletion.
    let started = Instant::now();
    let doomed = post(&server, &format!("<p>{DELETED_BODY}</p>"));
    wait_live(&mut host, "doomed message", started, |h| {
        window_ids(h).last() == Some(&doomed)
    });
    latencies.push(live(
        &mut host,
        "deletion",
        || assert!(server.delete_message_server(doomed)),
        |h| row(h, doomed).is_none(),
    ));
    let live_ids = window_ids(&host);
    assert_ascending_unique(&live_ids, "live window");
    let max = latencies.iter().max().copied().unwrap_or_default();
    println!("slowest live update: {} ms", max.as_millis());

    // Shut down, then start offline from SQLite.
    drop(host);
    assert!(server.live_queues().is_empty(), "queue left behind");
    rt.block_on(server.shutdown());
    drop(rt);

    let rows = cached(&data_dir, &account);
    let stored_ids: Vec<u64> = rows.iter().map(|m| m.id.0).collect();
    assert_eq!(stored_ids, live_ids, "SQLite differs from the live window");
    let stored = rows
        .iter()
        .find(|m| m.id.0 == msg)
        .expect("edited row cached");
    assert_eq!(stored.last_edit_timestamp, Some(edited_at));
    assert!(stored.plain_text.contains(RERENDERED_BODY));
    assert!(stored.flags.contains(&"read".to_owned()));
    assert_eq!(stored.reactions.len(), 1);
    assert!(!stored_ids.contains(&doomed));

    let host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
    assert_eq!(host.view.conversation.key, Some(topic()));
    assert_eq!(window_ids(&host), live_ids);
    assert!(row_text(&host, msg).contains(RERENDERED_BODY));
    assert_eq!(
        row(&host, msg).and_then(|m| m.last_edit_timestamp),
        Some(edited_at)
    );
    let pills = row(&host, msg)
        .map(|m| m.reactions.clone())
        .unwrap_or_default();
    assert_eq!(pills.len(), 1);
    assert_eq!((pills[0].emoji_code.as_str(), pills[0].count), ("1f389", 1));
    assert!(!pills[0].reacted_by_me);
    assert_eq!(poll_voters(&host, poll, "canned,0"), Some(vec![FRIEND]));
    assert_eq!(poll_voters(&host, poll, "canned,1"), Some(Vec::new()));
    assert!(model_flags(&host, msg).contains(&"read".to_owned()));
    assert!(row(&host, doomed).is_none());
    drop(host);

    assert_logs_clean(logs);
}

#[test]
fn outage_and_bad_queue_id_recover_without_gaps_or_ghosts() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seeded) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, account) = connect(&server, &data_dir, &seeded);
    let old_qid = host
        .last_queue_id(&account)
        .map(str::to_owned)
        .expect("queue");
    let before = window_ids(&host);
    let unread_before = total_unread(&host);

    // Outage: every request fails and the server forgets every queue.
    server.set_blackout(Some(Fault::Status(503)));
    server.expire_all_queues();

    // The Topic changes while the client cannot see it.
    let (edited, deleted, reacted) = (seeded[3], seeded[4], seeded[5]);
    let new_a = post(&server, &format!("<p>{OUTAGE_BODY_A}</p>"));
    let new_b = post(&server, &format!("<p>{OUTAGE_BODY_B}</p>"));
    let edited_at = unix_now();
    assert!(server.edit_message(edited, &format!("<p>{OUTAGE_EDIT}</p>"), edited_at));
    assert!(server.add_reaction_as(reacted, FRIEND, "thumbs_up", "1f44d", "unicode_emoji"));
    server.update_flags_server(&[new_a, reacted], true, "read");
    assert!(server.delete_message_server(deleted));

    // Backoff, with the cached window on screen the whole time.
    let mut blank = false;
    let backoff = poll_until(&mut host, RECOVERY_TIMEOUT, |h| {
        matches!(connection(h), ConnectionState::Backoff { .. })
    });
    assert!(backoff, "no backoff: {:?}", connection(&host));
    assert_eq!(
        window_ids(&host),
        before,
        "window changed during the outage"
    );
    let hold = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < hold {
        host.poll_once();
        blank |= host.view.conversation.messages.is_empty();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!blank, "blank window during the outage");
    println!("in backoff: {:?}", connection(&host));

    // Recovery.
    server.set_blackout(None);
    let started = Instant::now();
    let mut expected: Vec<u64> = seeded.iter().copied().filter(|id| *id != deleted).collect();
    expected.extend([new_a, new_b]);
    let mut saw_blank = false;
    let deadline = Instant::now() + RECOVERY_TIMEOUT;
    let recovered = loop {
        host.poll_once();
        saw_blank |= host.view.conversation.messages.is_empty();
        let new_qid = host.last_queue_id(&account).is_some_and(|q| q != old_qid);
        if new_qid
            && connection(&host) == ConnectionState::Connected
            && window_ids(&host) == expected
            && row_text(&host, edited).contains(OUTAGE_EDIT)
            && thumbs(&host, reacted) == Some((1, false))
            && model_flags(&host, new_a).contains(&"read".to_owned())
        {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        recovered,
        "did not converge: window {:?}, expected {expected:?}, {:?}, queue changed: {}",
        window_ids(&host),
        connection(&host),
        host.last_queue_id(&account) != Some(old_qid.as_str())
    );
    assert!(!saw_blank, "blank window during recovery");
    println!(
        "recovery after outage: {} ms",
        started.elapsed().as_millis()
    );
    let new_qid = host
        .last_queue_id(&account)
        .map(str::to_owned)
        .expect("queue");
    assert_ne!(new_qid, old_qid);

    // Zero ghosts, zero duplicates, zero gaps, and the server's edit, reaction, and reads.
    let ids = window_ids(&host);
    assert_ascending_unique(&ids, "recovered window");
    assert!(!ids.contains(&deleted), "deleted message still shown");
    assert_eq!(ids, expected);
    assert_eq!(
        row(&host, edited).and_then(|m| m.last_edit_timestamp),
        Some(edited_at)
    );
    assert!(model_flags(&host, reacted).contains(&"read".to_owned()));
    assert!(!model_flags(&host, new_b).contains(&"read".to_owned()));
    // Two seeded unreads gone (one deleted, one read), one new unread (`new_b`).
    assert_eq!(total_unread(&host), unread_before - 1);

    // Live delivery still works on the new queue.
    let after = live(
        &mut host,
        "new message after recovery",
        || {
            post(&server, &format!("<p>{AFTER_BODY}</p>"));
        },
        |h| {
            h.view
                .conversation
                .messages
                .last()
                .is_some_and(|m| m.body.plain_text().contains(AFTER_BODY))
        },
    );
    println!(
        "first live message on the new queue: {} ms",
        after.as_millis()
    );
    let live_ids = window_ids(&host);
    assert_eq!(live_ids.len(), expected.len() + 1);
    assert_ascending_unique(&live_ids, "window after recovery");

    drop(host);
    rt.block_on(server.shutdown());
    drop(rt);

    // The cache converged too: the deleted row is gone and nothing is missing.
    let rows = cached(&data_dir, &account);
    let stored_ids: Vec<u64> = rows.iter().map(|m| m.id.0).collect();
    assert_eq!(stored_ids, live_ids, "SQLite differs from the live window");
    let edited_row = rows.iter().find(|m| m.id.0 == edited).expect("edited row");
    assert!(edited_row.plain_text.contains(OUTAGE_EDIT));
    assert_eq!(edited_row.last_edit_timestamp, Some(edited_at));

    let host = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
    let cold_ids = window_ids(&host);
    assert_eq!(cold_ids, live_ids);
    assert_eq!(
        cold_ids.iter().copied().collect::<BTreeSet<_>>().len(),
        cold_ids.len()
    );
    assert!(row_text(&host, edited).contains(OUTAGE_EDIT));
    assert_eq!(
        row(&host, edited).and_then(|m| m.last_edit_timestamp),
        Some(edited_at)
    );
    assert_eq!(thumbs(&host, reacted), Some((1, false)));
    assert!(row(&host, deleted).is_none());
    drop(host);

    let out = logs.contents();
    assert!(
        out.contains("event queue expired; re-registering"),
        "capture missed the queue expiry:\n{out}"
    );
    assert_logs_clean(logs);
}
