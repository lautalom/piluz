//! End to end against `zmock`: what the host does when fetches and writes fail, when the
//! connection or the sign-in goes away, and what it keeps in the local cache meanwhile.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app::{AppHost, derive_account_id};
use rune::{Env, Runtime};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, AccountState, ActiveView, ChannelId, ConnectionState, ConversationKey, DraftKey,
    DraftText, MESSAGE_WINDOW_CAPACITY, MessageId, PresenceStatus, SendState, UiAction, UserId,
    UserSummary, VisibilityPolicy,
};
use zplatform::{MemorySecretStore, PlatformError, SecretStore};
use zstore::{
    AccountIndex, AccountIndexEntry, AccountStore, DEFAULT_MAX_CACHED_MESSAGES, MediaCache,
    StoredMessage, account_db_path,
};
use zui::{ComposerMode, SignInPrompt, SignInReason};

const EMAIL: &str = "recovery@zune.test";
const API_KEY: &str = "W2recoverKEYq1w2e3r4t5y6u7i8o9p0";
/// zmock's canned `general` Channel.
const CHANNEL: ChannelId = ChannelId(5);
const TOPIC: &str = "recovery";
const FRIEND: u64 = 11;
/// The logged-in user.
const ME: u64 = 10;
const TIMEOUT: Duration = Duration::from_secs(30);
const HISTORY: &str = "/api/v1/messages";

fn topic() -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, TOPIC)
}

fn draft_key() -> DraftKey {
    DraftKey::Conversation(topic())
}

/// A mock server, a data directory, and what a test needs to sign in to it.
struct Bench {
    data: tempfile::TempDir,
    secrets: Arc<MemorySecretStore>,
    server: MockServer,
    /// Last, so the server stops inside its runtime.
    _rt: tokio::runtime::Runtime,
}

impl Bench {
    /// Starts a server whose Topic holds `n` read messages. Returns their IDs too.
    fn new(n: usize) -> (Self, Vec<u64>) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("test runtime");
        let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
        config.username = EMAIL.to_owned();
        config.api_key = API_KEY.to_owned();
        config.poll_wait = Duration::from_millis(500);
        let server = rt.block_on(MockServer::spawn(config)).expect("zmock");
        let bench = Self {
            data: tempfile::tempdir().expect("tempdir"),
            secrets: Arc::new(MemorySecretStore::new()),
            server,
            _rt: rt,
        };
        let ids = (0..n).map(|i| bench.post(&format!("seed {i}"))).collect();
        (bench, ids)
    }

    fn post(&self, text: &str) -> u64 {
        let html = format!("<p>{text}</p>");
        self.server
            .post_as(FRIEND, "Mock Friend", CHANNEL.0, TOPIC, &html, &["read"])
    }

    fn realm(&self) -> String {
        self.server.url().to_string()
    }

    fn host(&self) -> AppHost {
        self.host_with(self.secrets.clone())
    }

    fn host_with(&self, secrets: Arc<dyn SecretStore>) -> AppHost {
        let mut host = AppHost::new_offline(self.data.path().to_path_buf(), secrets);
        host.start_runtime(Some(Arc::new(|| {})));
        host
    }

    /// Submits the login form.
    fn sign_in(&self, host: &mut AppHost) {
        let login = &mut host.view.login;
        login.realm_url.replace_text(self.realm());
        login.email.replace_text(EMAIL);
        login.api_key.replace_text(API_KEY);
        let submission = login.submission().expect("form complete");
        login.submitting = true;
        host.view.push_intent(zui::HostIntent::Login(submission));
    }

    /// A signed-in host with the Topic open and its newest messages loaded.
    fn connect(&self) -> (AppHost, AccountId) {
        self.connect_with(self.secrets.clone())
    }

    fn connect_with(&self, secrets: Arc<dyn SecretStore>) -> (AppHost, AccountId) {
        let mut host = self.host_with(secrets);
        self.sign_in(&mut host);
        wait(&mut host, "the first sync", |h| {
            h.view.conversation.key == Some(topic())
                && settled(h)
                && !h.view.conversation.messages.is_empty()
        });
        let id = active(&host).id.clone();
        (host, id)
    }

    /// Another connection to the Account's cache.
    fn store(&self, id: &AccountId) -> AccountStore {
        open_store(self.data.path(), id)
    }
}

fn open_store(data_dir: &Path, id: &AccountId) -> AccountStore {
    AccountStore::open(account_db_path(data_dir, id).expect("path")).expect("db")
}

fn active(host: &AppHost) -> &AccountState {
    host.app_state.active().expect("an active Account")
}

fn settled(host: &AppHost) -> bool {
    host.app_state.active().is_some_and(|a| {
        a.connection == ConnectionState::Connected && !a.messages.is_awaiting_resync()
    })
}

