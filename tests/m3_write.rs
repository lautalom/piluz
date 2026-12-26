//! M3 end to end against `zmock`: the full `AppHost` writing through `zsync`, with SQLite
//! Drafts.
//!
//! The composer is driven the way the views drive it: text goes into `view.composer`, the
//! host's poll collects it as `EditDraft`, and sends, edits, reactions, and deletions are the
//! `UiAction`s the buttons queue. Every write must come back from the server as a live event
//! within 1 s.
//!
//! `draft_survives_sigkill_mid_typing` re-runs this test binary as a child process that types
//! a Draft into an offline host, waits past the 50 ms write debounce, reports `READY`, and
//! parks. The parent then kills it with `SIGKILL`, so neither `shutdown` nor `flush_drafts`
//! runs, and checks that a fresh offline host restores the Draft from SQLite.
//!
//! Every test writes through the redacting log subscriber, and each asserts that no email,
//! API key, Draft or message text, file name, local path, or upload URL reached it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use app::{AppHost, derive_account_id};
use rune::Waker;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use zapi::{RegisterRequest, ZulipClient, ZulipEvent};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, ChannelId, ChannelSummary, ConnectionState, ConversationKey, DraftKey, MessageId,
    SendState, TopicSummary, UiAction, UploadState, UserId,
};
use zplatform::MemorySecretStore;
use zstore::{AccountIndex, AccountIndexEntry, AccountStore, SidebarSnapshot, account_db_path};
use zui::{MessageRow, PendingUpload};

const EMAIL: &str = "m3.writer@zune.test";
const API_KEY: &str = "M3writeKEYa1s2d3f4g5h6j7k8l9z0QW";
/// zmock's canned `general` Channel.
const CHANNEL: ChannelId = ChannelId(5);
const CHANNEL_NAME: &str = "general";
const TOPIC: &str = "live-m3";
/// zmock's canned users: the logged-in "Mock User" and "Mock Friend".
const ME: u64 = 10;
const FRIEND: u64 = 11;
const FRIEND_NAME: &str = "Mock Friend";
const LIVE_BUDGET: Duration = Duration::from_secs(1);
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Distinctive text these tests type or post. None of it may reach the log.
const SEED_BODY: &str = "m3 seeded body: juniper";
const TOPIC_DRAFT: &str = "m3 topic draft: velvet plover";
const DM_DRAFT: &str = "m3 dm draft: velvet grebe";
const NEW_TOPIC_NAME: &str = "m3 fresh topic: velvet tern";
const NEW_TOPIC_DRAFT: &str = "m3 new topic draft: velvet stilt";
const OFFLINE_DRAFT: &str = "m3 offline draft: velvet curlew";
const EDIT_SOURCE: &str = "m3 edit source: velvet avocet";
const EDITED_TEXT: &str = "m3 edited text: velvet godwit";
const DOOMED_TEXT: &str = "m3 doomed text: velvet dunlin";
const UPLOAD_NOTE: &str = "m3 upload note: velvet knot";
const TYPING_DRAFT: &str = "m3 typing draft: velvet snipe";
const CRASH_DRAFT: &str = "m3 crash draft: velvet ruff\nsecond line";
const TEXT_SNIPPETS: &[&str] = &[
    SEED_BODY,
    TOPIC_DRAFT,
    DM_DRAFT,
    NEW_TOPIC_NAME,
    NEW_TOPIC_DRAFT,
    OFFLINE_DRAFT,
    EDIT_SOURCE,
    EDITED_TEXT,
    DOOMED_TEXT,
    UPLOAD_NOTE,
    TYPING_DRAFT,
    "velvet",
];
/// Attachment and directory names used by the upload test.
const UPLOAD_NAME: &str = "m3-pixel-secret.png";
const OVERSIZE_NAME: &str = "m3-oversize-secret.bin";
const PRIVATE_DIR: &str = "m3-private-dir";
const FILE_SNIPPETS: &[&str] = &["m3-pixel-secret", "m3-oversize-secret", PRIVATE_DIR];

