//! M1 end to end against `zmock` replaying `fixtures/zulip-13.5/`: log in with an email and
//! API key, sync the sidebar and the `zune-fixtures > rich-content` Topic, cache and decode
//! media, shut down, then cold-start offline from SQLite and paint the first Rune frame.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use app::{AppHost, derive_account_id};
use rune::{Env, Runtime, Waker};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use zmock::{FEATURE_LEVEL_8_0, FEATURE_LEVEL_13_5, Fixtures, MockConfig, MockServer};
use zmodel::{ChannelId, ConversationKey, MessageId, WidgetView};
use zplatform::{MemorySecretStore, PlatformError, SecretStore};
use zrender::Block;
use zstore::{AccountIndex, AccountStore, MediaCache, account_db_path};

const EMAIL: &str = "m1.owner@zune.test";
const API_KEY: &str = "M1flowKEYa1b2c3d4e5f6g7h8i9j0XYZ";
/// Message 24's inline image thumbnail, under `/user_uploads/`.
const THUMB_PATH: &str = "thumbnail/2/a2/DH1DwE0bWg1mPdGJNISq6B6X/tiny.png/840x560.webp";
const CHANNEL: ChannelId = ChannelId(4);
const TOPIC: &str = "rich-content";
/// Opening the SQLite cache, in every build.
const CACHE_LOAD_BUDGET_MS: u128 = 300;
/// Cache load plus the first frame. An unoptimized build spends about 700 ms in Rune's first
/// headless frame on hosted Windows runners, where DirectWrite scans the fonts, so debug builds
/// get a wider limit. Release builds keep the 300 ms budget.
#[cfg(not(debug_assertions))]
const COLD_START_BUDGET_MS: u128 = 300;
#[cfg(debug_assertions)]
const COLD_START_BUDGET_MS: u128 = 3_000;
/// Distinctive text from fixture message bodies that must never reach the log.
const BODY_SNIPPETS: &[&str] = &[
    "Where should we eat",
    "Release checklist",
    "Plain prose with",
    "Spoiler header",
    "This message was",
];

/// A 4x4 RGBA PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x06, 0x00, 0x00, 0x00, 0xa9, 0xf1, 0x9e,
    0x7e, 0x00, 0x00, 0x00, 0x15, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x0c, 0x19, 0xfe, 0x83, 0x01, 0x03, 0xe9, 0x02, 0x00, 0x0f, 0x7b, 0x27, 0xd9, 0x49, 0x1c,
    0x34, 0x6f, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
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

/// Installs the redacting subscriber process-wide once, so logs from Tokio worker threads
/// are captured too, and returns its buffer.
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

/// Counts writes so a failed login can be shown to leave the store untouched.
#[derive(Default)]
struct RecordingStore {
    inner: MemorySecretStore,
    writes: Mutex<usize>,
}

impl RecordingStore {
    fn writes(&self) -> usize {
        self.writes.lock().map(|w| *w).unwrap_or(usize::MAX)
    }
}

impl SecretStore for RecordingStore {
    fn get(&self, account_id: &str) -> Result<Option<String>, PlatformError> {
        self.inner.get(account_id)
    }

    fn set(&self, account_id: &str, secret: &str) -> Result<(), PlatformError> {
        *self.writes.lock().map_err(|_| PlatformError::Poisoned)? += 1;
        self.inner.set(account_id, secret)
    }

    fn delete(&self, account_id: &str) -> Result<(), PlatformError> {
        self.inner.delete(account_id)
    }
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/zulip-13.5")
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime")
}

fn mock_config(feature_level: u32) -> MockConfig {
    let mut config = MockConfig::new(feature_level);
    config.username = EMAIL.to_owned();
    config.api_key = API_KEY.to_owned();
    config.poll_wait = Duration::from_millis(500);
    config.fixtures = Fixtures::load_dir(&fixtures_dir()).expect("fixtures load");
    config
        .fixtures
        .uploads
        .push((THUMB_PATH.to_owned(), PNG.to_vec()));
    config
}

fn noop_waker() -> Waker {
    Arc::new(|| {})
}

/// Fills the login form and submits it the way the Sign in button does.
fn submit_login(host: &mut AppHost, realm_url: &str) {
    let login = &mut host.view.login;
    login.realm_url.replace_text(realm_url);
    login.email.replace_text(EMAIL);
    login.api_key.replace_text(API_KEY);
    let submission = login.submission().expect("form complete");
    login.submitting = true;
    host.view.pending_login = Some(submission);
}

/// Polls `host` until `done` holds or `timeout` passes.
fn poll_until(host: &mut AppHost, timeout: Duration, done: impl Fn(&AppHost) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        host.poll_once();
        if done(host) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn rich_content() -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, TOPIC)
}

fn image_url(realm_url: &str) -> String {
    format!("{realm_url}user_uploads/{THUMB_PATH}")
}

fn has_image(blocks: &[Block], url: &str) -> bool {
    blocks
        .iter()
        .any(|b| matches!(b, Block::Image { src, .. } if src == url))
}