fn wait(host: &mut AppHost, what: &str, done: impl Fn(&AppHost) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        host.poll_once();
        if done(host) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {:?}, login error {:?}",
            host.app_state.active().map(|a| a.connection),
            host.view.login.error
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn poll_for(host: &mut AppHost, duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        host.poll_once();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn act(host: &mut AppHost, action: UiAction) {
    host.view.push_action(action);
    host.poll_once();
}

fn shown(host: &AppHost) -> Vec<u64> {
    let messages = &host.view.conversation.messages;
    messages.iter().map(|m| m.id.0).collect()
}

fn cached_row(id: u64, text: &str) -> StoredMessage {
    StoredMessage {
        id: MessageId(id),
        conversation: topic(),
        sender_id: UserId(FRIEND),
        sender_name: "Mock Friend".to_owned(),
        timestamp: 1_797_758_100,
        content_html: format!("<p>{text}</p>"),
        plain_text: text.to_owned(),
        flags: vec!["read".to_owned()],
        last_edit_timestamp: None,
        reactions: Vec::new(),
        submessages: Vec::new(),
    }
}

fn load_older(before: u64) -> UiAction {
    UiAction::LoadOlderMessages {
        conversation: topic(),
        before_id: MessageId(before),
    }
}

fn prompt(bench: &Bench, reason: SignInReason) -> SignInPrompt {
    SignInPrompt {
        realm_url: bench.realm(),
        reason,
    }
}

fn go_offline(bench: &Bench, host: &mut AppHost) {
    bench.server.set_blackout(Some(Fault::Status(503)));
    wait(host, "backoff", |h| {
        matches!(active(h).connection, ConnectionState::Backoff { .. })
    });
}

#[test]
fn load_older_waits_for_the_server_page_and_drops_what_it_lacks() {
    let (bench, ids) = Bench::new(130);
    // Deleted before this client ever connected, and still in its cache.
    let ghost = ids[70];
    assert!(bench.server.delete_message_server(ghost));
    let (mut host, id) = bench.connect();
    assert_eq!(shown(&host), &ids[80..]);

    // Rows from an old visit, with a gap of messages the cache never saw above them.
    let mut rows: Vec<_> = ids[..5]
        .iter()
        .map(|i| cached_row(*i, "old visit"))
        .collect();
    rows.push(cached_row(ghost, "ghostly quagga"));
    bench.store(&id).upsert_messages(&rows).expect("seed rows");
    assert_eq!(bench.store(&id).search_fts("quagga", 5).unwrap().len(), 1);

    let delay = Duration::from_millis(400);
    bench.server.push_fault_for(HISTORY, Fault::Delay(delay));
    act(&mut host, load_older(ids[80]));
    poll_for(&mut host, delay / 2);
    assert_eq!(shown(&host), &ids[80..], "sparse cached rows are not shown");

    wait(&mut host, "the older page", |h| shown(h).len() > 50);
    let page: Vec<u64> = ids[29..].iter().copied().filter(|i| *i != ghost).collect();
    assert_eq!(shown(&host), page);

    // The ghost left SQLite and the search index. Rows the page does not cover stay.
    let store = bench.store(&id);
    assert!(store.search_fts("quagga", 5).unwrap().is_empty());
    let cached: Vec<u64> = store
        .load_recent_messages(&topic(), 200)
        .unwrap()
        .iter()
        .map(|m| m.id.0)
        .collect();
    assert!(!cached.contains(&ghost));
    assert_eq!(cached, [&ids[..5], page.as_slice()].concat());
}

#[test]
fn load_older_shows_cached_rows_while_the_server_is_away() {
    let (bench, ids) = Bench::new(130);
    let (mut host, id) = bench.connect();
    let rows: Vec<_> = ids[..80].iter().map(|i| cached_row(*i, "cached")).collect();
    bench.store(&id).upsert_messages(&rows).expect("seed rows");

    go_offline(&bench, &mut host);
    act(&mut host, load_older(ids[80]));
    assert_eq!(shown(&host), &ids[30..], "in the same poll");
    bench.server.set_blackout(None);
    wait(&mut host, "the reconnect", settled);
    drop(host);

    // Without a supervisor nothing will ever answer.
    let mut host = AppHost::new_offline(bench.data.path().to_path_buf(), bench.secrets.clone());
    assert_eq!(shown(&host), &ids[80..]);
    act(&mut host, load_older(ids[80]));
    assert_eq!(shown(&host), &ids[30..]);
}

#[test]
fn a_failed_older_page_falls_back_to_the_cache_and_can_be_retried() {
    let (bench, ids) = Bench::new(130);
    let (mut host, id) = bench.connect();
    let rows = [cached_row(ids[78], "cached"), cached_row(ids[79], "cached")];
    bench.store(&id).upsert_messages(&rows).expect("seed rows");

    bench.server.push_fault_for(HISTORY, Fault::Status(500));
    act(&mut host, load_older(ids[80]));
    wait(&mut host, "the failure", |h| {
        h.view.conversation.load_failed
    });
    assert_eq!(shown(&host), &ids[78..]);

    act(&mut host, UiAction::RetryFailedFetches);
    wait(&mut host, "the retried page", |h| shown(h) == ids[30..]);
    assert!(!host.view.conversation.load_failed);
}

/// A Topic of 130 messages with the newest 50 open and the first 5 in the cache from an old
/// visit.
fn sparse_cache() -> (Bench, AppHost, Vec<u64>) {
    let (bench, ids) = Bench::new(130);
    let (host, id) = bench.connect();
    let rows: Vec<_> = ids[..5]
        .iter()
        .map(|i| cached_row(*i, "old visit"))
        .collect();
    bench.store(&id).upsert_messages(&rows).expect("seed rows");
    assert_eq!(shown(&host), &ids[80..]);
    (bench, host, ids)
}

/// Presses "Load older" until it brings nothing new, and checks that no message was left out.
fn page_to_the_start(host: &mut AppHost, ids: &[u64]) {
    for _ in 0..3 {
        let first = shown(host)[0];
        act(host, load_older(first));
        if first > ids[0] {
            wait(host, "an older page", |h| shown(h)[0] < first);
        }
    }
    poll_for(host, Duration::from_millis(100));
    assert_eq!(shown(host), ids);
    assert!(!host.view.conversation.load_failed);
}

#[test]
fn a_retried_older_page_leaves_no_hole_above_sparse_cached_rows() {
    let (bench, mut host, ids) = sparse_cache();
    bench.server.push_fault_for(HISTORY, Fault::Status(500));
    act(&mut host, load_older(ids[80]));
    wait(&mut host, "the failure", |h| {
        h.view.conversation.load_failed
    });
    assert_eq!(shown(&host), [&ids[..5], &ids[80..]].concat());

    act(&mut host, UiAction::RetryFailedFetches);
    wait(&mut host, "the retried page", |h| {
        shown(h).contains(&ids[30])
    });
    assert_eq!(shown(&host), &ids[30..]);
    page_to_the_start(&mut host, &ids);
}

#[test]
fn an_older_page_after_reconnecting_leaves_no_hole_above_sparse_cached_rows() {
    let (bench, mut host, ids) = sparse_cache();
    go_offline(&bench, &mut host);
    act(&mut host, load_older(ids[80]));
    assert_eq!(shown(&host), [&ids[..5], &ids[80..]].concat());

    bench.server.set_blackout(None);
    wait(&mut host, "the older page", |h| shown(h).contains(&ids[30]));
    wait(&mut host, "the connection", settled);
    assert_eq!(shown(&host), &ids[30..]);
    page_to_the_start(&mut host, &ids);
}

#[test]
fn retrying_an_older_page_works_after_its_anchor_was_deleted() {
    let (bench, ids) = Bench::new(130);
    let (mut host, _) = bench.connect();
    bench.server.push_fault_for(HISTORY, Fault::Status(500));
    act(&mut host, load_older(ids[80]));
    wait(&mut host, "the failure", |h| {
        h.view.conversation.load_failed
    });
    assert!(bench.server.delete_message_server(ids[80]));
    wait(&mut host, "the deletion", |h| shown(h) == ids[81..]);

    act(&mut host, UiAction::RetryFailedFetches);
    wait(&mut host, "the retried page", |h| shown(h).len() > 49);
    assert_eq!(shown(&host), [&ids[30..80], &ids[81..]].concat());
    assert!(!host.view.conversation.load_failed);
}

#[test]
fn a_late_failure_adds_no_cached_rows_to_a_window_that_starts_elsewhere() {
    let data = tempfile::tempdir().expect("tempdir");
    let rows: Vec<_> = (1..=200).map(|i| cached_row(i, "cached")).collect();
    offline_account(data.path(), &rows);
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    act(&mut host, load_older(151));
    assert_eq!(shown(&host), (101..=200).collect::<Vec<_>>());
    act(&mut host, UiAction::JumpToLatest);
    assert_eq!(shown(&host), (151..=200).collect::<Vec<_>>());

    // Asked for from the start of the longer window. Rows 51 to 100 would leave a hole.
    act(&mut host, load_older(101));
    assert_eq!(shown(&host), (151..=200).collect::<Vec<_>>());
}

#[test]
fn an_image_the_server_could_not_send_is_loaded_on_retry() {
    let (bench, _) = Bench::new(2);
    let (mut host, _) = bench.connect();
    let path = "/user_uploads/2/plan.gif";
    let url = format!("{}{}", bench.realm().trim_end_matches('/'), path);
    bench.server.add_upload("2/plan.gif", gif(8, 1));
    bench.server.push_fault_for(path, Fault::Status(503));
    let body = format!("<p><img src=\"{url}\"></p>");
    let post = |text: &str| {
        bench
            .server
            .post_as(FRIEND, "Mock Friend", CHANNEL.0, TOPIC, text, &["read"])
    };
    post(&body);
    wait(&mut host, "the refused download", |_| {
        bench.server.pending_faults() == 0
    });
    // New messages do not ask for it again.
    let next = post("<p>next</p>");
    wait(&mut host, "the next message", |h| shown(h).contains(&next));
    poll_for(&mut host, Duration::from_millis(200));
    assert!(host.view.media.is_empty());

    act(&mut host, UiAction::RetryFailedFetches);
    wait(&mut host, "the image", |h| h.view.media.contains(&url));
}

#[test]
fn an_archived_channel_loses_its_cached_topics() {
    let (bench, _) = Bench::new(2);
    let (mut host, id) = bench.connect();
    let store = bench.store(&id);
    let topics = || store.load_sidebar_snapshot().expect("snapshot").topics;
    wait(&mut host, "the first snapshot", |_| !topics().is_empty());
    // No full snapshot may be waiting, since that would drop the Topics too.
    poll_for(&mut host, Duration::from_millis(500));

    let archived = serde_json::Value::Bool(true);
    bench
        .server
        .update_channel(CHANNEL.0, "general", "is_archived", archived);
    wait(&mut host, "the event", |h| {
        active(h).archived_channels.contains_key(&CHANNEL)
    });
    drop(host);
    assert!(topics().is_empty());
    let channels = store.load_sidebar_snapshot().expect("snapshot").channels;
    assert!(
        channels.iter().any(|c| c.id == CHANNEL && !c.subscribed),
        "the Channel's name stays for old messages"
    );
}

#[test]
fn failed_feeds_and_topic_lists_recover() {
    let (bench, ids) = Bench::new(3);
    let (mut host, _) = bench.connect();

    // A feed comes back by itself with the connection.
    bench.server.push_fault_for(HISTORY, Fault::Status(500));
    act(&mut host, UiAction::OpenView(ActiveView::CombinedFeed));
    wait(&mut host, "the failed feed", |h| {
        h.view.conversation.load_failed
    });
    assert!(!host.view.feed_loading && shown(&host).is_empty());
    go_offline(&bench, &mut host);
    bench.server.set_blackout(None);
    wait(&mut host, "the feed", |h| {
        !h.view.conversation.load_failed
            && active(h)
                .feed_messages
                .iter()
                .map(|m| m.id.0)
                .collect::<Vec<_>>()
                .ends_with(&ids)
    });
    assert_eq!(shown(&host).last().copied(), ids.last().copied());
    assert!(shown(&host).iter().filter(|id| ids.contains(id)).count() == 1);

    // A Topic list comes back with the Retry button.
    let topics = format!("/api/v1/users/me/{}/topics", CHANNEL.0);
    bench.server.push_fault_for(&topics, Fault::Status(500));
    bench.server.expire_all_queues();
    wait(&mut host, "the failed Topic list", |h| {
        h.view.sidebar.topics_failed
    });
    act(&mut host, UiAction::RetryFailedFetches);
    wait(&mut host, "the Topic list", |h| {
        !h.view.sidebar.topics_failed && !h.view.sidebar.channels[0].topics.is_empty()
    });
    assert_eq!(bench.server.pending_faults(), 0);
}

#[test]
fn refused_flag_and_visibility_changes_are_undone() {
    let (bench, ids) = Bench::new(2);
    let (mut host, _) = bench.connect();
    let unread = bench
        .server
        .post_as(FRIEND, "Mock Friend", CHANNEL.0, TOPIC, "<p>new</p>", &[]);
    wait(&mut host, "an unread message", |h| {
        shown(h).contains(&unread)
    });

    let refused =
        |host: &mut AppHost, path: &str, action: UiAction, changed: fn(&AppHost) -> bool| {
            assert!(!changed(host), "{path}: changed before the action");
            bench.server.push_fault_for(path, Fault::HeldStatus(400));
            act(host, action);
            assert!(changed(host), "{path}: the change shows at once");
            wait(host, "the held request", |_| {
                bench.server.pending_faults() == 0
            });
            assert!(changed(host), "{path}: the change stays until the answer");
            bench.server.end_running_delays();
            wait(host, path, |h| active(h).write_error.is_some());
            assert!(!changed(host), "{path}: the refused change stayed");
            act(host, UiAction::DismissWriteError);
        };
    refused(
        &mut host,
        "/api/v1/messages/flags",
        UiAction::ToggleStar(MessageId(ids[0])),
        |h| h.view.conversation.messages[0].starred,
    );
    refused(
        &mut host,
        "/api/v1/user_topics",
        UiAction::SetTopicVisibility {
            channel_id: CHANNEL,
            topic: TOPIC.to_owned(),
            policy: VisibilityPolicy::Muted,
        },
        |h| active(h).unread.is_topic_muted(CHANNEL, TOPIC),
    );
    refused(
        &mut host,
        "/api/v1/users/me/subscriptions/properties",
        UiAction::SetChannelMuted {
            channel_id: CHANNEL,
            muted: true,
        },
        |h| active(h).channels[&CHANNEL].muted && active(h).unread.is_channel_muted(CHANNEL),
    );
    refused(
        &mut host,
        "/api/v1/messages/flags/narrow",
        UiAction::MarkChannelRead(CHANNEL),
        |h| h.view.sidebar.channels[0].unread == 0,
    );

    // Accepted ones stay, with a second Channel request right behind the first.
    act(&mut host, UiAction::MarkChannelRead(CHANNEL));
    act(&mut host, UiAction::MarkChannelRead(CHANNEL));
    act(&mut host, UiAction::ToggleStar(MessageId(ids[0])));
    poll_for(&mut host, Duration::from_millis(300));
    assert_eq!(active(&host).write_error, None);
    assert_eq!(host.view.sidebar.channels[0].unread, 0);
    assert!(host.view.conversation.messages[0].starred);
}

#[test]
fn channels_are_muted_joined_and_left() {
    const DESIGN: ChannelId = ChannelId(30);
    let (bench, _) = Bench::new(2);
    bench
        .server
        .add_channel(DESIGN.0, "design", "Pixels", false);
    let (mut host, id) = bench.connect();
    let is_subscribed = |h: &AppHost| active(h).channels[&DESIGN].subscribed;
    assert_eq!(active(&host).channels[&DESIGN].description, "Pixels");
    assert!(!is_subscribed(&host));
    act(&mut host, UiAction::SubscribeChannel(DESIGN));
    wait(&mut host, "the subscription", is_subscribed);

    let mute = |channel_id, muted| UiAction::SetChannelMuted { channel_id, muted };
    act(&mut host, mute(DESIGN, true));
    act(&mut host, mute(CHANNEL, true));
    act(&mut host, mute(CHANNEL, false));
    poll_for(&mut host, Duration::from_millis(300));
    assert!(active(&host).channels[&DESIGN].muted);
    assert!(!active(&host).channels[&CHANNEL].muted);

    act(&mut host, UiAction::UnsubscribeChannel(DESIGN));
    wait(&mut host, "leaving", |h| !is_subscribed(h));
    assert_eq!(active(&host).write_error, None);

    bench
        .server
        .push_fault_for("/api/v1/users/me/subscriptions", Fault::Status(400));
    act(&mut host, UiAction::SubscribeChannel(DESIGN));
    wait(&mut host, "the refusal", |h| {
        active(h).write_error.is_some()
    });
    assert!(!is_subscribed(&host));
    drop(host);
    let snap = bench.store(&id).load_sidebar_snapshot().expect("snapshot");
    let muted = |id: ChannelId| snap.channels.iter().find(|c| c.id == id).map(|c| c.muted);
    assert_eq!((muted(DESIGN), muted(CHANNEL)), (Some(true), Some(false)));
}

/// The host's clock counts from its start, while the server names times since the epoch.
#[test]
fn presence_compares_the_clocks_of_the_host_and_the_server() {
    let (bench, _) = Bench::new(1);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64;
    let seen = |active: i64, idle: i64| zapi::UserPresenceDto {
        active_timestamp: Some(active),
        idle_timestamp: Some(idle),
    };
    bench.server.set_presence(FRIEND, seen(now - 3, now - 3));
    bench.server.set_presence(12, seen(now - 900, now - 3));
    bench.server.set_presence(13, seen(now - 900, now - 900));
    let (host, _) = bench.connect();
    let now_ms = host.app_state.now_ms;
    assert!((1..TIMEOUT.as_millis() as u64).contains(&now_ms));
    for (user, status) in [
        (FRIEND, PresenceStatus::Online),
        (12, PresenceStatus::Idle),
        (13, PresenceStatus::Offline),
        (ME, PresenceStatus::Online),
    ] {
        assert_eq!(
            active(&host).presence_status(UserId(user), now_ms),
            status,
            "user {user}, offset {:?}",
            active(&host).server_clock_offset_secs
        );
    }
}

/// The Direct Message Conversation with the mock server's canned message.
fn friend_dm() -> ConversationKey {
    ConversationKey::direct_message([UserId(ME), UserId(FRIEND)])
}

fn preview(host: &AppHost) -> Option<&str> {
    let dms = &active(host).dm_conversations;
    let dm = dms.iter().find(|d| d.key == friend_dm())?;
    dm.preview.as_ref().map(|p| p.preview_text.as_str())
}

#[test]
fn dm_previews_come_from_the_server_and_then_from_the_cache() {
    let (bench, _) = Bench::new(1);
    let (mut host, _) = bench.connect();
    // Nobody opened the Conversation.
    wait(&mut host, "the preview", |h| preview(h) == Some("hello"));
    let row = |h: &AppHost| {
        let rows = &h.view.sidebar.direct_messages;
        let row = rows.iter().find(|r| r.key == friend_dm());
        row.and_then(|r| r.preview_text.clone())
    };
    assert_eq!(row(&host).as_deref(), Some("hello"));
    act(&mut host, UiAction::OpenConversation(friend_dm()));
    wait(&mut host, "the Direct Message", |h| shown(h) == [103]);
    drop(host);

    // Offline, the preview is there and the saved Conversation is open in the Inbox.
    let host = AppHost::new_offline(bench.data.path().to_path_buf(), bench.secrets.clone());
    assert_eq!(preview(&host), Some("hello"));
    assert_eq!(row(&host).as_deref(), Some("hello"));
    let selected = Some(friend_dm());
    assert_eq!(
        active(&host).active_view,
        Some(ActiveView::Inbox { selected })
    );
    assert_eq!(shown(&host), [103]);
}

#[test]
fn avatars_on_another_host_load_without_credentials() {
    let (bench, _) = Bench::new(1);
    let (mut host, _) = bench.connect();
    let realm = bench.realm();
    let own = format!("{realm}user_avatars/2/friend.gif");
    let cdn = format!("{realm}public_emoji/cdn.gif");
    let insecure = "http://avatars.zune.test/a.gif".to_owned();
    let stranger = format!("{realm}public_emoji/stranger.gif");
    bench.server.add_avatar("2/friend.gif", gif(8, 1));
    for path in ["cdn.gif", "stranger.gif"] {
        bench.server.add_public_emoji(path, gif(9, 1));
    }
    bench.server.add_realm_user(12, "Cordelia", false);
    bench.server.add_realm_user(13, "Prospero", false);
    bench
        .server
        .set_avatar(FRIEND, "/user_avatars/2/friend.gif");
    bench.server.set_avatar(12, &cdn);
    bench.server.set_avatar(13, &insecure);
    wait(&mut host, "the avatars", |h| {
        let user = active(h).users.get(&UserId(13));
        user.is_some_and(|u| u.avatar_url.as_deref() == Some(insecure.as_str()))
    });
    poll_for(&mut host, Duration::from_millis(200));
    assert!(host.view.media.is_empty(), "no view shows an avatar yet");
    assert!(bench.server.public_emoji_requests().is_empty());

    act(
        &mut host,
        UiAction::OpenView(ActiveView::Inbox { selected: None }),
    );
    wait(&mut host, "both images", |h| {
        h.view.media.contains(&own) && h.view.media.contains(&cdn)
    });
    // An image in a message body on that host is nobody's avatar.
    let body = format!("<p><img src=\"{stranger}\"></p>");
    let id = bench
        .server
        .post_dm_as(FRIEND, "Mock Friend", &[ME, FRIEND], &body, &["read"]);
    act(&mut host, UiAction::OpenConversation(friend_dm()));
    wait(&mut host, "the message", |h| shown(h).contains(&id));
    poll_for(&mut host, Duration::from_millis(200));
    assert!(!host.view.media.contains(&insecure));
    assert!(!host.view.media.contains(&stranger));
    let requests = bench.server.public_emoji_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].path.ends_with("/cdn.gif") && !requests[0].had_authorization);
}

