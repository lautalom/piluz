//! M4 end to end against `zmock`: the full `AppHost` as a daily driver.
//!
//! Covers two Organizations in one host with an in-memory notifier and tray badge, the
//! virtual views and server narrow search, starring, marking a Channel read through several
//! `flags/narrow` pages, offline search over the SQLite FTS5 index, debounced
//! auto-mark-read driven by real window focus on a headless `rune::Runtime`, poll and todo
//! widgets, notifications with their suppression rules, and deep-link routing.
//!
//! Every test writes through the redacting log subscriber, and each asserts that no email,
//! API key, message or widget text, search query, or notification text reached it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use app::AppHost;
use rune::{Env, Runtime, Waker};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use zapi::{RegisterRequest, RegisterResponse, ZulipClient};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, AccountState, ActiveView, ChannelId, ConnectionState, ConversationKey, MessageId,
    UiAction, UserId, WidgetView,
};
use zplatform::{MemoryNotifier, MemorySecretStore, MemoryTrayController};

const EMAIL_A: &str = "m4.alpha@zune.test";
const API_KEY_A: &str = "M4alphaKEYq1w2e3r4t5y6u7i8o9p0AS";
const EMAIL_B: &str = "m4.bravo@zune.test";
const API_KEY_B: &str = "M4bravoKEYz9x8c7v6b5n4m3l2k1j0DF";
/// zmock's canned `general` Channel.
const CHANNEL: ChannelId = ChannelId(5);
/// zmock's canned users: the logged-in "Mock User" and "Mock Friend".
const ME: u64 = 10;
const FRIEND: u64 = 11;
const FRIEND_NAME: &str = "Mock Friend";
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const LIVE_TIMEOUT: Duration = Duration::from_secs(5);
/// Unread messages seeded for the multi-page `flags/narrow` check: more than one page of
/// 5,001 (the anchor plus `num_after`).
const BULK_UNREAD: u64 = 5_100;

/// Distinctive text these tests post or type. None of it may reach the log.
const ALPHA_BODY: &str = "m4 alpha body: lantern heron";
const BRAVO_BODY: &str = "m4 bravo body: lantern egret";
const VIEW_BODY: &str = "m4 view body: lantern stork";
const STARRED_BODY: &str = "m4 starred body: lantern crane";
const MENTION_BODY: &str = "m4 mention body: lantern ibis";
const SEARCH_TOKEN: &str = "quokkasearchtoken";
/// Words in the offline search fixtures: every one carries `FTS_WORD`, the older ones
/// `KEEP_WORD`, and a newer page of them `CAT_WORD`.
const FTS_WORD: &str = "aardvarkfts";
const KEEP_WORD: &str = "aardvarkkeep";
const CAT_WORD: &str = "aardvarkcat";
/// A Channel the account is not subscribed to, so its Topics never reach `acct.topics`.
const OTHER_CHANNEL: u64 = 77;
const SEEN_BODY: &str = "m4 seen body: lantern rail";
const POLL_QUESTION: &str = "m4 poll question: lantern dinner";
const POLL_OPTIONS: [&str; 2] = ["lantern tacos", "lantern soup"];
const POLL_ADDED: &str = "lantern noodles";
const TODO_TITLE: &str = "m4 todo title: lantern trip";
const TODO_CANNED: &str = "lantern tickets";
const TODO_ADDED: &str = "lantern venue";
const DM_BODY: &str = "m4 dm body: lantern plover";
const GENERAL_CHAT_BODY: &str = "m4 general chat body: lantern swift";
const QUIET_BODY: &str = "m4 quiet body: lantern wren";
const SUPPRESSED_BODY: &str = "m4 suppressed body: lantern finch";
const TEXT_SNIPPETS: &[&str] = &[
    ALPHA_BODY,
    BRAVO_BODY,
    VIEW_BODY,
    STARRED_BODY,
    MENTION_BODY,
    SEARCH_TOKEN,
    "aardvark",
    SEEN_BODY,
    POLL_QUESTION,
    POLL_ADDED,
    TODO_TITLE,
    TODO_CANNED,
    TODO_ADDED,
    DM_BODY,
    GENERAL_CHAT_BODY,
    QUIET_BODY,
    SUPPRESSED_BODY,
    "lantern",
    "channel:general",
    // Notification text.
    "New message from",
    "New direct message",
    "general chat",
    "piluz://",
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
/// threads and from every test land in one buffer.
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

/// Fails when the log holds credentials, posted or typed text, search queries, notification
/// text, deep links, or any of `paths`.
fn assert_logs_clean(logs: &SharedBuf, paths: &[&Path]) {
    let out = logs.contents();
    assert!(
        out.contains("organization added"),
        "capture missed the run:\n{out}"
    );
    for forbidden in [
        EMAIL_A,
        EMAIL_B,
        API_KEY_A,
        API_KEY_B,
        "Authorization",
        "Basic ",
    ] {
        assert!(!out.contains(forbidden), "{forbidden:?} leaked:\n{out}");
    }
    for snippet in TEXT_SNIPPETS.iter().chain(POLL_OPTIONS.iter()) {
        assert!(!out.contains(snippet), "{snippet:?} leaked:\n{out}");
    }
    for path in paths {
        let path = path.to_string_lossy();
        assert!(!out.contains(path.as_ref()), "local path leaked:\n{out}");
    }
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime")
}

fn mock_config(email: &str, api_key: &str) -> MockConfig {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.username = email.to_owned();
    config.api_key = api_key.to_owned();
    config.poll_wait = Duration::from_millis(500);
    config
}

fn spawn(rt: &tokio::runtime::Runtime, email: &str, api_key: &str) -> MockServer {
    rt.block_on(MockServer::spawn(mock_config(email, api_key)))
        .expect("zmock starts")
}

fn noop_waker() -> Waker {
    Arc::new(|| {})
}

fn html(text: &str) -> String {
    format!("<p>{text}</p>")
}

fn topic(name: &str) -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, name)
}