/// Environment variable naming the data directory of the crash child process.
const CRASH_DIR_ENV: &str = "ZUNE_M3_CRASH_DIR";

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

/// Fails when the log holds credentials, typed or posted text, attachment names, any of
/// `paths`, or an upload URL.
fn assert_logs_clean(logs: &SharedBuf, paths: &[&Path]) {
    let out = logs.contents();
    assert!(
        out.contains("organization added"),
        "capture missed the run:\n{out}"
    );
    for forbidden in [EMAIL, API_KEY, "Authorization", "Basic ", "user_uploads/1/"] {
        assert!(!out.contains(forbidden), "{forbidden:?} leaked:\n{out}");
    }
    for snippet in TEXT_SNIPPETS.iter().chain(FILE_SNIPPETS) {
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

fn mock_config() -> MockConfig {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.username = EMAIL.to_owned();
    config.api_key = API_KEY.to_owned();
    config.poll_wait = Duration::from_millis(500);
    config
}

/// Starts zmock with the `live-m3` Topic seeded by the friend, so it is the newest Topic and
/// opens by itself.
fn start_server(rt: &tokio::runtime::Runtime) -> (MockServer, u64) {
    let server = rt
        .block_on(MockServer::spawn(mock_config()))
        .expect("zmock starts");
    let seed = server.post_as(
        FRIEND,
        FRIEND_NAME,
        CHANNEL.0,
        TOPIC,
        &format!("<p>{SEED_BODY}</p>"),
        &[],
    );
    (server, seed)
}

fn noop_waker() -> Waker {
    Arc::new(|| {})
}

fn topic() -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, TOPIC)
}