/// The width of the logo in the rail, by Account.
fn icon_widths(host: &AppHost) -> Vec<(AccountId, u32)> {
    let icons = host.view.shared.org_icons.iter();
    icons.map(|(id, px)| (id.clone(), px.size().0)).collect()
}

fn saved_icon(bench: &Bench, id: &AccountId) -> Option<String> {
    let index = AccountIndex::load(bench.data.path()).expect("index");
    let mut entries = index.entries().iter();
    let entry = entries.find(|e| e.account_id == *id).expect("listed");
    entry.realm_icon_url.clone()
}

#[test]
fn every_organization_shows_its_own_logo_offline_too() {
    const ICON: &str = "/user_avatars/2/realm/icon.png";
    let (bench, _) = Bench::new(1);
    let (other, _) = Bench::new(1);
    // The same path on both servers.
    for (server, side) in [(&bench.server, 8), (&other.server, 12)] {
        server.add_avatar("2/realm/icon.png", gif(side, 1));
        server.set_realm_icon(ICON, "U");
    }
    let (mut host, first) = bench.connect();
    other.sign_in(&mut host);
    wait(&mut host, "the second Organization", |h| {
        active(h).id != first && settled(h)
    });
    let second = active(&host).id.clone();
    let mut both = vec![(first.clone(), 8), (second.clone(), 12)];
    both.sort();
    wait(&mut host, "both logos", |h| icon_widths(h) == both);
    assert!(host.view.media.is_empty(), "no message shows them");
    assert_eq!(saved_icon(&bench, &first).as_deref(), Some(ICON));
    assert_eq!(saved_icon(&bench, &second).as_deref(), Some(ICON));
    drop(host);

    // Without its keys nothing can connect, so the logos come from the image caches.
    let mut host = bench.host_with(Arc::new(MemorySecretStore::new()));
    wait(&mut host, "both logos offline", |h| icon_widths(h) == both);
    drop(host);

    // The first Organization is not on screen when its logo changes: first to one on a CDN, then
    // to none.
    let mut host = bench.host();
    act(&mut host, UiAction::SelectAccount(second.clone()));
    wait(&mut host, "both connections", |h| {
        let connected = |a: &AccountState| a.connection == ConnectionState::Connected;
        h.app_state.accounts.iter().all(connected)
    });
    let cdn = format!("{}public_emoji/logo.gif", bench.realm());
    bench.server.add_public_emoji("logo.gif", gif(20, 1));
    bench.server.set_realm_icon(&cdn, "U");
    let width = |h: &AppHost| h.view.shared.org_icons.get(&first).map(|px| px.size().0);
    wait(&mut host, "the new logo", |h| width(h) == Some(20));
    assert_eq!(saved_icon(&bench, &first), Some(cdn));
    let requests = bench.server.public_emoji_requests();
    assert!(!requests.is_empty() && requests.iter().all(|r| !r.had_authorization));
    bench
        .server
        .set_realm_icon("https://secure.gravatar.com/avatar/1", "G");
    wait(&mut host, "the initials", |h| width(h).is_none());
    assert_eq!(saved_icon(&bench, &first), None);

    assert!(host.view.shared.org_icons.contains_key(&second));
    act(&mut host, UiAction::RemoveAccount(second));
    assert!(host.view.shared.org_icons.is_empty());
}

#[test]
fn a_logo_that_failed_for_a_passing_reason_loads_after_reconnecting() {
    let (bench, _) = Bench::new(1);
    let path = "/user_avatars/2/realm/icon.png";
    bench.server.add_avatar("2/realm/icon.png", gif(8, 1));
    // Before the registration, the refusal could arrive first, and connecting would ask again.
    let (mut host, id) = bench.connect();
    bench.server.push_fault_for(path, Fault::Status(503));
    bench.server.set_realm_icon(path, "U");
    wait(&mut host, "the refused download", |_| {
        bench.server.pending_faults() == 0
    });
    poll_for(&mut host, Duration::from_millis(200));
    assert!(host.view.shared.org_icons.is_empty());
    go_offline(&bench, &mut host);
    bench.server.set_blackout(None);
    wait(&mut host, "the logo", |h| {
        h.view.shared.org_icons.contains_key(&id)
    });
}

#[test]
fn a_restart_event_after_a_failed_poll_leaves_the_account_able_to_send() {
    let (bench, _) = Bench::new(2);
    let (mut host, id) = bench.connect();
    let queue = host.last_queue_id(&id).map(str::to_owned);
    bench
        .server
        .push_fault_for("/api/v1/events", Fault::GatewayStatus(502));
    wait(&mut host, "backoff", |h| {
        matches!(active(h).connection, ConnectionState::Backoff { .. })
    });
    bench.server.inject_restart();
    wait(&mut host, "the connection", settled);
    poll_for(&mut host, Duration::from_millis(700));
    assert_eq!(active(&host).connection, ConnectionState::Connected);
    assert_eq!(host.last_queue_id(&id).map(str::to_owned), queue);

    host.view.composer.body.replace_text("sent after a restart");
    host.poll_once();
    host.view.submit_draft();
    wait(&mut host, "the sent message", |h| {
        h.view
            .conversation
            .messages
            .iter()
            .any(|m| m.is_mine && m.body.plain_text().contains("sent after a restart"))
            && active(h).drafts.is_empty()
    });
}

/// From the new-Topic composer to the Topic on screen, over HTTP, and after a restart.
#[test]
fn a_new_topic_opens_and_shows_its_message_once_it_is_sent() {
    let (bench, _) = Bench::new(2);
    let (mut host, id) = bench.connect();
    host.view
        .collapsed_channels
        .insert(id.clone(), [CHANNEL].into());
    host.view.enter_new_topic(CHANNEL, "general".to_owned());
    host.view.composer.new_topic.replace_text("launch");
    host.view.composer.body.replace_text("the first post");

    // The first attempt is refused. The Topic is open by then, with the message in it.
    bench.server.push_send_fault(Fault::GatewayStatus(400));
    host.view.submit_draft();
    host.poll_once();
    let launch = ConversationKey::channel_topic(CHANNEL, "launch");
    let open = Some(launch.clone());
    assert_eq!(host.view.conversation.key, open);
    assert_eq!(host.view.conversation.outbox.len(), 1);
    assert!(!host.view.is_channel_collapsed(&id, CHANNEL));
    wait(&mut host, "the refusal", |h| {
        h.view.conversation.outbox[0].status.is_failed()
    });
    let entry = &host.view.conversation.outbox[0];
    assert_eq!(entry.text, "the first post");
    assert!(entry.can_cancel);

    let retry = UiAction::RetryOutboxEntry(entry.local_id.clone());
    act(&mut host, retry);
    wait(&mut host, "the message", |h| {
        h.view.conversation.key == open && settled(h) && !shown(h).is_empty()
    });
    poll_for(&mut host, Duration::from_millis(200));
    let messages = &host.view.conversation.messages;
    assert_eq!(messages.len(), 1);
    assert!(messages[0].is_mine);
    assert_eq!(messages[0].body.plain_text().trim(), "the first post");
    assert_eq!(
        active(&host).active_view,
        Some(ActiveView::Conversation(launch.clone()))
    );
    assert_eq!(
        host.view.composer.mode,
        Some(ComposerMode::Reply(launch.clone()))
    );
    assert!(host.view.composer.body.text.is_empty());
    assert_eq!(active(&host).send_state, SendState::Idle);
    let channels = &host.view.sidebar.channels;
    let Some(general) = channels.iter().find(|c| c.id == CHANNEL) else {
        panic!("the Channel is not in the sidebar");
    };
    assert!(general.expanded);
    let topics: Vec<_> = general
        .topics
        .iter()
        .map(|t| (t.name.as_str(), t.active))
        .collect();
    assert_eq!(topics[0], ("launch", true));
    assert_eq!(topics.iter().filter(|t| t.0 == "launch").count(), 1);

    // A reply goes to the same Topic.
    host.view.composer.body.replace_text("the second post");
    host.view.submit_draft();
    wait(&mut host, "the reply", |h| shown(h).len() == 2);

    host.shutdown();
    drop(host);
    let host = AppHost::new_offline(bench.data.path().to_path_buf(), bench.secrets.clone());
    assert_eq!(host.view.conversation.key, Some(launch));
    assert_eq!(shown(&host).len(), 2);
}