fn dm() -> ConversationKey {
    ConversationKey::direct_message([UserId(ME), UserId(FRIEND)])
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

/// Polls for `duration` regardless of state.
fn poll_for(host: &mut AppHost, duration: Duration) {
    poll_until(host, duration, |_| false);
}

fn push(host: &mut AppHost, action: UiAction) {
    host.view.pending_actions.push(action);
}

fn account<'a>(host: &'a AppHost, id: &AccountId) -> &'a AccountState {
    host.app_state.account(id).expect("account")
}

fn active(host: &AppHost) -> &AccountState {
    host.app_state.active().expect("active account")
}

/// A host with an in-memory notifier and tray, its runtime started.
fn host_with_platform(data_dir: &Path) -> (AppHost, MemoryNotifier, MemoryTrayController) {
    let notifier = MemoryNotifier::new();
    let tray = MemoryTrayController::new();
    let mut host = AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()))
        .with_notifier(Arc::new(notifier.clone()))
        .with_tray(Box::new(tray.clone()));
    host.start_runtime(Some(noop_waker()));
    (host, notifier, tray)
}

/// Signs in to `server` through the login form and waits until the new Account is
/// connected, registered, and showing its newest Topic. Returns the new Account's ID.
fn login(host: &mut AppHost, server: &MockServer, email: &str, api_key: &str) -> AccountId {
    let before = host.app_state.accounts.len();
    host.view.login.open = true;
    let form = &mut host.view.login;
    form.realm_url.replace_text(server.url().as_str());
    form.email.replace_text(email);
    form.api_key.replace_text(api_key);
    let submission = form.submission().expect("form complete");
    form.submitting = true;
    host.view.pending_login = Some(submission);
    let ready = poll_until(host, SETUP_TIMEOUT, |h| {
        h.app_state.accounts.len() == before + 1
            && h.app_state.active_account.as_ref().is_some_and(|id| {
                let a = account(h, id);
                a.connection == ConnectionState::Connected
                    && h.last_queue_id(id).is_some()
                    && a.active_view.is_some()
                    && !a.messages.is_awaiting_resync()
            })
    });
    assert!(
        ready,
        "sync did not finish: login error {:?}",
        host.view.login.error
    );
    host.app_state.active_account.clone().expect("new account")
}

/// A fresh `/register` snapshot from `server`, with its queue deleted at once.
fn fresh_register(rt: &tokio::runtime::Runtime, server: &MockServer) -> RegisterResponse {
    rt.block_on(async {
        let client = ZulipClient::new(server.credentials()).expect("client");
        let reg = client
            .register(&RegisterRequest::default())
            .await
            .expect("register");
        client.delete_queue(&reg.queue_id).await.expect("delete");
        reg
    })
}

fn server_unread_count(rt: &tokio::runtime::Runtime, server: &MockServer) -> u64 {
    fresh_register(rt, server)
        .unread_msgs
        .map(|u| u.count)
        .unwrap_or_default()
}

fn feed_ids(host: &AppHost) -> Vec<MessageId> {
    active(host).feed_messages.iter().map(|m| m.id).collect()
}

/// Opens `view` (or runs `action`) and waits for the feed's first page.
fn load_feed(host: &mut AppHost, action: UiAction) {
    push(host, action);
    let loaded = poll_until(host, LIVE_TIMEOUT, |h| {
        let a = active(h);
        a.active_view.is_some() && !a.feed_loading
    });
    assert!(loaded, "feed did not load");
}

#[test]
fn two_organizations_keep_their_own_unreads_and_the_badge_sums_them() {
    let logs = log_capture();
    let rt = tokio_rt();
    let alpha = spawn(&rt, EMAIL_A, API_KEY_A);
    let bravo = spawn(&rt, EMAIL_B, API_KEY_B);
    // zmock starts with one unread message (102); each server gets more of its own.
    let alpha_extra = [
        alpha.post_as(
            FRIEND,
            FRIEND_NAME,
            CHANNEL.0,
            "alpha",
            &html(ALPHA_BODY),
            &[],
        ),
        alpha.post_as(
            FRIEND,
            FRIEND_NAME,
            CHANNEL.0,
            "alpha",
            &html(ALPHA_BODY),
            &[],
        ),
    ];
    bravo.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "bravo",
        &html(BRAVO_BODY),
        &[],
    );
    let data = tempfile::tempdir().expect("tempdir");
    let (mut host, _notifier, tray) = host_with_platform(data.path());

    let a = login(&mut host, &alpha, EMAIL_A, API_KEY_A);
    let b = login(&mut host, &bravo, EMAIL_B, API_KEY_B);
    assert_ne!(a, b);
    assert_eq!(host.app_state.active_account, Some(b.clone()));
    assert_eq!(account(&host, &a).unread.total_unread_count(), 3);
    assert_eq!(account(&host, &b).unread.total_unread_count(), 2);
    assert_eq!(tray.current(), Some(5), "badge: {:?}", tray.changes());

    push(&mut host, UiAction::SelectAccount(a.clone()));
    host.poll_once();
    assert_eq!(host.app_state.active_account, Some(a.clone()));
    assert_eq!(host.view.status.total_unread, 5);
    assert_eq!(
        host.view.conversation.key,
        account(&host, &a).active_conversation
    );

    // A live message in the background Organization moves only its count and the badge.
    bravo.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "bravo",
        &html(BRAVO_BODY),
        &[],
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        account(h, &b).unread.total_unread_count() == 3
    }));
    assert_eq!(account(&host, &a).unread.total_unread_count(), 3);
    assert_eq!(tray.current(), Some(6));

    // Another client reads two messages in the active Organization.
    alpha.update_flags_server(&alpha_extra, true, "read");
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        account(h, &a).unread.total_unread_count() == 1
    }));
    assert_eq!(account(&host, &b).unread.total_unread_count(), 3);
    assert_eq!(tray.current(), Some(4));
    assert_eq!(tray.changes().last(), Some(&4));

    drop(host);
    assert_logs_clean(logs, &[data.path()]);
}