/// Every file under `dir`, recursively.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).expect("read_dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn m1_login_sync_media_and_offline_cold_start() {
    let logs = log_capture();
    let rt = tokio_rt();
    let server = rt
        .block_on(MockServer::spawn(mock_config(FEATURE_LEVEL_13_5)))
        .expect("zmock starts");
    let realm_url = server.url().to_string();
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let secrets = Arc::new(MemorySecretStore::new());

    // First start: nothing cached, so the login form opens.
    let mut host = AppHost::new_offline(data_dir.clone(), secrets.clone());
    assert!(host.app_state.accounts.is_empty());
    assert!(host.view.login.open, "first start opens the login form");
    host.start_runtime(Some(noop_waker()));

    submit_login(&mut host, &realm_url);
    let img = image_url(&realm_url);
    let synced = poll_until(&mut host, Duration::from_secs(30), |h| {
        h.view.conversation.messages.len() == 11
            && h.view
                .conversation
                .messages
                .iter()
                .all(|m| m.id != MessageId(22) || matches!(m.widget, Some(WidgetView::Poll(_))))
            && h.view.media.contains_key(&img)
    });
    assert!(
        synced,
        "sync did not finish: login error {:?}, {} messages, {} media",
        host.view.login.error,
        host.view.conversation.messages.len(),
        host.view.media.len()
    );

    // Login state.
    assert!(!host.view.login.open);
    assert!(!host.view.login.submitting);
    assert_eq!(host.view.login.error, None);
    assert_eq!(host.app_state.accounts.len(), 1);
    let account = host.app_state.accounts[0].id.clone();
    assert_eq!(account, derive_account_id(&realm_url, 9));
    assert!(!account.as_str().contains("zune"), "opaque account id");

    // Sidebar and Conversation.
    let channel = host
        .view
        .sidebar
        .channels
        .iter()
        .find(|c| c.name == "zune-fixtures")
        .expect("zune-fixtures in the sidebar");
    assert!(channel.topics.iter().any(|t| t.name == TOPIC && t.active));
    assert_eq!(host.view.conversation.key, Some(rich_content()));
    assert_eq!(
        host.view.conversation.title,
        "#zune-fixtures › rich-content"
    );
    let ids: Vec<u64> = host
        .view
        .conversation
        .messages
        .iter()
        .map(|m| m.id.0)
        .collect();
    assert_eq!(ids, (15..=25).collect::<Vec<_>>());
    let msg = |id: u64| {
        host.view
            .conversation
            .messages
            .iter()
            .find(|m| m.id == MessageId(id))
            .expect("message present")
    };
    assert!(matches!(msg(22).widget, Some(WidgetView::Poll(_))));
    assert!(matches!(msg(23).widget, Some(WidgetView::Todo(_))));
    assert!(
        has_image(&msg(24).body.blocks, &img),
        "msg 24 image preview"
    );

    // Media: cached on disk and decoded into the view.
    let media = MediaCache::open(&data_dir, &account).expect("media cache");
    assert_eq!(media.get(&img).expect("media read").as_deref(), Some(PNG));
    assert!(
        host.view.media.contains_key(&img),
        "decoded image in the view"
    );

    // Clicked links never reach the OS opener in tests, and unsafe schemes are dropped.
    assert!(!host.allow_external_open);
    host.view
        .pending_open_urls
        .extend(["javascript:alert(1)".to_owned(), "/help".to_owned()]);
    host.poll_once();
    assert!(host.view.pending_open_urls.is_empty());

    // Persisted state.
    let index = AccountIndex::load(&data_dir).expect("accounts.json");
    assert_eq!(index.entries().len(), 1);
    assert_eq!(index.entries()[0].account_id, account);
    {
        let store =
            AccountStore::open(account_db_path(&data_dir, &account).expect("path")).expect("db");
        let cached = store
            .load_recent_messages(&rich_content(), 50)
            .expect("cached messages");
        assert_eq!(cached.len(), 11);
    }
    let stored = secrets
        .get(account.as_str())
        .expect("secret read")
        .expect("credentials stored in the secret store");
    assert!(stored.contains(API_KEY));

    // Shut everything down; the supervisor deletes its queue on the way out.
    let started = Instant::now();
    drop(host);
    println!("host shutdown: {} ms", started.elapsed().as_millis());
    assert!(
        server.live_queues().is_empty(),
        "event queues left behind: {}",
        server.live_queues().len()
    );
    rt.block_on(server.shutdown());
    drop(rt);

    // Shutting down wrote the sidebar, which is saved in the background.
    {
        let store =
            AccountStore::open(account_db_path(&data_dir, &account).expect("path")).expect("db");
        let snapshot = store.load_sidebar_snapshot().expect("snapshot");
        assert!(snapshot.channels.iter().any(|c| c.name == "zune-fixtures"));
        assert!(
            snapshot
                .topics
                .iter()
                .any(|(c, t)| *c == CHANNEL && t.iter().any(|t| t.name == TOPIC))
        );
    }

    // No plaintext secret or email anywhere in the data directory.
    for path in files_under(&data_dir) {
        let bytes = std::fs::read(&path).expect("read data file");
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        assert!(!contains(&bytes, EMAIL.as_bytes()), "email in {name:?}");
        assert!(!contains(&bytes, API_KEY.as_bytes()), "API key in {name:?}");
    }

    // Offline cold start: SQLite to first painted frame, with the network gone.
    let started = Instant::now();
    let host = AppHost::new_offline(data_dir.clone(), secrets.clone());
    let loaded = started.elapsed();
    let mut ui = Runtime::new(
        host,
        zui::view::<AppHost>,
        (1200.0, 800.0),
        Env::new(true, 1.0),
    );
    ui.frame(1.0 / 60.0);
    let elapsed = started.elapsed();
    println!(
        "cold start: {} ms total ({} ms cache load, {} ms runtime and first frame)",
        elapsed.as_millis(),
        loaded.as_millis(),
        (elapsed - loaded).as_millis()
    );
    assert!(
        loaded.as_millis() < CACHE_LOAD_BUDGET_MS,
        "cache load took {} ms",
        loaded.as_millis()
    );
    assert!(
        elapsed.as_millis() < COLD_START_BUDGET_MS,
        "cold start took {} ms",
        elapsed.as_millis()
    );
    assert!(ui.find("channel-4").is_some(), "cached Channel painted");
    assert!(
        ui.find("channel-4/topic-0").is_some(),
        "cached Topic painted"
    );
    assert!(ui.find("conversation-header").is_some());
    for _ in 0..12 {
        ui.settle_all();
        ui.frame(1.0 / 60.0);
    }
    assert!(ui.find("m25").is_some(), "newest cached message painted");

    let mut cold_ids = Vec::new();
    let mut cold_title = String::new();
    let mut cold_channels = Vec::new();
    let mut cold_login_open = true;
    ui.update(|host, _tx| {
        cold_ids = host
            .view
            .conversation
            .messages
            .iter()
            .map(|m| m.id.0)
            .collect();
        cold_title = host.view.conversation.title.clone();
        cold_channels = host
            .view
            .sidebar
            .channels
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    c.topics.iter().map(|t| t.name.clone()).collect(),
                )
            })
            .collect::<Vec<(String, Vec<String>)>>();
        cold_login_open = host.view.login.open;
    });
    assert_eq!(cold_ids, (15..=25).collect::<Vec<_>>());
    assert_eq!(cold_title, "#zune-fixtures › rich-content");
    assert!(!cold_login_open);
    assert!(
        cold_channels
            .iter()
            .any(|(name, topics)| name == "zune-fixtures" && topics.iter().any(|t| t == TOPIC))
    );
    drop(ui);

    // Nothing sensitive reached the log, and the capture did see the run.
    let out = logs.contents();
    assert!(
        out.contains("organization added"),
        "capture missed the login:\n{out}"
    );
    assert!(
        out.contains("cold_load_ms="),
        "capture missed the cold start:\n{out}"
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

#[test]
fn feature_level_8_login_is_rejected_cleanly() {
    let logs = log_capture();
    let rt = tokio_rt();
    let server = rt
        .block_on(MockServer::spawn(mock_config(FEATURE_LEVEL_8_0)))
        .expect("zmock starts");
    let realm_url = server.url().to_string();
    let data = tempfile::tempdir().expect("tempdir");
    let secrets = Arc::new(RecordingStore::default());

    let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets.clone());
    host.start_runtime(Some(noop_waker()));
    submit_login(&mut host, &realm_url);
    let failed = poll_until(&mut host, Duration::from_secs(15), |h| {
        h.view.login.error.is_some()
    });
    assert!(failed, "login neither failed nor timed out cleanly");
    let error = host.view.login.error.clone().unwrap_or_default();
    assert!(
        error.contains("feature level 237") && error.contains("277"),
        "unexpected error: {error}"
    );
    assert!(!host.view.login.submitting);
    assert!(host.view.login.open);
    assert!(host.app_state.accounts.is_empty());

    drop(host);
    rt.block_on(server.shutdown());

    assert!(!data.path().join(AccountIndex::FILE_NAME).exists());
    assert!(
        AccountIndex::load(data.path())
            .expect("index")
            .entries()
            .is_empty()
    );
    assert_eq!(secrets.writes(), 0, "secret store written");
    let id = derive_account_id(&realm_url, 9);
    assert_eq!(secrets.get(id.as_str()).expect("read"), None);
    let out = logs.contents();
    for forbidden in [EMAIL, API_KEY] {
        assert!(!out.contains(forbidden), "{forbidden:?} leaked:\n{out}");
    }
}

#[test]
fn invalid_server_urls_fail_before_any_request() {
    let data = tempfile::tempdir().expect("tempdir");
    let secrets = Arc::new(RecordingStore::default());
    let mut host = AppHost::new_offline(data.path().to_path_buf(), secrets.clone());
    host.start_runtime(None);
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://u:p@chat.zune.test",
    ] {
        submit_login(&mut host, bad);
        host.poll_once();
        assert!(host.view.login.error.is_some(), "{bad} accepted");
        assert!(!host.view.login.submitting);
        host.view.login.error = None;
    }
    assert_eq!(secrets.writes(), 0);
}