#[test]
fn signing_in_again_keeps_drafts_settings_and_new_topic_names() {
    let (bench, _) = Bench::new(2);
    let (mut host, id) = bench.connect();
    host.view.composer.body.replace_text("half a thought");
    host.poll_once();
    act(&mut host, UiAction::SetAutoMarkRead(false));
    act(
        &mut host,
        UiAction::SetNewTopicName {
            channel_id: CHANNEL,
            topic: "plans".to_owned(),
        },
    );
    let queue = host.last_queue_id(&id).map(str::to_owned);

    bench.sign_in(&mut host);
    wait(&mut host, "the second sync", |h| {
        h.last_queue_id(&id)
            .is_some_and(|q| Some(q) != queue.as_deref())
            && settled(h)
    });
    assert_eq!(host.app_state.accounts.len(), 1);
    let acct = active(&host);
    assert_eq!(acct.id, id);
    assert_eq!(
        acct.drafts.get(&draft_key()),
        Some(&DraftText("half a thought".to_owned()))
    );
    assert!(!acct.auto_mark_read);
    assert_eq!(
        acct.new_topic_names.get(&CHANNEL).map(String::as_str),
        Some("plans")
    );
    wait(&mut host, "the Topic", |h| {
        h.view.conversation.key == Some(topic())
    });
    assert_eq!(host.view.composer.body.text, "half a thought");
}

fn entry(id: &AccountId, realm_url: &str, user_id: u64) -> AccountIndexEntry {
    AccountIndexEntry {
        account_id: id.clone(),
        realm_url: realm_url.to_owned(),
        display_name: "Owner".to_owned(),
        user_id: UserId(user_id),
        realm_icon_url: None,
    }
}

fn save_index(bench: &Bench, entry: AccountIndexEntry) {
    let mut index = AccountIndex::load(bench.data.path()).expect("index");
    index.upsert(entry).expect("entry");
    index.save().expect("saved");
}

#[test]
fn a_sign_in_never_takes_over_the_id_of_another_account() {
    let (bench, _) = Bench::new(2);
    // Some other Account already has the ID this sign-in would get.
    let id = derive_account_id(&bench.realm(), ME);
    let owner = entry(&id, "https://chat.zune.test/", 7);
    save_index(&bench, owner.clone());
    bench
        .store(&id)
        .set_sync_value("marker", "owner")
        .expect("marker");
    // Not valid credentials, so the owner's Account stays offline.
    bench.secrets.set(id.as_str(), "the owner's key").unwrap();

    let mut host = bench.host();
    bench.sign_in(&mut host);
    wait(&mut host, "the refusal", |h| h.view.login.error.is_some());
    assert!(!host.view.login.submitting);
    assert_eq!(
        bench.secrets.get(id.as_str()).unwrap().as_deref(),
        Some("the owner's key")
    );
    assert_eq!(host.app_state.accounts.len(), 1);
    assert_eq!(active(&host).realm_url, "https://chat.zune.test/");
    drop(host);
    assert_eq!(
        bench.store(&id).sync_value("marker").unwrap().as_deref(),
        Some("owner")
    );
    let index = AccountIndex::load(bench.data.path()).unwrap();
    assert_eq!(index.entries(), [owner]);
}

#[test]
fn signing_in_again_reuses_an_id_from_the_first_scheme() {
    let (bench, _) = Bench::new(2);
    let legacy = AccountId("acct-fba510c160b81e4b".to_owned());
    save_index(&bench, entry(&legacy, &bench.realm(), ME));
    bench
        .store(&legacy)
        .save_draft_debounced(&draft_key(), &DraftText("from before".to_owned()))
        .expect("draft");

    let (host, id) = bench.connect();
    assert_eq!(id, legacy);
    assert_eq!(host.app_state.accounts.len(), 1);
    assert_eq!(host.view.composer.body.text, "from before");
    let secret = bench.secrets.get(legacy.as_str()).unwrap();
    assert!(secret.is_some_and(|s| s.contains(API_KEY)));
    let index = AccountIndex::load(bench.data.path()).unwrap();
    assert_eq!(index.entries().len(), 1);
}

#[test]
fn a_refused_sign_in_asks_to_sign_in_again() {
    let (bench, _) = Bench::new(2);
    let (mut host, id) = bench.connect();
    bench.server.set_blackout(Some(Fault::Status(401)));
    wait(&mut host, "the refusal", |h| {
        h.view.shared.sign_in_required.contains_key(&id)
            && active(h).connection == ConnectionState::Offline
    });
    assert_eq!(
        host.view.shared.sign_in_required.get(&id),
        Some(&prompt(&bench, SignInReason::AuthRejected))
    );
    assert!(!shown(&host).is_empty(), "saved messages stay readable");

    bench.server.set_blackout(None);
    bench.sign_in(&mut host);
    wait(&mut host, "the new sign-in", settled);
    assert!(host.view.shared.sign_in_required.is_empty());
}

/// A window on `host`, whose state [`wait`] can go on polling.
fn window(host: AppHost) -> Runtime<AppHost> {
    let mut ui = Runtime::new(host, app::view, (1000.0, 700.0), Env::new(true, 1.0));
    settle(&mut ui);
    ui
}

fn settle(ui: &mut Runtime<AppHost>) {
    for _ in 0..6 {
        ui.settle_all();
        ui.frame(1.0 / 60.0);
    }
}

fn text(ui: &Runtime<AppHost>, suffix: &str) -> Option<String> {
    let elements = ui.elements();
    let element = elements
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(suffix));
    element.and_then(|e| e.text)
}

/// Starts without a usable sign-in for the one Account, follows the prompt, and signs in.
fn a_start_without_a_sign_in_leads_back(
    bench: &Bench,
    secrets: Arc<dyn SecretStore>,
    id: &AccountId,
    reason: SignInReason,
    message: &str,
    before_signing_in: impl Fn(),
) {
    let mut host = bench.host_with(secrets);
    assert!(!shown(&host).is_empty(), "saved messages, at once");
    wait(&mut host, "the prompt", |h| {
        h.view.shared.sign_in_required.contains_key(id)
    });
    assert_eq!(
        host.view.shared.sign_in_required.get(id),
        Some(&prompt(bench, reason))
    );
    assert_eq!(active(&host).connection, ConnectionState::Offline);
    assert!(!shown(&host).is_empty());

    let mut ui = window(host);
    assert_eq!(text(&ui, "signed-out/text").as_deref(), Some(message));
    assert!(
        ui.find("status-bar/connection").is_none(),
        "the banner says it once"
    );
    ui.click("signed-out/sign-in-again");
    settle(&mut ui);
    assert!(ui.state.view.login.open);
    // The server is a loopback one, so the form shows its `http://`.
    let typed = ui.state.view.login.realm_url.text.clone();
    assert_eq!(typed, bench.realm().trim_end_matches('/'));

    before_signing_in();
    let login = &mut ui.state.view.login;
    login.email.replace_text(EMAIL);
    login.api_key.replace_text(API_KEY);
    settle(&mut ui);
    ui.click("sign-in");
    wait(&mut ui.state, "the new sign-in", settled);
    assert!(ui.state.view.shared.sign_in_required.is_empty());
    assert_eq!(active(&ui.state).id, *id, "the same Account");
    settle(&mut ui);
    assert!(ui.find("signed-out").is_none());
    assert!(
        ui.find("status-bar/connection").is_none(),
        "connected, nothing to say"
    );
}

#[test]
fn a_start_without_the_saved_sign_in_asks_for_it() {
    let (bench, _) = Bench::new(2);
    let (host, id) = bench.connect();
    drop(host);
    bench.secrets.delete(id.as_str()).expect("deleted");
    a_start_without_a_sign_in_leads_back(
        &bench,
        bench.secrets.clone(),
        &id,
        SignInReason::MissingCredentials,
        "No saved sign-in was found for this Organization.",
        || {},
    );
    // It is saved again, so the next start connects by itself.
    let mut host = bench.host();
    wait(&mut host, "the connection", settled);
    assert!(host.view.shared.sign_in_required.is_empty());
}

#[test]
fn a_start_with_a_keychain_that_cannot_be_read_says_so() {
    let (bench, _) = Bench::new(2);
    let keychain = Arc::new(Keychain::default());
    let (host, id) = bench.connect_with(keychain.clone());
    drop(host);
    keychain.unreadable.store(true, Ordering::SeqCst);
    let message = "Could not read the saved sign-in from your keychain.";
    a_start_without_a_sign_in_leads_back(
        &bench,
        keychain.clone(),
        &id,
        SignInReason::KeychainError,
        message,
        || keychain.unreadable.store(false, Ordering::SeqCst),
    );

    // The same when what the keychain holds is not a sign-in.
    keychain.set(id.as_str(), "not a sign-in").expect("saved");
    a_start_without_a_sign_in_leads_back(
        &bench,
        keychain,
        &id,
        SignInReason::KeychainError,
        message,
        || {},
    );
}

#[test]
fn only_the_organization_without_a_sign_in_asks_for_one() {
    let (bench, _) = Bench::new(2);
    let (other, _) = Bench::new(2);
    let (mut host, first) = bench.connect();
    other.sign_in(&mut host);
    wait(&mut host, "the second Organization", |h| {
        active(h).id != first && settled(h) && !shown(h).is_empty()
    });
    let second = active(&host).id.clone();
    drop(host);
    bench.secrets.delete(first.as_str()).expect("deleted");

    let mut host = bench.host();
    act(&mut host, UiAction::SelectAccount(second.clone()));
    wait(&mut host, "one prompt and one connection", |h| {
        settled(h) && h.view.shared.sign_in_required.contains_key(&first)
    });
    assert_eq!(host.view.shared.sign_in_required.len(), 1);
    let mut ui = window(host);
    assert!(ui.find("signed-out").is_none());
    assert!(
        ui.find("status-bar/connection").is_none(),
        "connected, nothing to say"
    );
    act(&mut ui.state, UiAction::SelectAccount(first.clone()));
    settle(&mut ui);
    assert!(ui.find("signed-out").is_some());

    // Signing in to it leaves the other one connected, and a removed one takes its prompt along.
    bench.sign_in(&mut ui.state);
    wait(&mut ui.state, "the new sign-in", |h| {
        settled(h) && active(h).id == first && h.view.shared.sign_in_required.is_empty()
    });
    assert_eq!(
        ui.state.app_state.account(&second).map(|a| a.connection),
        Some(ConnectionState::Connected)
    );
}

/// The server's own record of the user goes stale while they read, so it does not decide.
#[test]
fn the_user_sees_themselves_online_while_connected_and_not_hiding() {
    let (bench, _) = Bench::new(1);
    let stale = zapi::UserPresenceDto {
        active_timestamp: Some(1),
        idle_timestamp: Some(1),
    };
    bench.server.set_presence(ME, stale);
    bench.server.set_presence(FRIEND, stale);
    let (mut host, _) = bench.connect();
    let status =
        |h: &AppHost, user: u64| active(h).presence_status(UserId(user), h.app_state.now_ms);
    let own_row = |h: &AppHost| {
        let people = &h.view.sidebar.people;
        people
            .iter()
            .find(|p| p.id == UserId(ME))
            .map(|p| p.presence)
    };
    assert_eq!(status(&host, ME), PresenceStatus::Online);
    assert_eq!(own_row(&host), Some(PresenceStatus::Online));
    assert_eq!(status(&host, FRIEND), PresenceStatus::Offline);

    // Hidden and shown again in another client.
    bench.server.set_user_presence_enabled(false);
    wait(&mut host, "the user to hide", |h| {
        status(h, ME) == PresenceStatus::Offline
    });
    assert_eq!(own_row(&host), Some(PresenceStatus::Offline));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64;
    let fresh = zapi::UserPresenceDto {
        active_timestamp: Some(now),
        idle_timestamp: Some(now),
    };
    bench.server.send_presence_as(ME, fresh);
    bench.server.send_presence_as(FRIEND, fresh);
    wait(&mut host, "the friend's presence", |h| {
        status(h, FRIEND) == PresenceStatus::Online
    });
    assert_eq!(status(&host, ME), PresenceStatus::Offline, "still hidden");
    bench.server.set_user_presence_enabled(true);
    wait(&mut host, "the user to show", |h| {
        status(h, ME) == PresenceStatus::Online
    });

    go_offline(&bench, &mut host);
    assert_eq!(status(&host, ME), PresenceStatus::Offline);
}