#[test]
fn virtual_views_search_star_and_mark_channel_read() {
    let logs = log_capture();
    let rt = tokio_rt();
    let server = spawn(&rt, EMAIL_A, API_KEY_A);
    for n in 0..BULK_UNREAD {
        let mut message =
            zmock::channel_message(2_000 + n, CHANNEL.0, "general", "bulk", "bulk unread");
        message["flags"] = serde_json::json!([]);
        server.add_message(message);
    }
    // Offline search fixtures, all read. The first sits in a Channel the sidebar never lists.
    let read_message = |id: u64, channel: u64, topic: &str, text: String| {
        let mut message = zmock::channel_message(id, channel, "general", topic, &text);
        message["flags"] = serde_json::json!(["read"]);
        server.add_message(message);
    };
    read_message(
        8_000,
        OTHER_CHANNEL,
        "elsewhere",
        format!("{FTS_WORD} {KEEP_WORD} red fox notes"),
    );
    read_message(
        8_001,
        CHANNEL.0,
        "fts",
        format!("{FTS_WORD} {KEEP_WORD} fox red"),
    );
    read_message(
        8_002,
        CHANNEL.0,
        "fts",
        format!("{FTS_WORD} {KEEP_WORD} no"),
    );
    // A full page of newer matches that a negation must drop before the LIMIT applies.
    for n in 0..u64::from(zmodel::HISTORY_PAGE) {
        read_message(
            8_010 + n,
            CHANNEL.0,
            "fts",
            format!("{FTS_WORD} {CAT_WORD} cat"),
        );
    }
    let plain = server.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "views",
        &html(VIEW_BODY),
        &[],
    );
    let starred = server.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "views",
        &html(STARRED_BODY),
        &["read", "starred"],
    );
    let mention = server.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "views",
        &html(MENTION_BODY),
        &["mentioned"],
    );
    let token = server.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "search",
        &html(&format!("find the {SEARCH_TOKEN} here")),
        &["read"],
    );
    let data = tempfile::tempdir().expect("tempdir");
    let (mut host, _, _) = host_with_platform(data.path());
    let id = login(&mut host, &server, EMAIL_A, API_KEY_A);
    let unread_at_start = account(&host, &id).unread.total_unread_count();
    assert!(unread_at_start > usize::try_from(BULK_UNREAD).unwrap_or(0));

    // Unread view: unread Conversations, the mention flagged.
    push(&mut host, UiAction::OpenView(ActiveView::Unread));
    host.poll_once();
    assert_eq!(active(&host).active_view, Some(ActiveView::Unread));
    assert!(
        host.view
            .unread_rows
            .iter()
            .any(|r| r.conversation == topic("views") && r.has_mention),
        "unread rows: {}",
        host.view.unread_rows.len()
    );
    assert!(
        host.view
            .unread_rows
            .iter()
            .any(|r| r.conversation == topic("bulk"))
    );

    load_feed(&mut host, UiAction::OpenView(ActiveView::CombinedFeed));
    let ids = feed_ids(&host);
    for want in [plain, starred, mention, token] {
        assert!(ids.contains(&MessageId(want)), "combined feed lacks {want}");
    }

    load_feed(&mut host, UiAction::OpenView(ActiveView::Starred));
    assert_eq!(feed_ids(&host), vec![MessageId(starred)]);

    load_feed(&mut host, UiAction::OpenView(ActiveView::Mentions));
    assert_eq!(feed_ids(&host), vec![MessageId(mention)]);

    // Server narrow search.
    load_feed(&mut host, UiAction::Search("channel:general".to_owned()));
    assert!(!active(&host).search_is_local);
    let ids = feed_ids(&host);
    assert!(ids.contains(&MessageId(token)) && ids.contains(&MessageId(plain)));
    assert!(
        active(&host)
            .feed_messages
            .iter()
            .all(|m| matches!(&m.conversation, ConversationKey::ChannelTopic { channel_id, .. } if *channel_id == CHANNEL))
    );
    load_feed(&mut host, UiAction::Search("is:starred".to_owned()));
    assert_eq!(feed_ids(&host), vec![MessageId(starred)]);
    load_feed(&mut host, UiAction::Search(SEARCH_TOKEN.to_owned()));
    assert_eq!(feed_ids(&host), vec![MessageId(token)]);
    assert!(!active(&host).search_is_local);
    // These server searches cache the offline fixtures.
    load_feed(&mut host, UiAction::Search(KEEP_WORD.to_owned()));
    assert_eq!(
        feed_ids(&host),
        vec![MessageId(8_000), MessageId(8_001), MessageId(8_002)]
    );
    load_feed(&mut host, UiAction::Search(CAT_WORD.to_owned()));
    assert_eq!(feed_ids(&host).len(), zmodel::HISTORY_PAGE as usize);

    // Starring updates the Starred view, through the server's flag event.
    push(&mut host, UiAction::ToggleStar(MessageId(plain)));
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        active(h).starred_ids.contains(&MessageId(plain))
    }));
    // The star shows before `POST /messages/flags` lands, and the Starred feed comes from the
    // server.
    let deadline = Instant::now() + LIVE_TIMEOUT;
    let mut server_starred = false;
    while !server_starred && Instant::now() < deadline {
        poll_for(&mut host, Duration::from_millis(20));
        server_starred = fresh_register(&rt, &server)
            .starred_messages
            .unwrap_or_default()
            .contains(&plain);
    }
    assert!(server_starred, "server never starred {plain}");
    load_feed(&mut host, UiAction::OpenView(ActiveView::Starred));
    assert_eq!(feed_ids(&host), vec![MessageId(plain), MessageId(starred)]);
    assert_eq!(
        fresh_register(&rt, &server).unread_msgs.map(|u| u.count),
        Some(u64::try_from(unread_at_start).unwrap_or(0))
    );

    // Marking the Channel read takes more than one `flags/narrow` page.
    push(&mut host, UiAction::MarkChannelRead(CHANNEL));
    host.poll_once();
    assert_eq!(account(&host, &id).unread.channel_unread_count(CHANNEL), 0);
    let mut server_unread = u64::MAX;
    let cleared = (0..200).any(|_| {
        poll_for(&mut host, Duration::from_millis(50));
        server_unread = server_unread_count(&rt, &server);
        server_unread == 0
    });
    assert!(cleared, "server still has {server_unread} unread");
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        account(h, &id).unread.total_unread_count() == 0
    }));
    assert_eq!(account(&host, &id).write_error, None);

    // Offline, search falls back to the local FTS5 index.
    server.set_blackout(Some(Fault::Status(503)));
    assert!(poll_until(&mut host, SETUP_TIMEOUT, |h| {
        matches!(active(h).connection, ConnectionState::Backoff { .. })
    }));
    push(&mut host, UiAction::Search(SEARCH_TOKEN.to_owned()));
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        let a = active(h);
        a.search_is_local && !a.feed_loading
    }));
    assert_eq!(feed_ids(&host), vec![MessageId(token)]);
    assert!(host.view.search_is_local);
    push(&mut host, UiAction::Search(format!("{SEARCH_TOKEN} -here")));
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        let a = active(h);
        a.search_is_local && !a.feed_loading
    }));
    assert!(feed_ids(&host).is_empty(), "negated word ignored offline");

    let search_offline = |host: &mut AppHost, query: String| -> Vec<MessageId> {
        push(host, UiAction::Search(query));
        assert!(poll_until(host, LIVE_TIMEOUT, |h| {
            let a = active(h);
            a.search_is_local && !a.feed_loading
        }));
        feed_ids(host)
    };
    // A quoted phrase needs its words adjacent and in order. The hit is in a Conversation
    // the sidebar does not list.
    assert!(
        !active(&host)
            .topics
            .values()
            .flatten()
            .any(|t| t.name == "elsewhere"),
        "the unsubscribed Topic reached the sidebar"
    );
    assert_eq!(
        search_offline(&mut host, format!("{FTS_WORD} \"red fox\"")),
        vec![MessageId(8_000)]
    );
    // The negation applies before the page limit: a full page of newer matches holds "cat".
    assert_eq!(
        search_offline(&mut host, format!("{FTS_WORD} -cat")),
        vec![MessageId(8_000), MessageId(8_001), MessageId(8_002)]
    );
    // A negated word drops only whole tokens: "notes" survives `-no`.
    assert_eq!(
        search_offline(&mut host, format!("{KEEP_WORD} -no")),
        vec![MessageId(8_000), MessageId(8_001)]
    );

    drop(host);
    assert_logs_clean(logs, &[data.path()]);
}