fn topic_key() -> DraftKey {
    DraftKey::Conversation(topic())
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

/// The newest message in the window whose text contains `needle`.
fn find_row(host: &AppHost, needle: &str) -> Option<u64> {
    host.view
        .conversation
        .messages
        .iter()
        .rev()
        .find(|m| m.body.plain_text().contains(needle))
        .map(|m| m.id.0)
}

fn thumbs(host: &AppHost, id: u64) -> Option<(usize, bool)> {
    row(host, id)?
        .reactions
        .iter()
        .find(|p| p.emoji_code == "1f44d" && p.reaction_type == "unicode_emoji")
        .map(|p| (p.count, p.reacted_by_me))
}

fn connection(host: &AppHost) -> ConnectionState {
    host.app_state
        .active()
        .map(|a| a.connection)
        .unwrap_or_default()
}

fn draft(host: &AppHost, key: &DraftKey) -> Option<String> {
    host.app_state
        .active()
        .and_then(|a| a.drafts.get(key))
        .map(|t| t.0.clone())
}

fn send_state(host: &AppHost) -> SendState {
    host.app_state
        .active()
        .map(|a| a.send_state.clone())
        .unwrap_or_default()
}

fn upload_state(host: &AppHost) -> UploadState {
    host.app_state
        .active()
        .map(|a| a.upload_state.clone())
        .unwrap_or_default()
}

fn composer_body(host: &AppHost) -> &str {
    &host.view.composer.body.text
}

/// Types `text` into the composer and lets the host collect it as an `EditDraft`.
fn type_draft(host: &mut AppHost, text: &str) {
    host.view.composer.body.replace_text(text);
    host.poll_once();
}

fn push(host: &mut AppHost, action: UiAction) {
    host.view.pending_actions.push(action);
}

/// Polls SQLite through a second connection until the stored Drafts match `expected` or the
/// debounce timeout expires. Never flushes the host's own writer.
fn wait_stored_drafts(
    data_dir: &Path,
    account: &AccountId,
    expected: &[(DraftKey, String)],
) -> Vec<(DraftKey, String)> {
    let store = AccountStore::open(account_db_path(data_dir, account).expect("path")).expect("db");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let drafts: Vec<(DraftKey, String)> = store
            .load_drafts()
            .expect("drafts")
            .into_iter()
            .map(|(k, t)| (k, t.0))
            .collect();
        if drafts == expected || Instant::now() >= deadline {
            return drafts;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Logs in through the form against `server` and waits for the seeded Topic to open with a
/// registered queue.
fn connect(server: &MockServer, data_dir: &Path, seed: u64) -> (AppHost, AccountId) {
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
            && row(h, seed).is_some()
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

/// Sends `text` from the composer of the open Conversation and waits for the server's live
/// message event and the cleared Draft. Returns the new message ID.
fn send_from_composer(host: &mut AppHost, what: &str, key: &DraftKey, text: &str) -> u64 {
    type_draft(host, text);
    assert_eq!(
        draft(host, key).as_deref(),
        Some(text),
        "{what}: Draft not saved"
    );
    let started = Instant::now();
    host.view.submit_draft();
    wait_live(host, what, started, |h| {
        find_row(h, text).is_some()
            && draft(h, key).is_none()
            && composer_body(h).is_empty()
            && send_state(h) == SendState::Idle
    });
    find_row(host, text).expect("sent message")
}

#[test]
fn sends_to_a_topic_a_dm_and_a_new_topic_clear_their_drafts() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seed) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, account) = connect(&server, &data_dir, seed);

    // Channel and Topic.
    let sent = send_from_composer(&mut host, "send to topic", &topic_key(), TOPIC_DRAFT);
    assert!(row(&host, sent).is_some_and(|m| m.sender_id == UserId(ME)));

    // Direct Message.
    push(&mut host, UiAction::OpenConversation(dm()));
    let opened = poll_until(&mut host, SETUP_TIMEOUT, |h| {
        h.view.conversation.key == Some(dm())
            && h.view.active_draft_key() == Some(DraftKey::Conversation(dm()))
    });
    assert!(opened, "the Direct Message did not open");
    let dm_msg = send_from_composer(
        &mut host,
        "send to direct message",
        &DraftKey::Conversation(dm()),
        DM_DRAFT,
    );
    assert!(row(&host, dm_msg).is_some());

    // A new Topic, named in the composer.
    push(&mut host, UiAction::OpenConversation(topic()));
    assert!(poll_until(&mut host, SETUP_TIMEOUT, |h| {
        h.view.conversation.key == Some(topic())
    }));
    host.view.enter_new_topic(CHANNEL, CHANNEL_NAME.to_owned());
    let new_key = DraftKey::NewTopic {
        channel_id: CHANNEL,
    };
    assert_eq!(host.view.active_draft_key(), Some(new_key.clone()));
    host.view.composer.new_topic.replace_text(NEW_TOPIC_NAME);
    type_draft(&mut host, NEW_TOPIC_DRAFT);
    assert_eq!(draft(&host, &new_key).as_deref(), Some(NEW_TOPIC_DRAFT));
    assert_eq!(
        host.app_state
            .active()
            .and_then(|a| a.new_topic_names.get(&CHANNEL))
            .map(String::as_str),
        Some(NEW_TOPIC_NAME)
    );
    let started = Instant::now();
    host.view.submit_draft();
    wait_live(&mut host, "send to new topic", started, |h| {
        let listed = h.app_state.active().is_some_and(|a| {
            a.topics
                .get(&CHANNEL)
                .is_some_and(|ts| ts.iter().any(|t| t.name == NEW_TOPIC_NAME))
        });
        listed && draft(h, &new_key).is_none() && send_state(h) == SendState::Idle
    });
    assert!(
        host.app_state
            .active()
            .is_some_and(|a| a.new_topic_names.is_empty()),
        "Topic name kept after the send"
    );

    // No Draft survives in SQLite.
    assert!(wait_stored_drafts(&data_dir, &account, &[]).is_empty());
    drop(host);
    assert_logs_clean(logs, &[&data_dir]);
}

#[test]
fn offline_send_keeps_the_draft_and_retry_succeeds() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seed) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, account) = connect(&server, &data_dir, seed);

    server.set_blackout(Some(Fault::Status(503)));
    let offline = poll_until(&mut host, RECOVERY_TIMEOUT, |h| {
        matches!(connection(h), ConnectionState::Backoff { .. })
    });
    assert!(offline, "no backoff: {:?}", connection(&host));

    type_draft(&mut host, OFFLINE_DRAFT);
    host.view.submit_draft();
    host.poll_once();
    assert!(
        matches!(send_state(&host), SendState::Failed { .. }),
        "offline send did not fail: {:?}",
        send_state(&host)
    );
    assert_eq!(draft(&host, &topic_key()).as_deref(), Some(OFFLINE_DRAFT));
    assert_eq!(composer_body(&host), OFFLINE_DRAFT);
    let expected = vec![(topic_key(), OFFLINE_DRAFT.to_owned())];
    assert_eq!(
        wait_stored_drafts(&data_dir, &account, &expected),
        expected,
        "the Draft is not in SQLite"
    );

    server.set_blackout(None);
    let back = poll_until(&mut host, RECOVERY_TIMEOUT, |h| {
        connection(h) == ConnectionState::Connected
            && h.app_state
                .active()
                .is_some_and(|a| !a.messages.is_awaiting_resync())
    });
    assert!(back, "no reconnect: {:?}", connection(&host));
    let started = Instant::now();
    push(&mut host, UiAction::RetrySend(topic_key()));
    wait_live(&mut host, "retry send", started, |h| {
        find_row(h, OFFLINE_DRAFT).is_some()
            && draft(h, &topic_key()).is_none()
            && composer_body(h).is_empty()
            && send_state(h) == SendState::Idle
    });
    assert!(wait_stored_drafts(&data_dir, &account, &[]).is_empty());
    drop(host);
    assert_logs_clean(logs, &[&data_dir]);
}

