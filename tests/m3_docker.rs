//! M3 end to end against the local Docker Zulip `13.5-0` stack behind `docker/zulip/proxy.py`.
//!
//! Alice and Bob each run a full `AppHost`, signed in through the login form with their own
//! data directory. Alice writes everything through her composer and the message actions: a
//! Topic message, a Direct Message, a message starting a new Topic, an uploaded PNG, an edit,
//! a reaction added and removed, and a deletion. Each one must reach Bob's host within 1 s of
//! Alice's action. Bob also downloads and decodes the uploaded image within that second.
//! Finally Alice leaves an unsent Draft, quits, and a fresh offline host restores it from her
//! SQLite store.
//!
//! Ignored by default; `scripts/m3-docker-demo.sh` boots the stack and runs it with
//! `ZUNE_DOCKER_URL` (default `http://127.0.0.1:19981`), `ZUNE_DOCKER_ALICE_EMAIL`,
//! `ZUNE_DOCKER_ALICE_API_KEY`, `ZUNE_DOCKER_BOB_EMAIL`, and `ZUNE_DOCKER_BOB_API_KEY`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app::AppHost;
use rune::{ImageCache, Waker};
use url::Url;
use zapi::{Credentials, SecretString, ZulipClient};
use zmodel::{
    AccountId, ChannelId, ConnectionState, ConversationKey, DraftKey, MessageId, SendState,
    UiAction, UploadState, UserId,
};
use zplatform::MemorySecretStore;
use zstore::{AccountStore, account_db_path};
use zui::{MessageRow, PendingUpload};

const DEFAULT_URL: &str = "http://127.0.0.1:19981";
const CHANNEL: &str = "zune-fixtures";
const TOPIC: &str = "live-m3";
const LIVE_BUDGET: Duration = Duration::from_secs(1);
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
const UPLOAD_NAME: &str = "m3-docker-pixel.png";

/// A 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn env_or(name: &str, default: Option<&str>) -> String {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
        _ => default
            .map(str::to_owned)
            .unwrap_or_else(|| panic!("{name} must be set; run scripts/m3-docker-demo.sh")),
    }
}

fn client(realm_url: &str, email: &str, api_key: &str) -> ZulipClient {
    ZulipClient::new(Credentials {
        realm_url: Url::parse(realm_url).expect("realm URL"),
        username: email.to_owned(),
        api_key: SecretString::new(api_key.to_owned()),
    })
    .expect("client")
}

/// Alice's and Bob's hosts, polled together so Alice's writes and Bob's receipt both make
/// progress while a test step waits.
struct Pair {
    alice: AppHost,
    bob: AppHost,
}

