//! M1 end to end against the local Docker Zulip `13.5-0` stack behind `docker/zulip/proxy.py`.
//!
//! Ignored by default; `scripts/m1-docker-demo.sh` boots the stack and runs it with
//! `ZUNE_DOCKER_URL` (default `http://127.0.0.1:19981`), `ZUNE_DOCKER_EMAIL`, and
//! `ZUNE_DOCKER_API_KEY`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use app::AppHost;
use rune::{Env, Runtime, Waker};
use zmodel::{ConversationKey, UiAction};
use zplatform::MemorySecretStore;
use zstore::{AccountStore, account_db_path};

const DEFAULT_URL: &str = "http://127.0.0.1:19981";
const CHANNEL: &str = "zune-fixtures";
const TOPIC: &str = "rich-content";
/// Debug builds use a 30 s hang deadline for Rune's unoptimized first frame, as in `m1_flow.rs`.
#[cfg(not(debug_assertions))]
const COLD_START_BUDGET_MS: u128 = 300;
#[cfg(debug_assertions)]
const COLD_START_BUDGET_MS: u128 = 30_000;

fn env_or(name: &str, default: Option<&str>) -> String {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
        _ => default
            .map(str::to_owned)
            .unwrap_or_else(|| panic!("{name} must be set; run scripts/m1-docker-demo.sh")),
    }
}

fn poll_until(host: &mut AppHost, timeout: Duration, done: impl Fn(&AppHost) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        host.poll_once();
        if done(host) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
#[ignore = "needs the Docker Zulip stack; run scripts/m1-docker-demo.sh"]
fn m1_against_docker_zulip() {
    let realm_url = env_or("ZUNE_DOCKER_URL", Some(DEFAULT_URL));
    let email = env_or("ZUNE_DOCKER_EMAIL", None);
    let api_key = env_or("ZUNE_DOCKER_API_KEY", None);
    let data = tempfile::tempdir().expect("tempdir");
    let data_dir = data.path().to_path_buf();
    let secrets = Arc::new(MemorySecretStore::new());
    let waker: Waker = Arc::new(|| {});

    let mut host = AppHost::new_offline(data_dir.clone(), secrets.clone());
    host.start_runtime(Some(waker));
    let login = &mut host.view.login;
    login.realm_url.replace_text(&realm_url);
    login.email.replace_text(&email);
    login.api_key.replace_text(&api_key);
    let submission = login.submission().expect("form complete");
    login.submitting = true;
    host.view.push_intent(zui::HostIntent::Login(submission));

    // Login, then the Channel list and the fixture Topic.
    let started = Instant::now();
    let ready = poll_until(&mut host, Duration::from_secs(60), |h| {
        h.view
            .sidebar
            .channels
            .iter()
            .any(|c| c.name == CHANNEL && c.topics.iter().any(|t| t.name == TOPIC))
    });
    assert!(
        ready,
        "channels and topics did not load: login error {:?}",
        host.view.login.error
    );
    println!("login to topics: {} ms", started.elapsed().as_millis());
    let channel_id = host
        .view
        .sidebar
        .channels
        .iter()
        .find(|c| c.name == CHANNEL)
        .map(|c| c.id)
        .expect("channel");
    let conv = ConversationKey::channel_topic(channel_id, TOPIC);

    // Open the Topic as a click would, and wait for its last page of messages.
    host.view
        .push_action(UiAction::OpenConversation(conv.clone()));
    let loaded = poll_until(&mut host, Duration::from_secs(60), |h| {
        h.view.conversation.key.as_ref() == Some(&conv) && h.view.conversation.messages.len() >= 11
    });
    let online_count = host.view.conversation.messages.len();
    assert!(loaded, "only {online_count} messages loaded");
    assert!(online_count <= 50, "more than one page: {online_count}");
    println!("{CHANNEL} > {TOPIC}: {online_count} messages");

    let account = host.app_state.accounts[0].id.clone();
    drop(host);
    {
        let store =
            AccountStore::open(account_db_path(&data_dir, &account).expect("path")).expect("db");
        let cached = store.load_recent_messages(&conv, 50).expect("cached");
        assert_eq!(cached.len(), online_count);
    }

    // Restart offline and paint the first frame from SQLite.
    let started = Instant::now();
    let host = AppHost::new_offline(data_dir, secrets);
    let mut ui = Runtime::new(
        host,
        zui::view::<AppHost>,
        (1200.0, 800.0),
        Env::new(true, 1.0),
    );
    ui.frame(1.0 / 60.0);
    let elapsed = started.elapsed();
    println!("cold start to first frame: {} ms", elapsed.as_millis());
    assert!(
        elapsed.as_millis() < COLD_START_BUDGET_MS,
        "cold start took {} ms",
        elapsed.as_millis()
    );
    let mut cold = (None, 0);
    ui.update(|host, _tx| {
        cold = (
            host.view.conversation.key.clone(),
            host.view.conversation.messages.len(),
        );
    });
    assert_eq!(cold, (Some(conv), online_count));
    assert!(ui.find(&format!("channel-{}", channel_id.0)).is_some());
}