#[test]
fn edit_react_and_delete_round_trip_live() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seed) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, _) = connect(&server, &data_dir, seed);
    let msg = send_from_composer(&mut host, "send edit target", &topic_key(), EDIT_SOURCE);

    // Edit: the Markdown source loads into the edit box, then the save comes back live.
    let started = Instant::now();
    push(&mut host, UiAction::BeginEditMessage(MessageId(msg)));
    wait_live(&mut host, "raw message load", started, |h| {
        h.view.edit_box.message_id == Some(MessageId(msg))
            && !h.view.edit_box.loading
            && h.view.edit_box.text.text == EDIT_SOURCE
    });
    host.view.edit_box.text.replace_text(EDITED_TEXT);
    host.poll_once();
    let editing = host.app_state.active().and_then(|a| a.editing.clone());
    assert_eq!(
        editing.map(|e| e.content.0).as_deref(),
        Some(EDITED_TEXT),
        "UpdateEditContent not applied"
    );
    let started = Instant::now();
    push(&mut host, UiAction::SaveEditMessage);
    wait_live(&mut host, "edit save", started, |h| {
        row_text(h, msg).contains(EDITED_TEXT)
            && row(h, msg).is_some_and(|m| m.last_edit_timestamp.is_some())
            && h.app_state.active().is_some_and(|a| a.editing.is_none())
    });
    assert!(
        host.view.edit_box.message_id.is_none(),
        "edit box still open"
    );

    // Reaction add, then remove.
    let thumbs_up = || UiAction::ToggleReaction {
        message_id: MessageId(msg),
        emoji_name: "thumbs_up".to_owned(),
        emoji_code: "1f44d".to_owned(),
        reaction_type: "unicode_emoji".to_owned(),
    };
    let started = Instant::now();
    push(&mut host, thumbs_up());
    wait_live(&mut host, "reaction add", started, |h| {
        thumbs(h, msg) == Some((1, true))
    });
    let started = Instant::now();
    push(&mut host, thumbs_up());
    wait_live(&mut host, "reaction remove", started, |h| {
        thumbs(h, msg).is_none()
    });

    // Delete.
    let doomed = send_from_composer(&mut host, "send delete target", &topic_key(), DOOMED_TEXT);
    let started = Instant::now();
    push(&mut host, UiAction::DeleteMessage(MessageId(doomed)));
    wait_live(&mut host, "delete", started, |h| row(h, doomed).is_none());
    assert!(
        host.app_state
            .active()
            .is_some_and(|a| a.write_error.is_none()),
        "write error after the round trip"
    );
    drop(host);
    assert_logs_clean(logs, &[&data_dir]);
}