impl Pair {
    fn poll_until(&mut self, timeout: Duration, done: impl Fn(&AppHost, &AppHost) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.alice.poll_once();
            self.bob.poll_once();
            if done(&self.alice, &self.bob) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Polls until `done` holds and fails unless that happens within [`LIVE_BUDGET`] of
    /// `started`. Prints and returns the latency.
    fn wait_live(
        &mut self,
        what: &str,
        started: Instant,
        done: impl Fn(&AppHost, &AppHost) -> bool,
    ) -> Duration {
        let seen = self.poll_until(LIVE_BUDGET * 5, done);
        let elapsed = started.elapsed();
        assert!(seen, "{what}: not seen within {:?}", LIVE_BUDGET * 5);
        println!("latency {what}: {} ms", elapsed.as_millis());
        assert!(
            elapsed < LIVE_BUDGET,
            "{what}: took {} ms",
            elapsed.as_millis()
        );
        elapsed
    }

    /// Opens `conv` in both hosts and waits until each has its history.
    fn open_both(&mut self, conv: &ConversationKey) {
        for host in [&mut self.alice, &mut self.bob] {
            host.view
                .pending_actions
                .push(UiAction::OpenConversation(conv.clone()));
        }
        let ready = |h: &AppHost| {
            h.view.conversation.key.as_ref() == Some(conv)
                && connection(h) == ConnectionState::Connected
                && h.app_state
                    .active()
                    .is_some_and(|a| !a.messages.is_awaiting_resync())
        };
        let opened = self.poll_until(SETUP_TIMEOUT, |a, b| ready(a) && ready(b));
        assert!(opened, "conversation did not open in both hosts");
    }
}

/// Signs `email` in through the login form and waits for the Channel list.
fn sign_in(data_dir: &Path, realm_url: &str, email: &str, api_key: &str) -> AppHost {
    let waker: Waker = Arc::new(|| {});
    let mut host = AppHost::new_offline(data_dir.to_path_buf(), Arc::new(MemorySecretStore::new()));
    host.start_runtime(Some(waker));
    let login = &mut host.view.login;
    login.realm_url.replace_text(realm_url);
    login.email.replace_text(email);
    login.api_key.replace_text(api_key);
    let submission = login.submission().expect("form complete");
    login.submitting = true;
    host.view.pending_login = Some(submission);
    let deadline = Instant::now() + SETUP_TIMEOUT;
    while Instant::now() < deadline {
        host.poll_once();
        if host.view.sidebar.channels.iter().any(|c| c.name == CHANNEL)
            && connection(&host) == ConnectionState::Connected
        {
            return host;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "channels did not load: login error {:?}",
        host.view.login.error
    );
}

fn connection(host: &AppHost) -> ConnectionState {
    host.app_state
        .active()
        .map(|a| a.connection)
        .unwrap_or_default()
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

fn thumbs(host: &AppHost, id: u64) -> Option<usize> {
    row(host, id)?
        .reactions
        .iter()
        .find(|p| p.emoji_code == "1f44d")
        .map(|p| p.count)
}

fn draft(host: &AppHost, key: &DraftKey) -> Option<String> {
    host.app_state
        .active()
        .and_then(|a| a.drafts.get(key))
        .map(|t| t.0.clone())
}

fn sent(host: &AppHost, key: &DraftKey) -> bool {
    draft(host, key).is_none()
        && host
            .app_state
            .active()
            .is_some_and(|a| a.send_state == SendState::Idle)
}

fn own_id(host: &AppHost) -> UserId {
    host.app_state
        .active()
        .and_then(|a| a.user_id)
        .expect("user ID")
}

/// Types `text` into Alice's composer and lets her host collect it.
fn type_draft(host: &mut AppHost, text: &str) {
    host.view.composer.body.replace_text(text);
    host.poll_once();
}

/// The text between `](` and `)` of the first Markdown link in `text`.
fn link_target(text: &str) -> Option<&str> {
    let start = text.find("](")? + 2;
    let end = text[start..].find(')')? + start;
    Some(&text[start..end])
}

#[test]
#[ignore = "needs the Docker Zulip stack; run scripts/m3-docker-demo.sh"]
fn m3_writes_reach_another_user_against_docker_zulip() {
    let realm_url = env_or("ZUNE_DOCKER_URL", Some(DEFAULT_URL));
    let alice_email = env_or("ZUNE_DOCKER_ALICE_EMAIL", None);
    let alice_key = env_or("ZUNE_DOCKER_ALICE_API_KEY", None);
    let bob_email = env_or("ZUNE_DOCKER_BOB_EMAIL", None);
    let bob_key = env_or("ZUNE_DOCKER_BOB_API_KEY", None);
    let alice_data = tempfile::tempdir().expect("tempdir");
    let bob_data = tempfile::tempdir().expect("tempdir");
    let files = tempfile::tempdir().expect("tempdir");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let bob_client = client(&realm_url, &bob_email, &bob_key);
    // Each run writes text no earlier run used, so lookups never match old messages.
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();

    let mut pair = Pair {
        alice: sign_in(alice_data.path(), &realm_url, &alice_email, &alice_key),
        bob: sign_in(bob_data.path(), &realm_url, &bob_email, &bob_key),
    };
    let channel_id: ChannelId = pair
        .alice
        .view
        .sidebar
        .channels
        .iter()
        .find(|c| c.name == CHANNEL)
        .map(|c| c.id)
        .expect("channel");
    let alice_account: AccountId = pair.alice.app_state.accounts[0].id.clone();
    let (alice_id, bob_id) = (own_id(&pair.alice), own_id(&pair.bob));
    let topic = ConversationKey::channel_topic(channel_id, TOPIC);
    let topic_key = DraftKey::Conversation(topic.clone());
    let dm = ConversationKey::direct_message([alice_id, bob_id]);
    let dm_key = DraftKey::Conversation(dm.clone());
    pair.open_both(&topic);
    println!(
        "{CHANNEL} > {TOPIC}: {} messages on open for Bob",
        pair.bob.view.conversation.messages.len()
    );
    let mut latencies = Vec::new();

    // 1. Channel and Topic message.
    let text = format!("m3 docker topic message {nonce}");
    type_draft(&mut pair.alice, &text);
    let started = Instant::now();
    pair.alice.view.submit_draft();
    latencies.push(pair.wait_live("send_topic", started, |a, b| {
        find_row(b, &text).is_some() && sent(a, &topic_key)
    }));

    // 2. Direct Message.
    pair.open_both(&dm);
    let text = format!("m3 docker direct message {nonce}");
    type_draft(&mut pair.alice, &text);
    let started = Instant::now();
    pair.alice.view.submit_draft();
    latencies.push(pair.wait_live("send_dm", started, |a, b| {
        find_row(b, &text).is_some() && sent(a, &dm_key)
    }));
    pair.open_both(&topic);

    // 3. A new Topic named in the composer.
    let new_topic = format!("m3 docker new topic {nonce}");
    let new_key = DraftKey::NewTopic { channel_id };
    pair.alice
        .view
        .enter_new_topic(channel_id, CHANNEL.to_owned());
    pair.alice.view.composer.new_topic.replace_text(&new_topic);
    type_draft(&mut pair.alice, &format!("m3 docker first message {nonce}"));
    assert!(
        draft(&pair.alice, &new_key).is_some(),
        "new Topic Draft not saved"
    );
    let started = Instant::now();
    pair.alice.view.submit_draft();
    latencies.push(pair.wait_live("send_new_topic", started, |a, b| {
        let listed = b.app_state.active().is_some_and(|acct| {
            acct.topics
                .get(&channel_id)
                .is_some_and(|ts| ts.iter().any(|t| t.name == new_topic))
        });
        listed && sent(a, &new_key)
    }));
    pair.alice.view.leave_new_topic();

    // 4. A PNG attached, uploaded, linked, and sent; Bob downloads and decodes it.
    let png = files.path().join(UPLOAD_NAME);
    std::fs::write(&png, PNG).expect("write png");
    let note = format!("m3 docker upload {nonce}");
    type_draft(&mut pair.alice, &note);
    pair.alice.view.pending_uploads.push(PendingUpload {
        account: pair
            .alice
            .app_state
            .active_account
            .clone()
            .expect("active account"),
        key: topic_key.clone(),
        path: png,
    });
    let linked = pair.poll_until(SETUP_TIMEOUT, |a, _| {
        a.app_state
            .active()
            .is_some_and(|acct| acct.upload_state == UploadState::Idle)
            && draft(a, &topic_key).is_some_and(|d| d.contains("/user_uploads/"))
    });
    assert!(
        linked,
        "upload did not finish: {:?}",
        pair.alice
            .app_state
            .active()
            .map(|a| a.upload_state.clone())
    );
    let with_link = draft(&pair.alice, &topic_key).expect("draft");
    assert!(
        with_link.contains(&format!("[{UPLOAD_NAME}](")),
        "link: {with_link:?}"
    );
    let url = link_target(&with_link).expect("link target").to_owned();
    let started = Instant::now();
    pair.alice.view.submit_draft();
    let received = pair.poll_until(LIVE_BUDGET * 5, |a, b| {
        find_row(b, &note).is_some() && sent(a, &topic_key)
    });
    assert!(received, "upload message did not reach Bob");
    let bytes = rt
        .block_on(bob_client.fetch_authorized_bytes(&url))
        .expect("Bob downloads the upload");
    assert_eq!(bytes, PNG, "Bob got different bytes");
    let decoder = ImageCache::new(Arc::new(|| {}));
    let size = decoder.load(bytes).wait().map_err(|e| format!("{e:?}"));
    assert_eq!(size, Ok([1, 1]), "PNG did not decode");
    let elapsed = started.elapsed();
    println!(
        "latency upload_received_and_decoded: {} ms",
        elapsed.as_millis()
    );
    assert!(
        elapsed < LIVE_BUDGET,
        "upload receipt and decode took {} ms",
        elapsed.as_millis()
    );
    latencies.push(elapsed);

    // 5. Edit: the Markdown source loads into Alice's edit box, the save reaches Bob.
    let text = format!("m3 docker edit target {nonce}");
    type_draft(&mut pair.alice, &text);
    pair.alice.view.submit_draft();
    assert!(pair.poll_until(SETUP_TIMEOUT, |a, b| {
        find_row(a, &text).is_some() && find_row(b, &text).is_some()
    }));
    let msg = find_row(&pair.alice, &text).expect("edit target");
    pair.alice
        .view
        .pending_actions
        .push(UiAction::BeginEditMessage(MessageId(msg)));
    let loaded = pair.poll_until(SETUP_TIMEOUT, |a, _| {
        a.view.edit_box.message_id == Some(MessageId(msg))
            && !a.view.edit_box.loading
            && a.view.edit_box.text.text == text
    });
    assert!(
        loaded,
        "raw message did not load: {:?}",
        pair.alice.view.edit_box.error
    );
    let edited = format!("m3 docker edited {nonce}");
    pair.alice.view.edit_box.text.replace_text(&edited);
    pair.alice.poll_once();
    let started = Instant::now();
    pair.alice
        .view
        .pending_actions
        .push(UiAction::SaveEditMessage);
    latencies.push(pair.wait_live("edit", started, |a, b| {
        row_text(b, msg).contains(&edited)
            && row(b, msg).is_some_and(|m| m.last_edit_timestamp.is_some())
            && a.app_state
                .active()
                .is_some_and(|acct| acct.editing.is_none())
    }));

    // 6. Reaction add and remove.
    let thumbs_up = || UiAction::ToggleReaction {
        message_id: MessageId(msg),
        emoji_name: "thumbs_up".to_owned(),
        emoji_code: "1f44d".to_owned(),
        reaction_type: "unicode_emoji".to_owned(),
    };
    let started = Instant::now();
    pair.alice.view.pending_actions.push(thumbs_up());
    latencies.push(pair.wait_live("reaction_add", started, |a, b| {
        thumbs(b, msg) == Some(1) && thumbs(a, msg) == Some(1)
    }));
    let started = Instant::now();
    pair.alice.view.pending_actions.push(thumbs_up());
    latencies.push(pair.wait_live("reaction_remove", started, |a, b| {
        thumbs(b, msg).is_none() && thumbs(a, msg).is_none()
    }));

    // 7. Delete.
    let started = Instant::now();
    pair.alice
        .view
        .pending_actions
        .push(UiAction::DeleteMessage(MessageId(msg)));
    latencies.push(pair.wait_live("delete", started, |a, b| {
        row(b, msg).is_none() && row(a, msg).is_none()
    }));
    for host in [&pair.alice, &pair.bob] {
        assert!(
            host.app_state
                .active()
                .is_some_and(|a| a.write_error.is_none()),
            "write error after the round trip"
        );
    }
    let slowest = latencies.iter().max().copied().unwrap_or_default();
    println!("latency slowest_live_update: {} ms", slowest.as_millis());

    // 8. Alice leaves a Draft and quits; her SQLite store and a fresh offline host keep it.
    let unsent = format!("m3 docker unsent draft {nonce}\nsecond line");
    type_draft(&mut pair.alice, &unsent);
    assert_eq!(
        draft(&pair.alice, &topic_key).as_deref(),
        Some(unsent.as_str())
    );
    let Pair { alice, bob } = pair;
    drop(alice);
    drop(bob);
    {
        let store =
            AccountStore::open(account_db_path(alice_data.path(), &alice_account).expect("path"))
                .expect("db");
        let drafts = store.load_drafts().expect("drafts");
        assert!(
            drafts.iter().any(|(k, t)| *k == topic_key && t.0 == unsent),
            "Draft missing from SQLite"
        );
    }
    let host = AppHost::new_offline(
        alice_data.path().to_path_buf(),
        Arc::new(MemorySecretStore::new()),
    );
    assert_eq!(connection(&host), ConnectionState::Offline);
    assert_eq!(host.view.conversation.key, Some(topic));
    assert_eq!(draft(&host, &topic_key).as_deref(), Some(unsent.as_str()));
    assert_eq!(
        host.view.composer.body.text, unsent,
        "composer did not restore"
    );
    println!("offline draft restore: ok");
}
