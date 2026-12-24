//! People, Channels, and custom emoji that are no longer active, end to end against `zmock`.
//!
//! Custom emoji reactions load from the Organization's own server with credentials and from
//! another origin without them, and stay in the disk cache. An external image in a message body
//! is never requested. Deactivated users, system bots, and Channels the user is not subscribed
//! to keep their names in Direct Messages, Mentions, and the pane header, and are never offered
//! in the sidebar, the `@` popup, or the Direct Message picker. Names learned from message pages
//! survive an offline restart.
//!
//! Every test writes through the redacting log subscriber, and each asserts that no credential,
//! message text, or name reached it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use app::AppHost;
use rune::{Env, Runtime};
use serde_json::json;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use zmock::{FEATURE_LEVEL_13_5, MockConfig, MockServer};
use zmodel::{
    AccountState, ActiveView, ChannelId, ConnectionState, ConversationKey, UiAction, UserId,
};
use zplatform::MemorySecretStore;

const EMAIL: &str = "m5.names@zune.test";
const API_KEY: &str = "M5namesKEYq1w2e3r4t5y6u7i8o9p0ZX";
/// zmock's canned `general` Channel and users.
const CHANNEL: u64 = 5;
const ME: UserId = UserId(10);
const FRIEND: UserId = UserId(11);
const FRIEND_NAME: &str = "Mock Friend";
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const LIVE_TIMEOUT: Duration = Duration::from_secs(5);

/// A user deactivated before sign-in, and a system bot.
const DEACTIVATED: (UserId, &str) = (UserId(20), "Dana Departed");
const SYSTEM_BOT: (UserId, &str) = (UserId(21), "Notification Bot");
/// Senders `/register` does not mention, named only by a history page and a Mentions page.
const HISTORY_SENDER: (UserId, &str) = (UserId(31), "Harper History");
const FEED_SENDER: (UserId, &str) = (UserId(32), "Farah Feed");
/// A Channel the user left, one they never joined, and one `/register` does not mention.
const LEFT: (ChannelId, &str) = (ChannelId(70), "old-project");
const NEVER_JOINED: (ChannelId, &str) = (ChannelId(71), "announcements");
const FEED_CHANNEL: (ChannelId, &str) = (ChannelId(72), "private-archive");

const BODY: &str = "m5 names body: lantern kestrel";
const TEXT_SNIPPETS: &[&str] = &[
    BODY,
    DEACTIVATED.1,
    HISTORY_SENDER.1,
    FEED_SENDER.1,
    LEFT.1,
    FEED_CHANNEL.1,
];

/// A 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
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

/// Fails when the log holds credentials, message text, names, or the data directory.
fn assert_logs_clean(logs: &SharedBuf, data_dir: &Path) {
    let out = logs.contents();
    assert!(
        out.contains("organization added"),
        "capture missed the run:\n{out}"
    );
    for forbidden in [EMAIL, API_KEY, "Authorization", "Basic "]
        .iter()
        .chain(TEXT_SNIPPETS)
    {
        assert!(!out.contains(forbidden), "{forbidden:?} leaked:\n{out}");
    }
    let path = data_dir.to_string_lossy();
    assert!(!out.contains(path.as_ref()), "local path leaked:\n{out}");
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

fn spawn(rt: &tokio::runtime::Runtime, config: MockConfig) -> MockServer {
    rt.block_on(MockServer::spawn(config))
        .expect("zmock starts")
}

/// A host on `data_dir` with no stored credentials, so a second one stays offline.
fn start_host(data_dir: &Path) -> AppHost {
    let mut host = AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()));
    host.start_runtime(Some(Arc::new(|| {})));
    host
}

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

fn active(host: &AppHost) -> &AccountState {
    host.app_state.active().expect("active account")
}