/// The text between `](` and `)` of the first Markdown link in `text`.
fn link_target(text: &str) -> Option<&str> {
    let start = text.find("](")? + 2;
    let end = text[start..].find(')')? + start;
    Some(&text[start..end])
}

fn upload_error(host: &AppHost) -> Option<String> {
    match upload_state(host) {
        UploadState::Failed { reason } => Some(reason),
        _ => None,
    }
}

#[test]
fn uploads_round_trip_and_refuse_oversize_and_non_regular_files() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seed) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let files = tempfile::tempdir().expect("tempdir");
    let private = files.path().join(PRIVATE_DIR);
    std::fs::create_dir(&private).expect("private dir");
    let (mut host, _) = connect(&server, &data_dir, seed);

    // A real file: read off the UI thread, uploaded, linked into the Draft, and sent.
    let png = private.join(UPLOAD_NAME);
    std::fs::write(&png, PNG).expect("write png");
    type_draft(&mut host, UPLOAD_NOTE);
    let started = Instant::now();
    host.view.pending_uploads.push(PendingUpload {
        account: host
            .app_state
            .active_account
            .clone()
            .expect("active account"),
        key: topic_key(),
        path: png.clone(),
    });
    host.poll_once();
    assert_eq!(upload_state(&host), UploadState::Uploading);
    wait_live(&mut host, "file upload", started, |h| {
        upload_state(h) == UploadState::Idle
            && draft(h, &topic_key()).is_some_and(|d| d.contains("/user_uploads/"))
    });
    let linked = draft(&host, &topic_key()).expect("draft");
    assert!(
        linked.starts_with(UPLOAD_NOTE),
        "link replaced the Draft: {linked:?}"
    );
    assert!(
        linked.contains(&format!("[{UPLOAD_NAME}](")),
        "link: {linked:?}"
    );
    assert!(!linked.contains(PRIVATE_DIR), "directory reached the Draft");
    assert_eq!(composer_body(&host), linked, "composer did not reload");
    let url = link_target(&linked).expect("link target").to_owned();
    let started = Instant::now();
    host.view.submit_draft();
    wait_live(&mut host, "send upload link", started, |h| {
        find_row(h, UPLOAD_NOTE).is_some() && draft(h, &topic_key()).is_none()
    });
    let observer = ZulipClient::new(server.credentials()).expect("client");
    let served = rt
        .block_on(observer.fetch_authorized_bytes(&url))
        .expect("uploaded file");
    assert_eq!(served, PNG, "server holds different bytes");

    // Oversize: refused before upload, without the path or the file name.
    host.app_state.accounts[0].max_file_upload_size_mib = 1;
    let big = private.join(OVERSIZE_NAME);
    std::fs::write(&big, vec![7u8; 1024 * 1024 + 1]).expect("write big file");
    host.view.pending_uploads.push(PendingUpload {
        account: host
            .app_state
            .active_account
            .clone()
            .expect("active account"),
        key: topic_key(),
        path: big.clone(),
    });
    let refused = poll_until(&mut host, SETUP_TIMEOUT, |h| upload_error(h).is_some());
    assert!(refused, "oversize file not refused");
    let reason = upload_error(&host).expect("reason");
    assert_eq!(reason, "File exceeds the 1 MiB server limit.");
    for leak in [OVERSIZE_NAME, PRIVATE_DIR, &*big.to_string_lossy()] {
        assert!(!reason.contains(leak), "error names {leak:?}");
    }
    assert!(
        draft(&host, &topic_key()).is_none(),
        "refused file changed the Draft"
    );

    // A directory is not a regular file.
    host.view.pending_uploads.push(PendingUpload {
        account: host
            .app_state
            .active_account
            .clone()
            .expect("active account"),
        key: topic_key(),
        path: private.clone(),
    });
    let refused = poll_until(&mut host, SETUP_TIMEOUT, |h| {
        upload_error(h).is_some_and(|r| r != reason)
    });
    assert!(refused, "directory not refused");
    let reason = upload_error(&host).expect("reason");
    assert_eq!(reason, "Only regular files can be uploaded.");
    assert!(!reason.contains(PRIVATE_DIR));
    drop(host);
    assert_logs_clean(logs, &[&data_dir, files.path(), &png, &big]);
}