/// One UI round on the runtime: the host poll, then a frame.
fn pump(rt: &mut Runtime<AppHost>) {
    rt.update(|host, _tx| {
        host.poll_once();
    });
    rt.frame(1.0 / 60.0);
}

fn pump_until(
    rt: &mut Runtime<AppHost>,
    timeout: Duration,
    done: impl Fn(&AppHost) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        pump(rt);
        if done(&rt.state) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn pump_for(rt: &mut Runtime<AppHost>, duration: Duration) {
    pump_until(rt, duration, |_| false);
}

/// A host whose runtime fires `wakes` whenever it wants a poll, as the real event loop's
/// waker does.
fn woken_host(data_dir: &Path) -> (AppHost, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let mut host = AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()));
    host.start_runtime(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    (host, rx)
}

/// zmock with a minute-long event poll, so an idle host gets no heartbeat wakes and only
/// its own timers wake it.
fn spawn_quiet(rt: &tokio::runtime::Runtime, email: &str, api_key: &str) -> MockServer {
    let mut config = mock_config(email, api_key);
    config.poll_wait = Duration::from_secs(60);
    rt.block_on(MockServer::spawn(config))
        .expect("zmock starts")
}

/// Runs the UI like the real event loop: sleep until the host's waker fires, then poll the
/// host and draw a frame. Returns whether `done` held before `timeout`.
fn run_woken_until(
    rt: &mut Runtime<AppHost>,
    wakes: &mpsc::Receiver<()>,
    timeout: Duration,
    done: impl Fn(&AppHost) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if done(&rt.state) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if wakes.recv_timeout(left).is_err() {
            return done(&rt.state);
        }
        while wakes.try_recv().is_ok() {}
        pump(rt);
    }
}