/// Signs in to `server` and waits until its newest Topic shows.
fn login(host: &mut AppHost, server: &MockServer) {
    host.view.login.open = true;
    let form = &mut host.view.login;
    form.realm_url.replace_text(server.url().as_str());
    form.email.replace_text(EMAIL);
    form.api_key.replace_text(API_KEY);
    let submission = form.submission().expect("form complete");
    form.submitting = true;
    host.view.pending_login = Some(submission);
    let ready = poll_until(host, SETUP_TIMEOUT, |h| {
        h.app_state.active().is_some_and(|a| {
            a.connection == ConnectionState::Connected
                && a.active_view.is_some()
                && !a.messages.is_empty()
                && !a.messages.is_awaiting_resync()
        })
    });
    assert!(
        ready,
        "sync did not finish: login error {:?}",
        host.view.login.error
    );
}

/// `host` in a headless window, drawn until the message list has mounted its rows.
fn window(host: AppHost) -> Runtime<AppHost> {
    let mut ui = Runtime::new(host, app::view, (1100.0, 760.0), Env::new(true, 1.0));
    draw(&mut ui);
    ui
}

fn draw(ui: &mut Runtime<AppHost>) {
    for _ in 0..12 {
        ui.settle_all();
        ui.frame(1.0 / 60.0);
    }
}

fn texts(ui: &Runtime<AppHost>, suffix: &str) -> Vec<String> {
    ui.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.ends_with(suffix))
        .filter_map(|e| e.text)
        .collect()
}

fn count(ui: &Runtime<AppHost>, suffix: &str) -> usize {
    ui.elements()
        .iter()
        .filter(|e| !e.exiting && e.path.ends_with(suffix))
        .count()
}

#[test]
fn custom_emoji_reactions_load_from_both_origins_and_other_images_never_do() {
    let logs = log_capture();
    let rt = tokio_rt();
    // A second server on another port stands in for the CDN.
    let cdn = spawn(&rt, MockConfig::new(FEATURE_LEVEL_13_5));
    let cdn_url = |name: &str| format!("{}public_emoji/{name}", cdn.url());
    let emoji = [
        (
            "201",
            "local_on",
            "/user_uploads/2/emoji/on.png".to_owned(),
            false,
        ),
        (
            "202",
            "local_off",
            "/user_uploads/2/emoji/off.png".to_owned(),
            true,
        ),
        ("203", "cdn_on", cdn_url("on.png"), false),
        ("204", "cdn_off", cdn_url("off.png"), true),
    ];
    let mut config = mock_config();
    config.fixtures.register_overrides.realm_emoji = Some(
        emoji
            .iter()
            .map(|(id, name, source_url, deactivated)| {
                json!({"id": id, "name": name, "source_url": source_url, "deactivated": deactivated})
            })
            .collect(),
    );
    let server = spawn(&rt, config);
    for name in ["on.png", "off.png"] {
        server.add_upload(&format!("2/emoji/{name}"), PNG.to_vec());
        cdn.add_public_emoji(name, PNG.to_vec());
    }
    // Served if asked for, so only the client can be what holds the request back.
    let foreign = ["inline.png", "block.png"].map(cdn_url);
    for name in ["inline.png", "block.png"] {
        cdn.add_public_emoji(name, PNG.to_vec());
    }
    let html = format!(
        "<p>{BODY} <img alt=\":x:\" class=\"emoji\" src=\"{}\" title=\"x\"></p>\
         <div class=\"message_inline_image\"><a href=\"{url}\"><img src=\"{url}\"></a></div>",
        foreign[0],
        url = foreign[1],
    );
    let message = server.post_as(FRIEND.0, FRIEND_NAME, CHANNEL, "emoji", &html, &["read"]);
    for (id, name, ..) in &emoji {
        assert!(server.add_reaction_as(message, FRIEND.0, name, id, "realm_emoji"));
    }

    let data = tempfile::tempdir().expect("tempdir");
    let mut host = start_host(data.path());
    login(&mut host, &server);
    let images: Vec<String> = emoji
        .iter()
        .map(|(_, _, url, _)| match url.strip_prefix('/') {
            Some(path) => format!("{}{path}", server.url()),
            None => url.clone(),
        })
        .collect();
    assert!(
        poll_until(&mut host, LIVE_TIMEOUT, |h| images
            .iter()
            .all(|url| h.view.media.contains_key(url))),
        "decoded {} images",
        host.view.media.len()
    );
    let referenced = host.view.referenced_media_urls();
    for url in &foreign {
        assert!(referenced.contains(url), "the message shows the image");
    }
    poll_for(&mut host, Duration::from_millis(300));
    let mut asked = cdn.public_emoji_requests();
    asked.sort_by(|a, b| a.path.cmp(&b.path));
    let paths: Vec<&str> = asked.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["/public_emoji/off.png", "/public_emoji/on.png"]);
    assert!(asked.iter().all(|r| !r.had_authorization));
    assert!(foreign.iter().all(|url| !host.view.media.contains_key(url)));

    let ui = window(host);
    assert_eq!(count(&ui, "/emoji-img"), 4);
    assert!(texts(&ui, "/emoji").is_empty(), "no name is left as text");
    drop(ui);

    // Without a connection the images come from the disk cache.
    let mut restarted = start_host(data.path());
    assert!(poll_until(&mut restarted, LIVE_TIMEOUT, |h| images
        .iter()
        .all(|url| h.view.media.contains_key(url))));
    assert_eq!(cdn.public_emoji_requests().len(), 2, "no second download");
    drop(restarted);
    assert_logs_clean(logs, data.path());
}