/// Typing operations by the logged-in user that `observer`'s queue received, waiting up to
/// zmock's long-poll interval.
fn own_typing_ops(
    rt: &tokio::runtime::Runtime,
    observer: &ZulipClient,
    queue: &str,
    last_event_id: &mut i64,
) -> Vec<String> {
    let events = rt
        .block_on(observer.get_events(queue, *last_event_id, Duration::from_secs(5)))
        .expect("events")
        .events;
    let mut ops = Vec::new();
    for envelope in events {
        *last_event_id = (*last_event_id).max(envelope.id);
        if let ZulipEvent::Typing {
            op,
            sender: Some(sender),
            ..
        } = envelope.event
            && sender.user_id == ME
        {
            ops.push(op);
        }
    }
    ops
}

#[test]
fn outgoing_typing_starts_on_edit_and_stops_when_idle() {
    let logs = log_capture();
    let rt = tokio_rt();
    let (server, seed) = start_server(&rt);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let (mut host, _) = connect(&server, &data_dir, seed);
    let observer = ZulipClient::new(server.credentials()).expect("client");
    let reg = rt
        .block_on(observer.register(&RegisterRequest::default()))
        .expect("observer queue");
    let mut last_id = reg.last_event_id;
    // A short idle period keeps the test fast; Zulip's default is 5 s.
    host.app_state.accounts[0].typing_stopped_wait_ms = 300;

    type_draft(&mut host, TYPING_DRAFT);
    assert!(
        host.app_state.accounts[0].outgoing_typing.is_some(),
        "no typing state after an edit"
    );
    let deadline = Instant::now() + SETUP_TIMEOUT;
    let mut seen = Vec::new();
    // The host is not polled here: `type_draft` already handed `start` to the supervisor,
    // and a poll past the idle deadline would send `stop` too.
    while !seen.iter().any(|op| op == "start") && Instant::now() < deadline {
        seen.extend(own_typing_ops(&rt, &observer, &reg.queue_id, &mut last_id));
    }
    assert_eq!(seen, vec!["start".to_owned()], "typing start not sent once");

    // No more edits: the wakeup timer fires, the tick sends `stop`.
    let idle = Instant::now();
    let stopped = poll_until(&mut host, SETUP_TIMEOUT, |h| {
        h.app_state.accounts[0].outgoing_typing.is_none()
    });
    assert!(stopped, "typing never went idle");
    let idle_ms = idle.elapsed().as_millis();
    assert!(idle_ms < 1000, "stop took {idle_ms} ms");
    let deadline = Instant::now() + SETUP_TIMEOUT;
    let mut after = Vec::new();
    while !after.iter().any(|op| op == "stop") && Instant::now() < deadline {
        after.extend(own_typing_ops(&rt, &observer, &reg.queue_id, &mut last_id));
    }
    assert_eq!(after, vec!["stop".to_owned()], "typing stop not sent once");
    println!("typing stop after idle: {idle_ms} ms");
    assert_eq!(draft(&host, &topic_key()).as_deref(), Some(TYPING_DRAFT));
    drop(host);
    assert_logs_clean(logs, &[&data_dir]);
}