/// A new queue brings the setting with it.
#[test]
fn a_hidden_user_is_offline_to_themselves_from_the_first_sync() {
    let (bench, _) = Bench::new(1);
    bench.server.set_user_presence_enabled(false);
    let (host, _) = bench.connect();
    assert_eq!(active(&host).connection, ConnectionState::Connected);
    assert_eq!(
        active(&host).presence_status(UserId(ME), host.app_state.now_ms),
        PresenceStatus::Offline
    );
}

#[test]
fn sidebar_changes_are_saved_one_row_at_a_time() {
    let (bench, _) = Bench::new(2);
    let (mut host, id) = bench.connect();
    // Let the snapshot of the first sync reach the disk.
    let store = bench.store(&id);
    wait(&mut host, "the first snapshot", |_| {
        store
            .load_sidebar_snapshot()
            .is_ok_and(|s| s.channels.len() == 1 && !s.topics.is_empty())
    });
    poll_for(&mut host, Duration::from_millis(500));
    // The model does not know this user, so any full rewrite would drop the row.
    let sentinel = UserSummary {
        id: UserId(999),
        full_name: "Sentinel".to_owned(),
        is_bot: false,
        is_active: true,
        avatar_url: None,
    };
    store.upsert_user(&sentinel).expect("queued");
    store.flush_drafts().expect("written");

    bench
        .server
        .post_as(77, "Newcomer", CHANNEL.0, "fresh topic", "<p>hi</p>", &[]);
    let dm = bench
        .server
        .post_dm_as(78, "Second Newcomer", &[ME], "<p>hi</p>", &[]);
    bench.server.set_user_topic_server(CHANNEL.0, TOPIC, 1);
    bench.server.rename_realm_user(FRIEND, "Renamed Friend");
    bench.server.create_channel(6, "extra");
    let dm_key = ConversationKey::direct_message([UserId(78), UserId(ME)]);
    wait(&mut host, "the events", |h| {
        let a = active(h);
        a.dm_conversations.iter().any(|d| d.key == dm_key)
            && a.unread.is_topic_muted(CHANNEL, TOPIC)
            && a.users[&UserId(FRIEND)].full_name == "Renamed Friend"
            && a.channels.contains_key(&ChannelId(6))
    });
    drop(host);

    let snap = bench.store(&id).load_sidebar_snapshot().expect("snapshot");
    let user = |id: u64| {
        let user = snap.users.iter().find(|u| u.id == UserId(id));
        user.map(|u| u.full_name.as_str())
    };
    assert_eq!(user(999), Some("Sentinel"), "a full rewrite ran");
    assert_eq!(user(77), Some("Newcomer"));
    assert_eq!(user(78), Some("User 78"), "as zmock names recipients");
    assert_eq!(user(FRIEND), Some("Renamed Friend"));
    assert!(snap.channels.iter().any(|c| c.name == "extra"));
    let topics = snap
        .topics
        .iter()
        .find(|(c, _)| *c == CHANNEL)
        .expect("topics");
    assert!(topics.1.iter().any(|t| t.name == "fresh topic"));
    let cached_dm = snap
        .dm_conversations
        .iter()
        .find(|d| ConversationKey::direct_message(d.user_ids.iter().copied()) == dm_key);
    assert_eq!(cached_dm.map(|d| d.max_message_id), Some(MessageId(dm)));
    assert_eq!(
        snap.user_topics,
        [(CHANNEL, TOPIC.to_owned(), VisibilityPolicy::Muted)]
    );
}

#[test]
fn jumping_to_the_latest_messages_works_offline() {
    let data = tempfile::tempdir().expect("tempdir");
    let last = MESSAGE_WINDOW_CAPACITY as u64 + 200;
    let rows: Vec<_> = (1..=last).map(|i| cached_row(i, "cached")).collect();
    offline_account(data.path(), &rows);

    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    while !host.view.conversation.detached {
        let first = shown(&host)[0];
        assert!(first > 1, "never detached");
        act(&mut host, load_older(first));
    }
    assert!(!shown(&host).contains(&last));
    act(&mut host, UiAction::JumpToLatest);
    assert!(!host.view.conversation.detached);
    assert_eq!(shown(&host), (last - 49..=last).collect::<Vec<_>>());
}

/// An Account in `data_dir` that is never online, with `rows` cached and the Topic open.
fn offline_account(data_dir: &Path, rows: &[StoredMessage]) -> AccountId {
    let id = AccountId("acct-offline".to_owned());
    let mut index = AccountIndex::load(data_dir).expect("index");
    index
        .upsert(entry(&id, "https://chat.zune.test/", ME))
        .expect("entry");
    index.save().expect("saved");
    let mut store = open_store(data_dir, &id);
    store.upsert_messages(rows).expect("rows");
    store
        .set_sync_value(
            "active_conversation",
            &serde_json::to_string(&topic()).expect("json"),
        )
        .expect("open Topic");
    id
}

/// A GIF of `frames` frames, each `side` by `side` pixels of one colour, without compression:
/// a clear code before the dictionary would grow keeps every code at 8 bits.
fn gif(side: u16, frames: u8) -> Vec<u8> {
    let [lo, hi] = side.to_le_bytes();
    let mut out = b"GIF89a".to_vec();
    // A global table of 128 greys.
    out.extend([lo, hi, lo, hi, 0b1111_0110, 0, 0]);
    out.extend((0..128u8).flat_map(|i| [i, i, i]));
    for frame in 0..frames {
        // A tenth of a second.
        out.extend([0x21, 0xf9, 4, 0, 10, 0, 0, 0]);
        out.extend([0x2c, 0, 0, 0, 0, lo, hi, lo, hi, 0, 7]);
        let mut codes = Vec::new();
        for i in 0..usize::from(side) * usize::from(side) {
            if i % 120 == 0 {
                codes.push(128);
            }
            codes.push(frame);
        }
        codes.push(129);
        for block in codes.chunks(255) {
            out.push(block.len() as u8);
            out.extend(block);
        }
        out.push(0);
    }
    out.push(0x3b);
    out
}

fn upload_url(n: u64) -> String {
    format!("https://chat.zune.test/user_uploads/2/{n}.gif")
}

/// A cached message showing the upload `n`.
fn image_row(n: u64) -> StoredMessage {
    StoredMessage {
        content_html: format!("<p><img src=\"{}\"></p>", upload_url(n)),
        ..cached_row(n, "image")
    }
}

fn block_image_row(n: u64) -> StoredMessage {
    let u = upload_url(n);
    StoredMessage {
        content_html: format!(
            "<div class=\"message_inline_image\"><a href=\"{u}\"><img src=\"{u}\"></a></div>"
        ),
        ..cached_row(n, "image")
    }
}

#[test]
fn an_animation_counts_what_it_really_holds() {
    let data = tempfile::tempdir().expect("tempdir");
    let id = offline_account(data.path(), &[image_row(1), image_row(2)]);
    let media = MediaCache::open(data.path(), &id).expect("media cache");
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    host.start_runtime(Some(Arc::new(|| {})));

    // Under the streaming limit every frame is decoded: 10 frames of 160 kB.
    media.put(&upload_url(1), &gif(200, 10)).expect("cached");
    act(&mut host, UiAction::OpenConversation(topic()));
    wait(&mut host, "the small animation", |h| {
        h.view.media.len() == 1
    });
    let small = host.view.media_bytes();
    assert!(small >= 10 * 200 * 200 * 4, "{small}");

    // Over it, the frames are decoded as they play: 24 of them would take 34 MB.
    media.put(&upload_url(2), &gif(600, 24)).expect("cached");
    act(&mut host, UiAction::OpenConversation(topic()));
    wait(&mut host, "the large animation", |h| {
        h.view.media.len() == 2
    });
    let large = host.view.media_bytes() - small;
    assert!((600 * 600 * 4..16 << 20).contains(&large), "{large}");
}

#[test]
fn scrolling_back_to_a_dropped_image_wakes_the_host_to_decode_it() {
    // 640 px squares fit the BlockImage 2x slot and take at least 1.56 MiB each, so 45 exceed
    // the 64 MiB cap.
    const N: u64 = 45;
    let data = tempfile::tempdir().expect("tempdir");
    let rows: Vec<_> = (1..=N).map(block_image_row).collect();
    let id = offline_account(data.path(), &rows);
    let media = MediaCache::open(data.path(), &id).expect("media cache");
    let image = gif(640, 1);
    for n in 1..=N {
        media.put(&upload_url(n), &image).expect("cached");
    }
    let (tx, wakes) = mpsc::channel();
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    host.start_runtime(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let mut ui = Runtime::new(host, app::view, (1000.0, 700.0), Env::new(true, 1.0));
    // Draws once, then polls only when woken, as the event loop does.
    let run = |ui: &mut Runtime<AppHost>, what: &str, done: &dyn Fn(&AppHost) -> bool| {
        let deadline = Instant::now() + TIMEOUT;
        while !done(&ui.state) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                wakes
                    .recv_timeout(left.min(Duration::from_secs(10)))
                    .is_ok(),
                "no wake for {what}: {} images, {} wanted",
                ui.state.view.media.len(),
                ui.state.view.referenced_media_urls().len()
            );
            while wakes.try_recv().is_ok() {}
            ui.update(|host, _tx| {
                host.poll_once();
            });
            ui.frame(1.0 / 60.0);
        }
    };
    ui.frame(1.0 / 60.0);
    ui.update(|host, _tx| {
        host.poll_once();
    });
    let has = |h: &AppHost, n: u64| h.view.media.contains(&upload_url(n));
    // Everything asked for is decoded, and some of it was dropped to make room.
    let settled = |h: &AppHost| {
        let kept = h.view.media.len();
        kept > 0 && kept < N as usize && h.view.referenced_media_urls().len() == kept
    };
    run(&mut ui, "the first images", &settled);
    assert!(ui.state.view.media_bytes() <= zui::MEDIA_BYTE_CAP);
    assert!(
        has(&ui.state, N) && !has(&ui.state, 1),
        "the oldest was dropped"
    );

    // Scroll to the top. Nothing else happens: no event, no message, no input to the host.
    let (x, y) = ui.find("messages").expect("the message list");
    ui.pointer_move(x, y);
    for _ in 0..80 {
        ui.wheel(x, y, 400.0);
        ui.frame(1.0 / 60.0);
    }
    run(&mut ui, "the dropped image", &|h| has(h, 1));
    assert!(ui.state.view.media_bytes() <= zui::MEDIA_BYTE_CAP);
}