/// The message IDs a fresh `/register` on `server` reports unread in Channels.
fn server_unread_ids(rt: &tokio::runtime::Runtime, server: &MockServer) -> Vec<u64> {
    fresh_register(rt, server)
        .unread_msgs
        .iter()
        .flat_map(|u| u.streams.iter())
        .flat_map(|s| s.unread_message_ids.iter().copied())
        .collect()
}

/// Waits until the server reports none of `ids` unread.
fn wait_server_read(rt: &tokio::runtime::Runtime, server: &MockServer, ids: &[u64]) {
    let deadline = Instant::now() + LIVE_TIMEOUT;
    loop {
        let unread = server_unread_ids(rt, server);
        let left: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| unread.contains(id))
            .collect();
        if left.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "{left:?} unread on the server");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Messages posted to the "seen" Topic: more than one screen, so the oldest start off it.
const SEEN_COUNT: usize = 30;

fn post_seen(server: &MockServer) -> u64 {
    server.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "seen",
        &html(SEEN_BODY),
        &[],
    )
}

#[test]
fn auto_mark_read_waits_for_focus_and_the_debounce() {
    let logs = log_capture();
    let rt = tokio_rt();
    let server = spawn_quiet(&rt, EMAIL_A, API_KEY_A);
    let seen: Vec<u64> = (0..SEEN_COUNT).map(|_| post_seen(&server)).collect();
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, wakes) = woken_host(&data_dir);
    let id = login(&mut host, &server, EMAIL_A, API_KEY_A);
    assert_eq!(host.view.conversation.key, Some(topic("seen")));
    host.set_seen_debounce(Duration::from_millis(40));
    let unread_in_topic = |h: &AppHost| account(h, &id).unread.topic_unread_count(CHANNEL, "seen");
    assert_eq!(unread_in_topic(&host), SEEN_COUNT);

    let mut ui = Runtime::new(host, app::view, (1100.0, 760.0), Env::new(true, 1.0));
    for _ in 0..12 {
        ui.settle_all();
        ui.frame(1.0 / 60.0);
    }
    // On screen but unfocused: nothing is marked read.
    pump_for(&mut ui, Duration::from_millis(200));
    assert_eq!(
        unread_in_topic(&ui.state),
        SEEN_COUNT,
        "marked read while unfocused"
    );
    while wakes.try_recv().is_ok() {}

    // From here the host is polled only when its waker fires. Focus re-queues the rows on
    // screen; the debounce timer wakes the host to mark them read.
    let focused_at = Instant::now();
    ui.window_focus(true);
    ui.frame(1.0 / 60.0);
    assert!(
        run_woken_until(&mut ui, &wakes, LIVE_TIMEOUT, |h| unread_in_topic(h)
            < SEEN_COUNT),
        "focused rows not marked read"
    );
    let waited = focused_at.elapsed();
    assert!(
        waited >= Duration::from_millis(40),
        "marked before the debounce: {waited:?}"
    );
    let off_screen = unread_in_topic(&ui.state);
    assert!(off_screen > 0, "every row fit on one screen");
    let on_screen = &seen[off_screen..];
    wait_server_read(&rt, &server, on_screen);

    // A live message arriving at the bottom of the open, focused Conversation.
    let live = post_seen(&server);
    assert!(
        run_woken_until(&mut ui, &wakes, LIVE_TIMEOUT, |h| {
            h.view
                .conversation
                .messages
                .iter()
                .any(|m| m.id == MessageId(live))
                && unread_in_topic(h) == off_screen
        }),
        "live message not marked read: {} unread",
        unread_in_topic(&ui.state)
    );
    wait_server_read(&rt, &server, &[live]);

    // A message arriving while the window is in the background stays unread.
    ui.window_focus(false);
    ui.frame(1.0 / 60.0);
    let late = post_seen(&server);
    assert!(run_woken_until(&mut ui, &wakes, LIVE_TIMEOUT, |h| {
        h.view
            .conversation
            .messages
            .iter()
            .any(|m| m.id == MessageId(late))
    }));
    pump_for(&mut ui, Duration::from_millis(200));
    assert_eq!(unread_in_topic(&ui.state), off_screen + 1);

    // Turned off, focus no longer marks anything.
    ui.state
        .view
        .pending_actions
        .push(UiAction::SetAutoMarkRead(false));
    pump(&mut ui);
    assert!(!account(&ui.state, &id).auto_mark_read);
    ui.window_focus(true);
    ui.frame(1.0 / 60.0);
    pump_for(&mut ui, Duration::from_millis(200));
    assert_eq!(
        unread_in_topic(&ui.state),
        off_screen + 1,
        "marked read with the setting off"
    );

    // Turned back on, the rows on screen are queued during that poll and the timer marks
    // them read.
    while wakes.try_recv().is_ok() {}
    ui.state
        .view
        .pending_actions
        .push(UiAction::SetAutoMarkRead(true));
    pump(&mut ui);
    assert!(
        run_woken_until(&mut ui, &wakes, LIVE_TIMEOUT, |h| unread_in_topic(h)
            == off_screen),
        "turning the setting on did not mark the late message"
    );
    wait_server_read(&rt, &server, &[late]);

    // Scrolling up brings the older rows on screen, one wheel step and frame at a time; no
    // poll runs until the debounce timer wakes the host.
    let at = ui.find("messages").expect("message list");
    ui.pointer_move(at.0, at.1);
    for _ in 0..40 {
        ui.wheel(at.0, at.1, 120.0);
        ui.frame(1.0 / 60.0);
    }
    assert!(
        run_woken_until(&mut ui, &wakes, LIVE_TIMEOUT, |h| unread_in_topic(h) == 0),
        "scrolled rows not marked read: {} unread",
        unread_in_topic(&ui.state)
    );
    wait_server_read(&rt, &server, &seen);

    // The setting survives a restart.
    ui.state
        .view
        .pending_actions
        .push(UiAction::SetAutoMarkRead(false));
    pump(&mut ui);
    drop(ui);
    let restarted = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
    assert!(!account(&restarted, &id).auto_mark_read);
    assert!(!restarted.view.auto_mark_read);
    drop(restarted);
    assert_logs_clean(logs, &[&data_dir]);
}