/// A message in a Channel zmock does not list as subscribed, mentioning the user.
fn mention_in(id: u64, channel: (ChannelId, &str), sender: (UserId, &str)) -> serde_json::Value {
    let mut message = zmock::channel_message(id, channel.0.0, channel.1, "status", BODY);
    message["sender_id"] = json!(sender.0.0);
    message["sender_full_name"] = json!(sender.1);
    message["flags"] = json!(["read", "mentioned"]);
    message
}

/// None of the inactive people and Channels is offered as a choice.
fn assert_not_offered(host: &AppHost, people: &[UserId], channels: &[ChannelId]) {
    let view = &host.view;
    let mentionable: Vec<UserId> = view.composer.sources.users.iter().map(|u| u.0).collect();
    let messageable: Vec<UserId> = view.active_users.iter().map(|u| u.id).collect();
    assert_eq!(mentionable, [ME, FRIEND]);
    assert_eq!(messageable, [FRIEND, ME]);
    for id in people {
        assert!(!mentionable.contains(id) && !messageable.contains(id));
    }
    let listed: Vec<ChannelId> = view.sidebar.channels.iter().map(|c| c.id).collect();
    assert_eq!(listed, [ChannelId(CHANNEL)]);
    for id in channels {
        assert!(!listed.contains(id));
    }
}