#[test]
fn a_new_image_that_pushes_out_a_small_one_on_screen_wakes_the_host() {
    let data = tempfile::tempdir().expect("tempdir");
    let rows: Vec<_> = (1..=3).map(image_row).collect();
    let id = offline_account(data.path(), &rows);
    let (tx, wakes) = mpsc::channel();
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    host.start_runtime(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let mut ui = Runtime::new(host, app::view, (1000.0, 1600.0), Env::new(true, 1.0));
    ui.frame(1.0 / 60.0);
    // All three are on screen. The first two fill the memory cap exactly.
    let pixels = || rune::Pixels::from_rgba(1, 1, vec![0; 4]);
    let view = &mut ui.state.view;
    view.insert_media(upload_url(1), pixels(), 1);
    view.insert_media(upload_url(2), pixels(), zui::MEDIA_BYTE_CAP - 1);
    assert_eq!(view.media.len(), 2);

    // The third pushes out both, and then there is room for the first again.
    let media = MediaCache::open(data.path(), &id).expect("media cache");
    for n in [1, 3] {
        media.put(&upload_url(n), &gif(8, 1)).expect("cached");
    }
    let has = |h: &AppHost, n: u64| h.view.media.contains(&upload_url(n));
    act(&mut ui.state, UiAction::OpenConversation(topic()));
    // No frame is drawn, so only the host itself can notice.
    let run = |host: &mut AppHost, n: u64| {
        while !has(host, n) {
            assert!(
                wakes.recv_timeout(Duration::from_secs(5)).is_ok(),
                "no wake for image {n}"
            );
            host.poll_once();
        }
    };
    run(&mut ui.state, 3);
    assert!(!has(&ui.state, 2));
    run(&mut ui.state, 1);
    assert!(has(&ui.state, 3) && !has(&ui.state, 2));
}

#[test]
fn unread_messages_seen_offline_are_marked_read_after_reconnecting() {
    let (bench, _) = Bench::new(2);
    let (mut host, _) = bench.connect();
    host.set_seen_debounce(Duration::from_millis(20));
    act(&mut host, UiAction::SetAutoMarkRead(true));
    let unread = bench
        .server
        .post_as(FRIEND, "Mock Friend", CHANNEL.0, TOPIC, "<p>new</p>", &[]);
    wait(&mut host, "an unread message", |h| {
        shown(h).contains(&unread)
    });
    go_offline(&bench, &mut host);

    let mut ui = Runtime::new(host, app::view, (1000.0, 700.0), Env::new(true, 1.0));
    let pump = |ui: &mut Runtime<AppHost>| {
        ui.update(|host, _tx| {
            host.poll_once();
        });
        ui.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(2));
    };
    let is_unread = |h: &AppHost| active(h).unread.is_unread(MessageId(unread));
    pump(&mut ui);
    ui.state.set_window_focused(true);
    for _ in 0..60 {
        pump(&mut ui);
    }
    assert!(is_unread(&ui.state), "nothing is marked read offline");

    bench.server.set_blackout(None);
    let deadline = Instant::now() + TIMEOUT;
    while is_unread(&ui.state) {
        assert!(Instant::now() < deadline, "still unread after reconnecting");
        pump(&mut ui);
    }
}

#[test]
fn large_images_follow_each_other_without_other_events() {
    let data = tempfile::tempdir().expect("tempdir");
    let rows: Vec<_> = (1..=4).map(image_row).collect();
    let id = offline_account(data.path(), &rows);
    let media = MediaCache::open(data.path(), &id).expect("media cache");
    // Over two megapixels each. The last two are the same file.
    for (n, side) in [(1, 1500), (2, 1501), (3, 1502), (4, 1502)] {
        media.put(&upload_url(n), &gif(side, 1)).expect("cached");
    }
    let (tx, wakes) = mpsc::channel();
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    host.start_runtime(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    host.poll_once();
    while host.view.media.len() < 4 {
        assert!(
            wakes.recv_timeout(Duration::from_secs(10)).is_ok(),
            "no wake after {} images",
            host.view.media.len()
        );
        host.poll_once();
    }
}

/// Writes a deflate stream with the fixed Huffman codes of RFC 1951.
#[derive(Default)]
struct Deflate {
    out: Vec<u8>,
    bits: u64,
    len: u32,
}

impl Deflate {
    /// Appends `count` bits of `value`, the lowest first.
    fn put(&mut self, value: u32, count: u32) {
        self.bits |= u64::from(value) << self.len;
        self.len += count;
        while self.len >= 8 {
            self.out.push(self.bits as u8);
            self.bits >>= 8;
            self.len -= 8;
        }
    }

    /// Appends a Huffman code, which goes highest bit first.
    fn code(&mut self, code: u32, count: u32) {
        self.put(code.reverse_bits() >> (32 - count), count);
    }

    /// Appends a byte below 144.
    fn literal(&mut self, byte: u8) {
        assert!(byte < 144);
        self.code(0x30 + u32::from(byte), 8);
    }

    /// Repeats the last byte `n` times, for the `n` that [`png_photo`] needs.
    fn repeat(&mut self, n: u32) {
        match n {
            258 => self.code(0xc5, 8),
            195..=226 => {
                self.code(0xc3, 8);
                self.put(n - 195, 5);
            }
            _ => panic!("no code for a run of {n}"),
        }
        // Distance 1.
        self.code(0, 5);
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |c, _| {
            (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())
        })
    })
}

/// The size of a 24 megapixel photo.
const WIDTH: u32 = 6000;
const HEIGHT: u32 = 4000;