/// Polls the host without drawing, so no row can be seen and queued again.
fn poll_only_for(rt: &mut Runtime<AppHost>, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        rt.update(|host, _tx| {
            host.poll_once();
        });
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn pending_marks_are_dropped_on_blur_toggle_and_account_switch() {
    const DEBOUNCE: Duration = Duration::from_millis(400);
    const PAST_DEBOUNCE: Duration = Duration::from_millis(900);
    let logs = log_capture();
    let rt = tokio_rt();
    let alpha = spawn(&rt, EMAIL_A, API_KEY_A);
    let bravo = spawn(&rt, EMAIL_B, API_KEY_B);
    // Both servers hand out the same IDs, so A's three unread messages share their IDs with
    // B's first three. B has two more, so its Conversation draws differently from A's.
    let alpha_seen: Vec<u64> = (0..3).map(|_| post_seen(&alpha)).collect();
    let bravo_seen: Vec<u64> = (0..5).map(|_| post_seen(&bravo)).collect();
    assert_eq!(alpha_seen, bravo_seen[..3]);
    let data = tempfile::tempdir().expect("tempdir");
    let (mut host, _, _) = host_with_platform(data.path());
    let a = login(&mut host, &alpha, EMAIL_A, API_KEY_A);
    let b = login(&mut host, &bravo, EMAIL_B, API_KEY_B);
    push(&mut host, UiAction::SelectAccount(a.clone()));
    host.poll_once();
    assert_eq!(host.view.conversation.key, Some(topic("seen")));
    host.set_seen_debounce(DEBOUNCE);
    let unread =
        |h: &AppHost, id: &AccountId| account(h, id).unread.topic_unread_count(CHANNEL, "seen");

    let mut ui = Runtime::new(host, app::view, (1100.0, 760.0), Env::new(true, 1.0));
    for _ in 0..12 {
        ui.settle_all();
        ui.frame(1.0 / 60.0);
    }

    // Blurring mid-debounce drops the queued marks.
    ui.window_focus(true);
    pump(&mut ui);
    ui.window_focus(false);
    pump_for(&mut ui, PAST_DEBOUNCE);
    assert_eq!(unread(&ui.state, &a), 3, "marked read after a blur");

    // Turning auto-mark-read off mid-debounce drops them too.
    ui.window_focus(true);
    pump(&mut ui);
    ui.state
        .view
        .pending_actions
        .push(UiAction::SetAutoMarkRead(false));
    pump_for(&mut ui, PAST_DEBOUNCE);
    assert_eq!(unread(&ui.state, &a), 3, "marked read after turning it off");

    // Turn it back on in the background, so nothing is queued.
    ui.window_focus(false);
    ui.state
        .view
        .pending_actions
        .push(UiAction::SetAutoMarkRead(true));
    pump_for(&mut ui, PAST_DEBOUNCE);
    assert!(account(&ui.state, &a).auto_mark_read);
    assert_eq!(unread(&ui.state, &a), 3);

    // Account A's marks are pending when the user switches to B. Neither B's message with the
    // same ID nor, on switching back, A's messages are marked by the stale queue.
    ui.window_focus(true);
    pump(&mut ui);
    ui.state
        .view
        .pending_actions
        .push(UiAction::SelectAccount(b.clone()));
    poll_only_for(&mut ui, PAST_DEBOUNCE);
    assert_eq!(ui.state.app_state.active_account, Some(b.clone()));
    assert_eq!(unread(&ui.state, &b), 5, "A's pending marks reached B");
    ui.state
        .view
        .pending_actions
        .push(UiAction::SelectAccount(a.clone()));
    poll_only_for(&mut ui, PAST_DEBOUNCE);
    assert_eq!(ui.state.app_state.active_account, Some(a.clone()));
    assert_eq!(
        unread(&ui.state, &a),
        3,
        "stale marks fired on returning to A"
    );

    // The same, with A's rows still in the view's queue when the switch happens, as when a
    // frame queued them after the host's last poll.
    pump(&mut ui);
    ui.state
        .view
        .pending_seen_messages
        .extend(alpha_seen.iter().copied().map(MessageId));
    ui.state
        .view
        .pending_actions
        .push(UiAction::SelectAccount(b.clone()));
    poll_only_for(&mut ui, PAST_DEBOUNCE);
    assert_eq!(unread(&ui.state, &b), 5, "A's queued rows were marked in B");
    ui.state
        .view
        .pending_actions
        .push(UiAction::SelectAccount(a.clone()));
    poll_only_for(&mut ui, PAST_DEBOUNCE);
    assert_eq!(
        unread(&ui.state, &a),
        3,
        "stale marks fired on returning to A"
    );

    let alpha_unread = server_unread_ids(&rt, &alpha);
    let bravo_unread = server_unread_ids(&rt, &bravo);
    for id in &alpha_seen {
        assert!(alpha_unread.contains(id), "{id} read on server A");
        assert!(bravo_unread.contains(id), "{id} read on server B");
    }

    // Control: drawn normally, A's rows are marked read once the window is focused on A.
    ui.window_focus(false);
    ui.state
        .view
        .pending_actions
        .push(UiAction::SelectAccount(b.clone()));
    for _ in 0..3 {
        pump(&mut ui);
    }
    ui.state
        .view
        .pending_actions
        .push(UiAction::SelectAccount(a.clone()));
    for _ in 0..3 {
        pump(&mut ui);
    }
    ui.window_focus(true);
    assert!(
        pump_until(&mut ui, LIVE_TIMEOUT, |h| unread(h, &a) == 0),
        "focused rows on A not marked read"
    );
    assert_eq!(unread(&ui.state, &b), 5);
    drop(ui);
    assert_logs_clean(logs, &[data.path()]);
}

fn widget(host: &AppHost, id: u64) -> Option<WidgetView> {
    active(host)
        .messages
        .get(MessageId(id))
        .and_then(|m| m.widget.clone())
}

fn poll_view(host: &AppHost, id: u64) -> Option<zmodel::PollView> {
    match widget(host, id)? {
        WidgetView::Poll(poll) => Some(poll),
        WidgetView::Todo(_) => None,
    }
}

fn todo_view(host: &AppHost, id: u64) -> Option<zmodel::TodoView> {
    match widget(host, id)? {
        WidgetView::Todo(todo) => Some(todo),
        WidgetView::Poll(_) => None,
    }
}

fn voters(host: &AppHost, id: u64, key: &str) -> Vec<UserId> {
    poll_view(host, id)
        .and_then(|p| p.options.into_iter().find(|o| o.key == key))
        .map(|o| o.voter_ids)
        .unwrap_or_default()
}

#[test]
fn poll_and_todo_widgets_round_trip_and_survive_a_restart() {
    let logs = log_capture();
    let rt = tokio_rt();
    let server = spawn(&rt, EMAIL_A, API_KEY_A);
    let poll = server.post_as(FRIEND, FRIEND_NAME, CHANNEL.0, "widgets", "", &["read"]);
    let init = serde_json::json!({
        "widget_type": "poll",
        "extra_data": {"question": POLL_QUESTION, "options": POLL_OPTIONS},
    });
    server
        .append_submessage_as(poll, FRIEND, "widget", &init.to_string())
        .expect("poll init");
    let todo = server.post_as(FRIEND, FRIEND_NAME, CHANNEL.0, "widgets", "", &["read"]);
    let init = serde_json::json!({
        "widget_type": "todo",
        "extra_data": {"task_list_title": TODO_TITLE, "tasks": [{"task": TODO_CANNED, "desc": ""}]},
    });
    server
        .append_submessage_as(todo, FRIEND, "widget", &init.to_string())
        .expect("todo init");
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, _, _) = host_with_platform(&data_dir);
    login(&mut host, &server, EMAIL_A, API_KEY_A);
    assert_eq!(host.view.conversation.key, Some(topic("widgets")));
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        poll_view(h, poll).is_some() && todo_view(h, todo).is_some()
    }));

    let started = Instant::now();
    push(
        &mut host,
        UiAction::PollVote {
            message_id: MessageId(poll),
            option_key: "canned,0".to_owned(),
        },
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        voters(h, poll, "canned,0") == [UserId(ME)]
    }));
    println!("poll vote: {} ms", started.elapsed().as_millis());

    push(
        &mut host,
        UiAction::PollAddOption {
            message_id: MessageId(poll),
            option_text: POLL_ADDED.to_owned(),
        },
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        poll_view(h, poll).is_some_and(|p| p.options.iter().any(|o| o.text == POLL_ADDED))
    }));
    let added_key = poll_view(&host, poll)
        .and_then(|p| p.options.into_iter().find(|o| o.text == POLL_ADDED))
        .map(|o| o.key)
        .expect("added option");
    assert!(added_key.starts_with(&format!("{ME},")), "{added_key}");

    push(
        &mut host,
        UiAction::TodoAddTask {
            message_id: MessageId(todo),
            task: TODO_ADDED.to_owned(),
            desc: String::new(),
        },
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        todo_view(h, todo).is_some_and(|t| t.tasks.iter().any(|k| k.task == TODO_ADDED))
    }));
    push(
        &mut host,
        UiAction::TodoToggleTask {
            message_id: MessageId(todo),
            task_key: "0,canned".to_owned(),
        },
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        todo_view(h, todo)
            .is_some_and(|t| t.tasks.iter().any(|k| k.key == "0,canned" && k.completed))
    }));

    // Another participant's vote replays live.
    let vote = serde_json::json!({"type": "vote", "key": "canned,1", "vote": 1});
    server
        .append_submessage_as(poll, FRIEND, "widget", &vote.to_string())
        .expect("friend vote");
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        voters(h, poll, "canned,1") == [UserId(FRIEND)]
    }));
    assert_eq!(active(&host).write_error, None);
    drop(host);

    // The cached submessages rebuild both widgets offline.
    let restarted = AppHost::new_offline(data_dir.clone(), Arc::new(MemorySecretStore::new()));
    assert_eq!(restarted.view.conversation.key, Some(topic("widgets")));
    assert_eq!(voters(&restarted, poll, "canned,0"), [UserId(ME)]);
    assert_eq!(voters(&restarted, poll, "canned,1"), [UserId(FRIEND)]);
    assert!(
        poll_view(&restarted, poll).is_some_and(|p| p.options.iter().any(|o| o.text == POLL_ADDED))
    );
    let tasks = todo_view(&restarted, todo).expect("todo").tasks;
    assert!(tasks.iter().any(|k| k.key == "0,canned" && k.completed));
    assert!(tasks.iter().any(|k| k.task == TODO_ADDED && !k.completed));
    let rows = &restarted.view.conversation.messages;
    assert!(
        rows.iter()
            .any(|r| r.id == MessageId(poll) && r.widget.is_some())
    );
    drop(restarted);
    assert_logs_clean(logs, &[&data_dir]);
}