#[test]
fn inactive_names_show_everywhere_but_are_never_offered_and_survive_a_restart() {
    let logs = log_capture();
    let rt = tokio_rt();
    let mut config = mock_config();
    let overrides = &mut config.fixtures.register_overrides;
    overrides.realm_non_active_users = Some(vec![
        json!({"user_id": DEACTIVATED.0.0, "full_name": DEACTIVATED.1, "is_bot": false}),
    ]);
    overrides.cross_realm_bots = Some(vec![
        json!({"user_id": SYSTEM_BOT.0.0, "full_name": SYSTEM_BOT.1, "is_bot": true}),
    ]);
    let channel = |c: (ChannelId, &str)| json!({"stream_id": c.0.0, "name": c.1});
    overrides.unsubscribed = Some(vec![channel(LEFT)]);
    overrides.never_subscribed = Some(vec![channel(NEVER_JOINED)]);
    let server = spawn(&rt, config);
    let mut newest = zmock::channel_message(200, CHANNEL, "general", "names", BODY);
    newest["sender_id"] = json!(HISTORY_SENDER.0.0);
    newest["sender_full_name"] = json!(HISTORY_SENDER.1);
    server.add_message(newest);
    server.add_message(mention_in(150, LEFT, DEACTIVATED));
    server.add_message(mention_in(151, NEVER_JOINED, SYSTEM_BOT));
    server.add_message(mention_in(152, FEED_CHANNEL, FEED_SENDER));

    let data = tempfile::tempdir().expect("tempdir");
    let mut host = start_host(data.path());
    login(&mut host, &server);
    assert_eq!(
        active(&host)
            .users
            .get(&HISTORY_SENDER.0)
            .map(|u| u.full_name.as_str()),
        Some(HISTORY_SENDER.1)
    );
    assert!(!active(&host).users.contains_key(&FEED_SENDER.0));

    // Direct Messages with both people arrive.
    for (id, name) in [DEACTIVATED, SYSTEM_BOT] {
        server.post_dm_as(id.0, name, &[ME.0], &format!("<p>{BODY}</p>"), &["read"]);
    }
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        let labels: Vec<&str> = h
            .view
            .sidebar
            .direct_messages
            .iter()
            .map(|d| d.label.as_str())
            .collect();
        labels.contains(&DEACTIVATED.1) && labels.contains(&SYSTEM_BOT.1)
    }));

    // The Mentions feed names all three Channels. Its page is the last thing to arrive, so
    // only it can have saved the names it brought.
    poll_for(&mut host, Duration::from_millis(200));
    host.view
        .pending_actions
        .push(UiAction::OpenView(ActiveView::Mentions));
    assert!(poll_until(&mut host, LIVE_TIMEOUT, |h| {
        !active(h).feed_loading && active(h).feed_messages.len() == 3
    }));
    let people = [DEACTIVATED.0, SYSTEM_BOT.0, HISTORY_SENDER.0, FEED_SENDER.0];
    let channels = [LEFT.0, NEVER_JOINED.0, FEED_CHANNEL.0];
    assert_not_offered(&host, &people, &channels);
    let mut ui = window(host);
    let badges = texts(&ui, "conversation-badge/open/text");
    for (_, name) in [LEFT, NEVER_JOINED, FEED_CHANNEL] {
        let badge = format!("#{name} \u{203a} status");
        assert!(badges.contains(&badge), "{badges:?}");
        assert!(!texts(&ui, "/name").iter().any(|t| t.contains(name)));
    }

    // The pane header names the person and the Channel.
    for (key, name) in [
        (
            ConversationKey::direct_message([DEACTIVATED.0, ME]),
            DEACTIVATED.1,
        ),
        (
            ConversationKey::direct_message([SYSTEM_BOT.0, ME]),
            SYSTEM_BOT.1,
        ),
        (ConversationKey::channel_topic(LEFT.0, "status"), LEFT.1),
    ] {
        ui.state
            .view
            .pending_actions
            .push(UiAction::OpenConversation(key.clone()));
        assert!(poll_until(&mut ui.state, LIVE_TIMEOUT, |h| {
            h.view.conversation.key.as_ref() == Some(&key)
                && !h.view.conversation.messages.is_empty()
        }));
        draw(&mut ui);
        let title = texts(&ui, "heading/title").join("");
        assert!(title.contains(name), "{title:?}");
    }
    drop(ui);
    drop(server);

    // Offline, with nothing but the database.
    let restarted = start_host(data.path());
    let acct = active(&restarted);
    for (id, name) in [DEACTIVATED, SYSTEM_BOT, HISTORY_SENDER, FEED_SENDER] {
        let user = acct.users.get(&id).expect("user survives");
        assert_eq!((user.full_name.as_str(), user.is_active), (name, false));
    }
    for (id, name) in [LEFT, NEVER_JOINED, FEED_CHANNEL] {
        let channel = acct.channels.get(&id).expect("channel survives");
        assert_eq!((channel.name.as_str(), channel.subscribed), (name, false));
    }
    assert_not_offered(&restarted, &people, &channels);
    drop(restarted);
    assert_logs_clean(logs, data.path());
}