/// A photo as RGB PNG: black at the top, and one step lighter every 16 rows.
fn png_photo() -> Vec<u8> {
    let mut deflate = Deflate::default();
    // The last block, with fixed codes.
    deflate.put(0b011, 3);
    // Adler-32 of the rows, a run of equal bytes at a time.
    let (mut a, mut b) = (1u64, 0u64);
    let mut sum = |byte: u8, n: u64| {
        let byte = u64::from(byte);
        b = (b + n * a + byte * (n * (n + 1) / 2)) % 65521;
        a = (a + n * byte) % 65521;
    };
    for row in 0..HEIGHT {
        // Filter 2 stores the difference from the row above, the same for the whole row.
        let step = u8::from(row > 0 && row % 16 == 0);
        deflate.literal(2);
        deflate.literal(step);
        for _ in 0..69 {
            deflate.repeat(258);
        }
        deflate.repeat(WIDTH * 3 - 1 - 69 * 258);
        sum(2, 1);
        sum(step, u64::from(WIDTH) * 3);
    }
    // End of block, then up to the next whole byte.
    deflate.code(0, 7);
    deflate.put(0, 7);
    let mut zlib = vec![0x78, 0x01];
    zlib.extend(deflate.out);
    zlib.extend(((b << 16 | a) as u32).to_be_bytes());

    let mut header = [WIDTH.to_be_bytes(), HEIGHT.to_be_bytes()].concat();
    header.extend([8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", header), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        let chunk = [kind.as_slice(), &data].concat();
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(&chunk);
        png.extend(crc32(&chunk).to_be_bytes());
    }
    png
}

/// The same photo as a baseline colour JPEG, which is what phones and cameras send. Rune holds
/// the whole source while it scales one down, where it reads a PNG row by row. Both sides have to
/// be multiples of 8, and past 4096 rows the photo stays white.
fn jpeg_photo(width: u32, height: u32) -> Vec<u8> {
    let mut jpeg = vec![0xff, 0xd8];
    let mut segment = |marker: u8, data: &[u8]| {
        jpeg.extend([0xff, marker]);
        jpeg.extend((data.len() as u16 + 2).to_be_bytes());
        jpeg.extend(data);
    };
    // Every coefficient in steps of 8, so the mean of a block is stored as it is.
    segment(0xdb, &[[0].as_slice(), &[8; 64]].concat());
    let [h0, h1] = (height as u16).to_be_bytes();
    let [w0, w1] = (width as u16).to_be_bytes();
    let frame = [8, h0, h1, w0, w1, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0];
    segment(0xc0, &frame);
    // Changes of the mean by 0, 1, or 8 bits, coded as 0, 10, and 110.
    let mut means = [0; 20];
    means[1..4].fill(1);
    means[17..].copy_from_slice(&[0, 1, 8]);
    segment(0xc4, &means);
    // Nothing but "the rest of the block is flat", coded as 0.
    let mut rest = [0; 18];
    rest[0] = 0x10;
    rest[1] = 1;
    segment(0xc4, &rest);
    segment(0xda, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);

    let (mut bits, mut len) = (0u64, 0u32);
    let mut put = |value: u64, count: u32| {
        bits = bits << count | value;
        len += count;
        while len >= 8 {
            len -= 8;
            let byte = (bits >> len) as u8;
            jpeg.push(byte);
            if byte == 0xff {
                jpeg.push(0);
            }
        }
    };
    for row in 0..height / 8 {
        for column in 0..width / 8 {
            match (row, column) {
                // 128 below the middle grey.
                (0, 0) => put(0b110_0111_1111, 11),
                (_, 0) if row % 2 == 0 => put(0b101, 3),
                _ => put(0, 1),
            }
            // The end of that block, then two flat blocks of no colour.
            put(0, 5);
        }
    }
    put(0x7f, 7);
    jpeg.extend([0xff, 0xd9]);
    jpeg
}

#[test]
fn a_24_megapixel_photo_is_scaled_down_and_shown() {
    for (kind, photo) in [("PNG", png_photo()), ("JPEG", jpeg_photo(WIDTH, HEIGHT))] {
        let data = tempfile::tempdir().expect("tempdir");
        let id = offline_account(data.path(), &[block_image_row(1)]);
        let media = MediaCache::open(data.path(), &id).expect("media cache");
        media.put(&upload_url(1), &photo).expect("cached");

        let mut host = AppHost::new_offline(
            data.path().to_path_buf(),
            Arc::new(MemorySecretStore::new()),
        );
        host.start_runtime(Some(Arc::new(|| {})));
        // An image that fails to decode is never tried again, so this would time out.
        wait(&mut host, &format!("the {kind} photo"), |h| {
            h.view.media.contains(&upload_url(1))
        });
        let bytes = host.view.media_bytes();
        assert!(bytes <= 16 << 20, "{kind}: {bytes} bytes");
        let (width, height, rgba) = host
            .view
            .media
            .pixels(&upload_url(1))
            .and_then(rune::Pixels::to_rgba)
            .expect("pixels");
        assert!((640..=2048).contains(&width), "{width} x {height}");
        assert!((width * 2).abs_diff(height * 3) <= 3, "{width} x {height}");
        // The whole photo is there: black at the top, 249 at the bottom.
        let red = |row: u32| rgba[(row * width * 4) as usize];
        for (row, want) in [(0, 0), (height / 2, 125), (height - 1, 249)] {
            let red = red(row);
            assert!(red.abs_diff(want) <= 2, "{kind}, row {row}: {red}");
        }
    }
}

#[test]
fn a_67_megapixel_photo_is_refused_and_the_next_one_shows() {
    let data = tempfile::tempdir().expect("tempdir");
    let id = offline_account(data.path(), &[image_row(1), image_row(2)]);
    let media = MediaCache::open(data.path(), &id).expect("media cache");
    for (n, photo) in [(1, jpeg_photo(8192, 8192)), (2, jpeg_photo(WIDTH, HEIGHT))] {
        media.put(&upload_url(n), &photo).expect("cached");
    }
    let mut host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    host.start_runtime(Some(Arc::new(|| {})));
    let has = |h: &AppHost, n: u64| h.view.media.contains(&upload_url(n));
    // Large images are decoded in order, so the first one has failed by then.
    wait(&mut host, "the smaller photo", |h| has(h, 2));
    poll_for(&mut host, Duration::from_millis(100));
    assert!(!has(&host, 1));
}

/// What is on disk for the Account `id`: its database files, then its image directory.
fn stored_files(data_dir: &Path, id: &AccountId) -> Vec<PathBuf> {
    let db = account_db_path(data_dir, id).expect("path");
    [
        "sqlite3",
        "sqlite3-wal",
        "sqlite3-shm",
        "outbox.sqlite3",
        "outbox.sqlite3-wal",
        "outbox.sqlite3-shm",
    ]
    .map(|extension| db.with_extension(extension))
    .into_iter()
    .chain([data_dir.join("media").join(id.as_str())])
    .filter(|path| path.exists())
    .collect()
}

fn indexed(data_dir: &Path) -> Vec<AccountId> {
    let index = AccountIndex::load(data_dir).expect("index");
    index
        .entries()
        .iter()
        .map(|e| e.account_id.clone())
        .collect()
}

/// Removed Accounts that something may be left of.
fn unfinished(data_dir: &Path) -> Vec<AccountId> {
    let index = AccountIndex::load(data_dir).expect("index");
    index.pending_removals().to_vec()
}

fn secret(bench: &Bench, id: &AccountId) -> Option<String> {
    bench.secrets.get(id.as_str()).expect("secret store")
}

#[test]
fn removing_an_organization_leaves_nothing_of_it() {
    let (bench, _) = Bench::new(3);
    let (other, _) = Bench::new(2);
    let dir = bench.data.path();
    let (mut host, first) = bench.connect();
    other.sign_in(&mut host);
    wait(&mut host, "the second Organization", |h| {
        h.app_state.accounts.len() == 2
            && active(h).id != first
            && settled(h)
            && !shown(h).is_empty()
    });
    let second = active(&host).id.clone();
    let kept = shown(&host);
    for id in [&first, &second] {
        let media = MediaCache::open(dir, id).expect("media cache");
        media.put(&upload_url(1), &gif(8, 1)).expect("cached");
    }

    // Leave something of the first one in every place that keeps state for an Account.
    act(&mut host, UiAction::SelectAccount(first.clone()));
    wait(&mut host, "the first Organization", |h| {
        settled(h) && shown(h).len() == 3
    });
    host.view.composer.body.replace_text("half a thought");
    host.poll_once();
    let pixels = rune::Pixels::from_rgba(1, 1, vec![0; 4]);
    host.view.insert_media(upload_url(1), pixels, 4);
    host.view.open_spoilers.insert((MessageId(1), 0));
    for id in [&first, &second] {
        host.view
            .shared
            .sign_in_required
            .insert(id.clone(), prompt(&bench, SignInReason::AuthRejected));
        host.view.sidebar_people_expanded.insert(id.clone(), true);
        host.view
            .collapsed_channels
            .insert(id.clone(), [CHANNEL].into());
        assert_eq!(stored_files(dir, id).len(), 4);
        assert!(secret(&bench, id).is_some());
    }
    assert_eq!(bench.server.live_queues().len(), 1);
    assert_eq!(other.server.live_queues().len(), 1);

    act(&mut host, UiAction::RemoveAccount(first.clone()));
    // Gone from the disk and the window in the same poll.
    assert_eq!(stored_files(dir, &first), [] as [PathBuf; 0]);
    assert_eq!(indexed(dir), std::slice::from_ref(&second));
    assert_eq!(host.app_state.accounts.len(), 1);
    assert_eq!(active(&host).id, second);
    assert_eq!(host.view.organizations.len(), 1);
    assert!(host.view.organizations[0].active);
    assert_eq!(shown(&host), kept, "the other one is open");
    assert!(host.view.composer.body.text.is_empty());
    assert!(host.view.media.is_empty() && host.view.open_spoilers.is_empty());
    assert!(!host.view.shared.sign_in_required.contains_key(&first));
    assert!(!host.view.collapsed_channels.contains_key(&first));
    assert!(!host.view.sidebar_people_expanded.contains_key(&first));
    assert!(host.view.sidebar_people_expanded.contains_key(&second));
    assert!(host.view.shared.sign_in_required.contains_key(&second));
    assert!(host.view.collapsed_channels.contains_key(&second));
    assert!(!host.view.login.open);

    // Its supervisor deletes its queue, and its key goes, in the background.
    wait(&mut host, "the first server to be left", |_| {
        bench.server.live_queues().is_empty()
            && secret(&bench, &first).is_none()
            && unfinished(dir).is_empty()
    });
    let news = other.post("still here");
    wait(&mut host, "a message in the other one", |h| {
        shown(h).contains(&news)
    });
    assert_eq!(other.server.live_queues().len(), 1);
    assert!(secret(&bench, &second).is_some());
    assert_eq!(stored_files(dir, &second).len(), 4);
    // Removing it again, as from a second click, changes nothing.
    act(&mut host, UiAction::RemoveAccount(first.clone()));
    assert_eq!(host.app_state.accounts.len(), 1);
    drop(host);

    let mut host = bench.host();
    wait(&mut host, "the other one after a restart", settled);
    assert_eq!(host.app_state.accounts.len(), 1);
    assert_eq!(active(&host).id, second);
    assert_eq!(stored_files(dir, &first), [] as [PathBuf; 0]);
    assert!(bench.server.live_queues().is_empty());

    // Quitting right after removing the last one still deletes its queue and its key.
    act(&mut host, UiAction::RemoveAccount(second.clone()));
    assert!(host.app_state.accounts.is_empty() && host.app_state.active_account.is_none());
    assert!(host.view.organizations.is_empty() && shown(&host).is_empty());
    let login = &host.view.login;
    assert!(login.open && !login.submitting && login.error.is_none());
    assert!(login.realm_url.text.is_empty() && login.api_key.text.is_empty());
    drop(host);
    assert!(other.server.live_queues().is_empty());
    assert_eq!(secret(&bench, &second), None);
    assert_eq!(stored_files(dir, &second), [] as [PathBuf; 0]);
    assert!(indexed(dir).is_empty() && unfinished(dir).is_empty());

    let host = bench.host();
    assert!(host.app_state.accounts.is_empty() && host.view.login.open);
}

#[test]
fn a_search_of_two_connected_organizations_follows_what_changes_in_either() {
    let (bench, _) = Bench::new(1);
    let (other, _) = Bench::new(1);
    let ours = bench.post("walrusword ours");
    let theirs = other.post("walrusword theirs");
    let (mut host, first) = bench.connect();
    other.sign_in(&mut host);
    wait(&mut host, "the second Organization", |h| {
        active(h).id != first && settled(h) && shown(h).contains(&theirs)
    });
    let second = active(&host).id.clone();
    act(&mut host, UiAction::SelectAccount(first.clone()));
    wait(&mut host, "the first Organization", |h| {
        settled(h) && shown(h).contains(&ours)
    });

    act(
        &mut host,
        UiAction::SearchAllOrganizations("walrusword".to_owned()),
    );
    // Connected, and still answered from the caches in the same poll.
    let from = |h: &AppHost| -> Vec<_> {
        let hits = &active(h).all_org_hits;
        let of = |id: &AccountId| hits.iter().filter(|h| &h.account_id == id).count();
        vec![of(&first), of(&second)]
    };
    assert_eq!(from(&host), [1, 1]);
    let name = &active(&host).realm_name;
    assert!(!name.is_empty());
    // Both mock servers have the same name, so the user's follows it.
    let rows = &host.view.conversation.messages;
    assert!(
        rows.iter()
            .all(|m| m.conversation_label.starts_with(&format!("{name} (")))
    );

    // An edit that takes the word away, and a deletion, both in the Organization not on screen.
    let again = other.post("walrusword again");
    act(
        &mut host,
        UiAction::SearchAllOrganizations("walrusword".to_owned()),
    );
    wait(&mut host, "the new message in the cache", |h| {
        let acct = h.app_state.account(&second);
        acct.is_some_and(|a| a.open_message(MessageId(again)).is_some())
    });
    act(
        &mut host,
        UiAction::SearchAllOrganizations("walrusword".to_owned()),
    );
    assert_eq!(from(&host), [1, 2]);
    assert!(
        other
            .server
            .edit_message(again, "<p>nothing here</p>", 1_797_765_000)
    );
    wait(&mut host, "the edited message to go", |h| from(h) == [1, 1]);
    assert!(other.server.delete_message_server(theirs));
    wait(&mut host, "the deleted message to go", |h| {
        from(h) == [1, 0]
    });
    assert_eq!(active(&host).id, first);
    assert_eq!(host.view.conversation.messages.len(), 1);
}

#[test]
fn a_search_drops_a_result_deleted_while_its_organization_was_away() {
    let (bench, _) = Bench::new(1);
    let (other, _) = Bench::new(1);
    bench.post("walrusword ours");
    let theirs = other.post("walrusword theirs");
    let (mut host, first) = bench.connect();
    other.sign_in(&mut host);
    wait(&mut host, "the second Organization", |h| {
        active(h).id != first && settled(h) && shown(h).contains(&theirs)
    });
    let second = active(&host).id.clone();
    act(&mut host, UiAction::SelectAccount(first.clone()));
    act(
        &mut host,
        UiAction::SearchAllOrganizations("walrusword".to_owned()),
    );
    let from_second = |h: &AppHost| {
        let hits = active(h).all_org_hits.iter();
        hits.filter(|h| h.account_id == second).count()
    };
    assert_eq!(from_second(&host), 1);

    // The queue is gone, so no event ever names the deleted message.
    other.server.set_blackout(Some(Fault::Status(503)));
    other.server.expire_all_queues();
    wait(&mut host, "backoff", |h| {
        let acct = h.app_state.account(&second).expect("second");
        matches!(acct.connection, ConnectionState::Backoff { .. })
    });
    assert!(other.server.delete_message_server(theirs));
    other.server.set_blackout(None);
    wait(&mut host, "the deleted message to go", |h| {
        from_second(h) == 0
    });
    assert_eq!(active(&host).id, first);
    assert_eq!(host.view.conversation.messages.len(), 1);
    let store = bench.store(&second);
    wait(&mut host, "the cache to lose the deleted message", |_| {
        store.search_fts("theirs", 5).unwrap().is_empty()
    });
}

#[test]
fn an_organization_removed_while_offline_loses_its_key_too() {
    let (bench, _) = Bench::new(2);
    let (host, id) = bench.connect();
    drop(host);
    // Never started, so there is no network runtime.
    let dir = bench.data.path();
    let mut host = AppHost::new_offline(dir.to_path_buf(), bench.secrets.clone());
    act(&mut host, UiAction::RemoveAccount(id.clone()));
    assert_eq!(secret(&bench, &id), None);
    assert_eq!(stored_files(dir, &id), [] as [PathBuf; 0]);
    assert!(indexed(dir).is_empty() && host.view.login.open);
    assert!(unfinished(dir).is_empty());
}

/// A keychain that can take as long as a test wants to save a key, or refuse to delete one.
#[derive(Default)]
struct Keychain {
    keys: MemorySecretStore,
    /// Saving a key waits while this is set.
    held: AtomicBool,
    /// Deleting a key fails while this is set.
    locked: AtomicBool,
    /// Reading a key fails while this is set.
    unreadable: AtomicBool,
    /// Whether a key is being saved.
    saving: AtomicBool,
}

impl SecretStore for Keychain {
    fn get(&self, account_id: &str) -> Result<Option<String>, PlatformError> {
        if self.unreadable.load(Ordering::SeqCst) {
            return Err(PlatformError::Backend("locked".to_owned()));
        }
        self.keys.get(account_id)
    }

    fn set(&self, account_id: &str, secret: &str) -> Result<(), PlatformError> {
        self.saving.store(true, Ordering::SeqCst);
        while self.held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let saved = self.keys.set(account_id, secret);
        self.saving.store(false, Ordering::SeqCst);
        saved
    }

    fn delete(&self, account_id: &str) -> Result<(), PlatformError> {
        if self.locked.load(Ordering::SeqCst) {
            return Err(PlatformError::Backend("locked".to_owned()));
        }
        self.keys.delete(account_id)
    }
}

#[test]
fn quitting_while_a_sign_in_saves_its_key_still_deletes_the_key_of_a_removed_organization() {
    let (bench, _) = Bench::new(2);
    let dir = bench.data.path();
    let keychain = Arc::new(Keychain::default());
    let (mut host, id) = bench.connect_with(keychain.clone());
    keychain.held.store(true, Ordering::SeqCst);
    bench.sign_in(&mut host);
    wait(&mut host, "the sign-in to save its key", |_| {
        keychain.saving.load(Ordering::SeqCst)
    });
    act(&mut host, UiAction::RemoveAccount(id.clone()));

    // The user answers the keychain's prompt while Piluz is quitting.
    let release = keychain.clone();
    let answer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        release.held.store(false, Ordering::SeqCst);
    });
    let started = Instant::now();
    host.shutdown();
    let took = started.elapsed();
    answer.join().expect("answered");
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert_eq!(keychain.get(id.as_str()).expect("keychain"), None);
    drop(host);
    assert!(indexed(dir).is_empty());

    // The sign-in was cut short, so the next start looks for its key once more.
    assert_eq!(unfinished(dir), [id]);
    let mut host = bench.host_with(keychain);
    assert!(host.app_state.accounts.is_empty() && host.view.login.open);
    wait(&mut host, "nothing left to delete", |_| {
        unfinished(dir).is_empty()
    });
}