#[test]
fn notifications_respect_focus_and_deep_links_route_across_accounts() {
    let logs = log_capture();
    let rt = tokio_rt();
    let alpha = spawn(&rt, EMAIL_A, API_KEY_A);
    let bravo = spawn(&rt, EMAIL_B, API_KEY_B);
    let data = tempfile::tempdir().expect("tempdir");
    let (mut host, notifier, _) = host_with_platform(data.path());
    let a = login(&mut host, &alpha, EMAIL_A, API_KEY_A);
    let b = login(&mut host, &bravo, EMAIL_B, API_KEY_B);
    assert_eq!(host.app_state.active_account, Some(b.clone()));
    assert!(notifier.is_empty());

    // Unfocused: a Direct Message in the background Organization notifies, without its text.
    let dm_id = alpha.post_dm_as(FRIEND, FRIEND_NAME, &[ME], &html(DM_BODY), &[]);
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |_| notifier.len() == 1));
    let sent = notifier.sent();
    let dm_link = format!("piluz://conversation/{}/dm/{ME},{FRIEND}", a.0);
    assert_eq!(sent[0].title, format!("Piluz Mock: {FRIEND_NAME}"));
    assert_eq!(
        sent[0].body,
        format!("New direct message from {FRIEND_NAME}")
    );
    assert_eq!(sent[0].deep_link.as_deref(), Some(dm_link.as_str()));
    assert_eq!(sent[0].tag, sent[0].deep_link);
    assert!(account(&host, &a).unread.is_unread(MessageId(dm_id)));

    // A mention in Zulip's empty "general chat" Topic links to `.../topic/`.
    alpha.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "",
        &html(GENERAL_CHAT_BODY),
        &["mentioned"],
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |_| notifier.len() == 2));
    let general = notifier.sent().pop().expect("mention notification");
    let general_link = format!("piluz://conversation/{}/channel/{}/topic/", a.0, CHANNEL.0);
    assert_eq!(general.title, "Piluz Mock: #general › general chat");
    assert_eq!(general.body, format!("New message from {FRIEND_NAME}"));
    assert_eq!(general.deep_link.as_deref(), Some(general_link.as_str()));

    // A plain Channel message does not notify.
    let quiet = alpha.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "quiet",
        &html(QUIET_BODY),
        &[],
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        account(h, &a).unread.is_unread(MessageId(quiet))
    }));
    poll_for(&mut host, Duration::from_millis(100));
    assert_eq!(notifier.len(), 2);
    for req in notifier.sent() {
        for text in [DM_BODY, GENERAL_CHAT_BODY, QUIET_BODY] {
            assert!(!req.title.contains(text) && !req.body.contains(text));
        }
    }

    // The click opens the Conversation in the other Account.
    assert!(host.handle_deep_link(&general_link));
    assert_eq!(host.app_state.active_account, Some(a.clone()));
    assert_eq!(
        account(&host, &a).active_view,
        Some(ActiveView::Conversation(topic("")))
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        h.view.conversation.key == Some(topic(""))
            && h.view
                .conversation
                .messages
                .iter()
                .any(|m| m.body.plain_text().contains(GENERAL_CHAT_BODY))
    }));
    assert!(!host.handle_deep_link("piluz://conversation/acct-unknown/dm/10,11"));
    assert!(!host.handle_deep_link("zulip://conversation/x/dm/10"));
    assert_eq!(host.app_state.active_account, Some(a.clone()));

    // Focused on that Conversation: a new mention there is not announced, a DM still is.
    host.set_window_focused(true);
    alpha.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        "",
        &html(SUPPRESSED_BODY),
        &["mentioned"],
    );
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        h.view
            .conversation
            .messages
            .iter()
            .any(|m| m.body.plain_text().contains(SUPPRESSED_BODY))
    }));
    poll_for(&mut host, Duration::from_millis(100));
    assert_eq!(notifier.len(), 2, "focused open Conversation notified");
    alpha.post_dm_as(FRIEND, FRIEND_NAME, &[ME], &html(DM_BODY), &[]);
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |_| notifier.len() == 3));

    // Following the DM link from the same Account opens the DM.
    assert!(host.handle_deep_link(&dm_link));
    assert_eq!(
        account(&host, &a).active_view,
        Some(ActiveView::for_conversation(dm()))
    );
    assert!(account(&host, &b).active_view.is_some());

    drop(host);
    assert_logs_clean(logs, &[data.path()]);
}