/// Writes one cached Account with the `live-m3` Topic as its newest, so an offline host
/// opens it without a network call.
fn seed_offline_account(data_dir: &Path) -> AccountId {
    let realm = "https://crash.zune.test/";
    let account = derive_account_id(realm, ME);
    let mut index = AccountIndex::load(data_dir).expect("index");
    index
        .upsert(AccountIndexEntry {
            account_id: account.clone(),
            realm_url: realm.to_owned(),
            display_name: "Crash Org".to_owned(),
            user_id: UserId(ME),
            realm_icon_url: None,
        })
        .expect("entry");
    index.save().expect("save index");
    let mut store =
        AccountStore::open(account_db_path(data_dir, &account).expect("path")).expect("store");
    store
        .save_sidebar_snapshot(&SidebarSnapshot {
            realm_name: "Crash Org".to_owned(),
            user_id: Some(UserId(ME)),
            feature_level: FEATURE_LEVEL_13_5,
            users: Vec::new(),
            channels: vec![ChannelSummary {
                id: CHANNEL,
                name: CHANNEL_NAME.to_owned(),
                subscribed: true,
                muted: false,
                pinned: false,
                color: None,
                description: String::new(),
                invite_only: false,
            }],
            topics: vec![(
                CHANNEL,
                vec![TopicSummary {
                    name: TOPIC.to_owned(),
                    max_message_id: MessageId(1),
                }],
            )],
            user_topics: Vec::new(),
            dm_conversations: Vec::new(),
            custom_emoji: Vec::new(),
        })
        .expect("snapshot");
    account
}

/// The child half of [`draft_survives_sigkill_mid_typing`]: types a Draft into an offline
/// host, waits out the write debounce, reports `READY`, and parks until it is killed. It never
/// calls `shutdown` or `flush_drafts`, and the host is never dropped.
#[test]
#[ignore = "child process of draft_survives_sigkill_mid_typing"]
fn draft_crash_child_helper() {
    let Some(dir) = std::env::var_os(CRASH_DIR_ENV) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let mut host = AppHost::new_offline(dir.clone(), Arc::new(MemorySecretStore::new()));
    assert_eq!(host.view.active_draft_key(), Some(topic_key()));
    host.view.composer.body.replace_text(CRASH_DRAFT);
    host.poll_once();
    assert_eq!(draft(&host, &topic_key()).as_deref(), Some(CRASH_DRAFT));
    let account = host.app_state.accounts[0].id.clone();
    let expected = vec![(topic_key(), CRASH_DRAFT.to_owned())];
    assert_eq!(
        wait_stored_drafts(&dir, &account, &expected),
        expected,
        "the debounced Draft did not reach SQLite"
    );
    let mut out = io::stdout().lock();
    out.write_all(b"READY\n").expect("stdout");
    out.flush().expect("flush");
    drop(out);
    // Never returns, so the host is never dropped.
    loop {
        std::thread::park();
    }
}

#[test]
fn draft_survives_sigkill_mid_typing() {
    let data = tempfile::tempdir().expect("tempdir");
    let account = seed_offline_account(data.path());
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "draft_crash_child_helper",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CRASH_DIR_ENV, data.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("child starts");
    let stdout = child.stdout.take().expect("child stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("READY") {
                let _ = tx.send(());
                return;
            }
        }
    });
    let ready = rx.recv_timeout(Duration::from_secs(60));
    child.kill().expect("SIGKILL");
    let status = child.wait().expect("child exit");
    assert!(ready.is_ok(), "child never reported READY");
    assert!(!status.success(), "child exited cleanly: {status:?}");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "child not killed by SIGKILL");
    }

    // A fresh host, still offline, shows the Draft from SQLite.
    let host = AppHost::new_offline(
        data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    assert_eq!(host.app_state.accounts[0].id, account);
    assert_eq!(connection(&host), ConnectionState::Offline);
    assert_eq!(draft(&host, &topic_key()).as_deref(), Some(CRASH_DRAFT));
    assert_eq!(host.view.active_draft_key(), Some(topic_key()));
    assert_eq!(composer_body(&host), CRASH_DRAFT);
}