#[test]
fn an_api_key_that_could_not_be_deleted_goes_on_the_next_start() {
    let (bench, _) = Bench::new(2);
    let dir = bench.data.path();
    let keychain = Arc::new(Keychain::default());
    let (mut host, id) = bench.connect_with(keychain.clone());
    let key = || keychain.get(id.as_str()).expect("keychain");
    keychain.locked.store(true, Ordering::SeqCst);
    act(&mut host, UiAction::RemoveAccount(id.clone()));
    drop(host);
    assert!(key().is_some());
    assert!(indexed(dir).is_empty());
    assert_eq!(unfinished(dir), std::slice::from_ref(&id));

    // It is still locked, and a database file came back, as from a backup.
    drop(open_store(dir, &id));
    let mut host = bench.host_with(keychain.clone());
    assert!(host.app_state.accounts.is_empty() && host.view.login.open);
    assert_eq!(stored_files(dir, &id), [] as [PathBuf; 0]);
    poll_for(&mut host, Duration::from_millis(100));
    assert_eq!(unfinished(dir), std::slice::from_ref(&id));
    drop(host);
    assert!(key().is_some());

    keychain.locked.store(false, Ordering::SeqCst);
    let mut host = bench.host_with(keychain.clone());
    wait(&mut host, "nothing left to delete", |_| {
        key().is_none() && unfinished(dir).is_empty()
    });
}

#[test]
fn signing_in_again_never_brings_back_what_a_removal_left() {
    // The files are found by the start, or come back after it.
    let (bench, ids) = Bench::new(3);
    let dir = bench.data.path();
    let keychain = Arc::new(Keychain::default());
    let (host, id) = bench.connect_with(keychain.clone());
    drop(host);
    let old = 1;
    let leave_files = || {
        let mut store = open_store(dir, &id);
        store
            .upsert_messages(&[cached_row(old, "old")])
            .expect("rows");
        let text = DraftText("old draft".to_owned());
        store
            .save_draft_debounced(&draft_key(), &text)
            .expect("Draft");
    };
    // As after a crash halfway through the removal.
    let mut index = AccountIndex::load(dir).expect("index");
    index.mark_pending_removal(id.clone()).expect("marked");
    index.save().expect("saved");
    keychain.locked.store(true, Ordering::SeqCst);

    let mut host = bench.host_with(keychain.clone());
    assert_eq!(stored_files(dir, &id), [] as [PathBuf; 0]);
    leave_files();
    bench.sign_in(&mut host);
    wait(&mut host, "the new sign-in", |h| {
        settled(h) && shown(h) == ids
    });
    assert_eq!(active(&host).id, id);
    assert!(active(&host).drafts.is_empty());
    let store = bench.store(&id);
    let rows = store.load_recent_messages(&topic(), 50).expect("rows");
    assert!(rows.iter().all(|m| m.id.0 != old));
    assert_eq!(indexed(dir), std::slice::from_ref(&id));
    assert!(unfinished(dir).is_empty());
    drop((store, host));

    // The new key stays, also once the keychain works again.
    keychain.locked.store(false, Ordering::SeqCst);
    let mut host = bench.host_with(keychain);
    wait(&mut host, "the connection after a restart", settled);
}

#[test]
fn signing_in_again_around_a_removal_keeps_the_new_key() {
    // Removed just before the sign-in starts, and while it is on its way.
    for in_flight in [false, true] {
        let (bench, ids) = Bench::new(3);
        let (mut host, id) = bench.connect();
        host.view.composer.body.replace_text("half a thought");
        host.poll_once();
        bench.sign_in(&mut host);
        if in_flight {
            let delay = Fault::Delay(Duration::from_secs(2));
            bench.server.push_fault_for("/api/v1/register", delay);
            host.poll_once();
        }
        act(&mut host, UiAction::RemoveAccount(id.clone()));
        assert!(host.app_state.accounts.is_empty());
        assert!(host.view.login.open && host.view.login.submitting);
        wait(&mut host, "the new sign-in", |h| {
            settled(h) && shown(h) == ids
        });
        assert_eq!(active(&host).id, id);
        assert!(active(&host).drafts.is_empty(), "a new Account");
        assert!(!host.view.login.open);
        drop(host);

        let mut host = bench.host();
        wait(&mut host, "the connection after a restart", settled);
        assert_eq!(indexed(bench.data.path()), [id]);
    }
}

#[test]
fn the_cache_is_pruned_on_start_and_on_a_new_queue_but_not_in_the_open_conversation() {
    let (bench, ids) = Bench::new(3);
    // Every new queue would cache the one Direct Message of the mock server again.
    assert!(bench.server.delete_message_server(103));
    let (host, id) = bench.connect();
    drop(host);
    let elsewhere = ConversationKey::channel_topic(CHANNEL, "elsewhere");
    // Newer than everything in the open Topic, so by age alone that would go first.
    let first = 1_000_000;
    let limit = DEFAULT_MAX_CACHED_MESSAGES as u64;
    // More than ten batches past the limit.
    let extra = 10_040;
    let rows = |ids: std::ops::Range<u64>| -> Vec<StoredMessage> {
        ids.map(|i| StoredMessage {
            conversation: elsewhere.clone(),
            ..cached_row(i, "elsewhere")
        })
        .collect()
    };
    let mut store = bench.store(&id);
    store
        .upsert_messages(&rows(first..first + limit + extra))
        .expect("rows");
    let count = |store: &AccountStore| store.stats().expect("stats").message_count;
    let open = |store: &AccountStore| -> Vec<u64> {
        let rows = store.load_recent_messages(&topic(), 50).expect("rows");
        rows.iter().map(|m| m.id.0).collect()
    };
    let oldest = |store: &AccountStore, from: u64| {
        let before = MessageId(from + 5);
        let rows = store
            .load_messages_before(&elsewhere, before, 50)
            .expect("rows");
        rows.first().map(|m| m.id.0)
    };
    assert_eq!(count(&store), limit + extra + 3);

    // The host is there, with the open Conversation, long before the prune is done. It is not
    // started yet, so nothing but the start asks for one.
    let mut host = AppHost::new_offline(bench.data.path().to_path_buf(), bench.secrets.clone());
    assert!(count(&store) > limit + 3, "the start waited for the prune");
    assert_eq!(shown(&host), ids);
    wait(&mut host, "the prune on start", |_| {
        count(&store) == limit + 3
    });
    assert_eq!(open(&store), ids);
    assert_eq!(shown(&host), ids);
    assert_eq!(oldest(&store, first + extra), Some(first + extra));

    host.start_runtime(Some(Arc::new(|| {})));
    wait(&mut host, "the connection", settled);
    // The new queue asked for a prune too, which must not run into the messages added now.
    poll_for(&mut host, Duration::from_millis(500));
    let more = first + limit + extra;
    store.upsert_messages(&rows(more..more + 7)).expect("rows");
    poll_for(&mut host, Duration::from_millis(200));
    assert_eq!(count(&store), limit + 10, "not while running");
    let queue = host.last_queue_id(&id).map(str::to_owned);
    bench.server.expire_all_queues();
    wait(&mut host, "the new queue", |h| {
        h.last_queue_id(&id).map(str::to_owned) != queue && settled(h)
    });
    wait(&mut host, "the prune on a new queue", |_| {
        count(&store) == limit + 3
    });
    assert_eq!(open(&store), ids);
    assert_eq!(shown(&host), ids);
    let kept = first + extra + 7;
    assert_eq!(oldest(&store, kept), Some(kept));
}

/// Opens the cache without a server and draws the first frame.
fn first_frame(bench: &Bench) -> Runtime<AppHost> {
    let data = bench.data.path().to_path_buf();
    let host = AppHost::new_offline(data, bench.secrets.clone());
    let mut ui = Runtime::new(host, app::view, (1000.0, 700.0), Env::new(true, 1.0));
    ui.frame(1.0 / 60.0);
    ui
}

#[test]
fn a_short_conversation_from_the_cache_never_offers_older_messages() {
    let (bench, ids) = Bench::new(3);
    let (mut host, id) = bench.connect();
    assert!(!host.view.conversation.has_older);
    assert!(
        bench
            .store(&id)
            .conversation_found_oldest(&topic())
            .expect("read")
    );

    // Back from another Conversation, in the poll that opens it.
    act(&mut host, UiAction::OpenView(ActiveView::Unread));
    let no_answer_while_the_cached_rows_are_checked = Fault::Delay(Duration::from_secs(3600));
    bench
        .server
        .set_blackout(Some(no_answer_while_the_cached_rows_are_checked));
    act(&mut host, UiAction::OpenConversation(topic()));
    assert_eq!(shown(&host), ids);
    assert!(
        active(&host).messages.is_awaiting_resync(),
        "from the cache"
    );
    assert!(!host.view.conversation.has_older);
    drop(host);

    let ui = first_frame(&bench);
    assert_eq!(shown(&ui.state), ids);
    assert!(!ui.state.view.conversation.has_older);
    assert!(ui.find("messages").is_some());
    assert!(ui.find("older/button").is_none());
    drop(ui);

    // Without the flag, the button is there.
    let store = bench.store(&id);
    store
        .set_conversation_found_oldest(&topic(), None)
        .expect("write");
    let ui = first_frame(&bench);
    assert!(ui.state.view.conversation.has_older);
    assert!(ui.find("older/button").is_some());
}

/// The cache has every message, and the first page of it only the newest 50.
#[test]
fn a_long_conversation_from_the_cache_still_offers_older_messages() {
    for n in [50, 70] {
        let (bench, ids) = Bench::new(n);
        let (mut host, id) = bench.connect();
        if n > 50 {
            act(&mut host, load_older(ids[n - 50]));
            wait(&mut host, "the older page", |h| shown(h) == ids);
        }
        assert!(
            bench
                .store(&id)
                .conversation_found_oldest(&topic())
                .expect("read")
        );
        drop(host);

        let data = bench.data.path().to_path_buf();
        let mut host = AppHost::new_offline(data, bench.secrets.clone());
        assert_eq!(shown(&host), &ids[n - 50..]);
        assert_eq!(host.view.conversation.has_older, n > 50, "{n} messages");
        if n > 50 {
            act(&mut host, load_older(ids[n - 50]));
            assert_eq!(shown(&host), ids);
            assert!(!host.view.conversation.has_older);
        }
    }
}
