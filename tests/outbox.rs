//! The send queue end to end against `zmock`: the full `AppHost` writing through `zsync`, with the
//! outbox file on disk. Each test that depends on idempotency keys runs against a server that
//! honours them (Zulip 14.0) and one that does not.
//!
//! `messages_survive_sigkill` re-runs this test binary as a child process that is killed with
//! `SIGKILL` while the server holds its request, so nothing is flushed.

use std::error::Error;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use app::AppHost;
use zapi::{IDEMPOTENCY_KEY_FEATURE_LEVEL, MessageDestination, SendMessageRequest, ZulipClient};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountState, ChannelId, ConnectionState, ConversationKey, DraftKey, OutboxState, SendState,
    UiAction,
};
use zplatform::{MemorySecretStore, StoredCredentials, store_credentials};
use zstore::{AccountIndex, AccountStore, OutboxStore, account_db_path, outbox_db_path};
use zui::OutboxStatus;

type TestResult = Result<(), Box<dyn Error>>;

const EMAIL: &str = "outbox@zune.test";
const API_KEY: &str = "P2outboxKEYq1w2e3r4t5y6u7i8o9p0Z";
/// zmock's canned `general` Channel.
const CHANNEL: ChannelId = ChannelId(5);
const TOPIC: &str = "outbox";
const FRIEND: u64 = 11;
const TIMEOUT: Duration = Duration::from_secs(30);
const LEVELS: [u32; 2] = [FEATURE_LEVEL_13_5, IDEMPOTENCY_KEY_FEATURE_LEVEL];

/// The data directory and the server of the child process.
const CRASH_DIR_ENV: &str = "PILUZ_OUTBOX_CRASH_DIR";
const CRASH_REALM_ENV: &str = "PILUZ_OUTBOX_CRASH_REALM";

fn topic() -> ConversationKey {
    ConversationKey::channel_topic(CHANNEL, TOPIC)
}

fn topic_key() -> DraftKey {
    DraftKey::Conversation(topic())
}

struct Bench {
    data: tempfile::TempDir,
    server: MockServer,
    /// Last, so the server stops inside its runtime.
    rt: tokio::runtime::Runtime,
}

impl Bench {
    /// A server whose newest Topic is [`topic`].
    fn new(feature_level: u32) -> Result<Self, Box<dyn Error>> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let mut config = MockConfig::new(feature_level);
        config.username = EMAIL.to_owned();
        config.api_key = API_KEY.to_owned();
        config.poll_wait = Duration::from_millis(500);
        let server = rt.block_on(MockServer::spawn(config))?;
        server.post_as(FRIEND, "Mock Friend", CHANNEL.0, TOPIC, "<p>seed</p>", &[]);
        Ok(Self {
            data: tempfile::tempdir()?,
            server,
            rt,
        })
    }

    fn connect(&self) -> Result<AppHost, Box<dyn Error>> {
        sign_in(self.data.path(), self.server.url().as_str())
    }

    fn go_offline(&self, host: &mut AppHost) {
        self.server.set_blackout(Some(Fault::Status(503)));
        wait(host, "backoff", |h| {
            matches!(connection(h), Some(ConnectionState::Backoff { .. }))
        });
    }

    /// Waits until the server has exactly `texts` and the open Conversation shows each of them
    /// once, in that order, and nothing is left in the outbox, in memory or on disk.
    fn assert_sent_once(&self, host: &mut AppHost, texts: &[&str]) -> TestResult {
        wait(host, "every message", |h| {
            connected(h) && outbox(h).is_empty() && mine(h).len() >= texts.len()
        });
        // Time for a second copy to show up.
        poll_for(host, Duration::from_millis(300));
        assert_eq!(self.server.sent_contents(), texts);
        assert_eq!(mine(host), texts);
        assert!(host.view.conversation.outbox.is_empty());
        assert!(saved(self.data.path())?.is_empty());
        Ok(())
    }
}

fn submit_login(host: &mut AppHost, realm: &str) -> TestResult {
    let login = &mut host.view.login;
    login.realm_url.replace_text(realm);
    login.email.replace_text(EMAIL);
    login.api_key.replace_text(API_KEY);
    let submission = login.submission().ok_or("form incomplete")?;
    login.submitting = true;
    host.view.push_intent(zui::HostIntent::Login(submission));
    Ok(())
}

/// A signed-in host with the Topic open and its newest messages loaded.
fn sign_in(data: &Path, realm: &str) -> Result<AppHost, Box<dyn Error>> {
    let secrets = Arc::new(MemorySecretStore::new());
    let mut host = AppHost::new_offline(data.to_path_buf(), secrets);
    host.start_runtime(Some(Arc::new(|| {})));
    submit_login(&mut host, realm)?;
    wait(&mut host, "the first sync", |h| {
        h.view.conversation.key == Some(topic())
            && connected(h)
            && !h.view.conversation.messages.is_empty()
    });
    Ok(host)
}

/// The bodies saved in the outbox file, read through a connection of its own.
fn saved(data: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let index = AccountIndex::load(data)?;
    let account = index.entries().first().ok_or("no Account")?;
    let mut store = OutboxStore::new(outbox_db_path(data, &account.account_id)?);
    Ok(store.load()?.into_iter().map(|e| e.body).collect())
}

fn active(host: &AppHost) -> Option<&AccountState> {
    host.app_state.active()
}

fn connection(host: &AppHost) -> Option<ConnectionState> {
    active(host).map(|a| a.connection)
}

fn connected(host: &AppHost) -> bool {
    active(host).is_some_and(|a| {
        a.connection == ConnectionState::Connected && !a.messages.is_awaiting_resync()
    })
}

fn outbox(host: &AppHost) -> &[zmodel::OutboxEntry] {
    active(host).map_or(&[], |a| &a.outbox)
}

/// The user's own messages on screen.
fn mine(host: &AppHost) -> Vec<String> {
    let messages = host.view.conversation.messages.iter();
    messages
        .filter(|m| m.is_mine)
        .map(|m| m.body.plain_text().trim().to_owned())
        .collect()
}

/// The text and the status of every message on its way that is on screen.
fn echoes(host: &AppHost) -> Vec<(&str, &OutboxStatus)> {
    let rows = host.view.conversation.outbox.iter();
    rows.map(|r| (r.text.as_str(), &r.status)).collect()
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
            "timed out waiting for {what}: {:?}, {:?}, login error {:?}",
            connection(host),
            outbox(host),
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

/// Writes `text` in the composer and submits it, all within one poll.
fn submit(host: &mut AppHost, text: &str) {
    host.view.composer.body.replace_text(text);
    host.view.submit_draft();
    assert_eq!(host.view.composer.body.text, "");
    host.poll_once();
    assert_eq!(host.view.composer.body.text, "");
    assert!(active(host).is_some_and(|a| a.drafts.is_empty()));
}

#[test]
fn messages_written_offline_go_out_in_order_once_connected() -> TestResult {
    for level in LEVELS {
        let bench = Bench::new(level)?;
        let mut host = bench.connect()?;
        bench.go_offline(&mut host);
        let texts = ["first", "second", "third"];
        for text in texts {
            submit(&mut host, text);
        }
        let queued = &OutboxStatus::Queued;
        assert_eq!(echoes(&host), texts.map(|t| (t, queued)));
        assert_eq!(saved(bench.data.path())?, texts);
        assert!(bench.server.send_requests().is_empty());
        assert!(active(&host).is_some_and(|a| a.send_state == SendState::Idle));

        bench.server.set_blackout(None);
        bench.assert_sent_once(&mut host, &texts)?;
        assert_eq!(bench.server.send_requests().len(), 3, "level {level}");
    }
    Ok(())
}

#[test]
fn a_queued_message_that_is_taken_back_is_never_sent() -> TestResult {
    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    bench.go_offline(&mut host);
    submit(&mut host, "keep");
    submit(&mut host, "take back");
    let id = outbox(&host)[1].local_id.clone();
    act(&mut host, UiAction::CancelOutboxEntry(id));
    assert_eq!(host.view.composer.body.text, "take back");
    assert_eq!(saved(bench.data.path())?, ["keep"]);

    bench.server.set_blackout(None);
    bench.assert_sent_once(&mut host, &["keep"])?;
    let draft = active(&host).and_then(|a| a.drafts.get(&topic_key()));
    assert_eq!(draft.map(|d| d.0.as_str()), Some("take back"));
    Ok(())
}

fn ask_agent_tool_to_send(data: &Path, link: String, text: &str) -> JoinHandle<String> {
    let params = serde_json::json!({
        "name": "send_message",
        "arguments": {"conversation": link, "text": text},
    });
    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params,
    });
    let data = data.to_owned();
    std::thread::spawn(move || {
        let mut reply = Vec::new();
        match app::mcp::serve(&data, request.to_string().as_bytes(), &mut reply) {
            Ok(()) => String::from_utf8_lossy(&reply).into_owned(),
            Err(err) => err.to_string(),
        }
    })
}

#[test]
fn an_agents_message_is_sent_once_online_or_after_an_outage_and_leaves_typed_text() -> TestResult {
    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    host.view.composer.body.replace_text("still typing");
    let index = AccountIndex::load(bench.data.path())?;
    let account = index
        .entries()
        .first()
        .ok_or("no Account")?
        .account_id
        .clone();
    let link = format!(
        "piluz://conversation/{}/channel/{}/topic/{TOPIC}",
        account.0, CHANNEL.0
    );
    let cache = account_db_path(bench.data.path(), &account)?;
    wait(&mut host, "the Channels in the cache", |_| {
        AccountStore::load_sidebar_snapshot_read_only(&cache).is_ok_and(|c| !c.channels.is_empty())
    });
    let mut sent = Vec::new();
    for text in ["while online", "while offline"] {
        let offline = text == "while offline";
        if offline {
            bench.go_offline(&mut host);
        }
        let agent = ask_agent_tool_to_send(bench.data.path(), link.clone(), text);
        wait(&mut host, "the answer to the agent", |_| {
            agent.is_finished()
        });
        let answer = agent.join().map_err(|_| "the tool panicked")?;
        assert!(answer.contains("Piluz is sending the message"), "{answer}");
        if offline {
            assert_eq!(saved(bench.data.path())?, [text]);
            bench.server.set_blackout(None);
        }
        sent.push(text);
        bench.assert_sent_once(&mut host, &sent)?;
        assert_eq!(host.view.composer.body.text, "still typing");
    }
    Ok(())
}

/// The first message of a new Topic, written offline, opens the Topic there and then.
#[test]
fn a_new_topic_started_offline_opens_at_once_and_is_sent_later() -> TestResult {
    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    bench.go_offline(&mut host);
    host.view.enter_new_topic(CHANNEL, "general".to_owned());
    host.view.composer.new_topic.replace_text("launch");
    submit(&mut host, "the first post");
    let launch = ConversationKey::channel_topic(CHANNEL, "launch");
    assert_eq!(host.view.conversation.key.as_ref(), Some(&launch));
    assert_eq!(
        host.view.active_draft_key(),
        Some(DraftKey::Conversation(launch.clone()))
    );
    assert_eq!(echoes(&host), [("the first post", &OutboxStatus::Queued)]);

    bench.server.set_blackout(None);
    bench.assert_sent_once(&mut host, &["the first post"])?;
    assert_eq!(host.view.conversation.key, Some(launch));
    Ok(())
}

/// The server stores the message and the connection breaks before its answer. The message's event
/// can settle that, or the next request does.
#[test]
fn a_lost_answer_never_sends_a_message_twice() -> TestResult {
    for level in LEVELS {
        let bench = Bench::new(level)?;
        let mut host = bench.connect()?;
        bench.server.push_send_fault(Fault::LoseAnswer);
        submit(&mut host, "only once");
        submit(&mut host, "and then this");
        bench.assert_sent_once(&mut host, &["only once", "and then this"])?;
        assert_keys(&bench, level)?;
    }
    Ok(())
}

/// Requests for the same message have the same key, and older servers get none.
fn assert_keys(bench: &Bench, level: u32) -> TestResult {
    let requests = bench.server.send_requests();
    for a in &requests {
        assert_eq!(
            a.idempotency_key.is_some(),
            level >= IDEMPOTENCY_KEY_FEATURE_LEVEL
        );
        for b in &requests {
            let same = a.content == b.content;
            let sent_without_a_queue = a.local_id.is_none() || b.local_id.is_none();
            assert!(sent_without_a_queue || (a.local_id == b.local_id) == same);
            if a.idempotency_key.is_some() {
                assert_eq!(a.idempotency_key == b.idempotency_key, same);
            }
        }
    }
    Ok(())
}

/// `BAD_EVENT_QUEUE_ID` while a message is on its way: its event went to a queue that is gone, and
/// so did its answer.
#[test]
fn a_lost_queue_mid_send_never_sends_a_message_twice() -> TestResult {
    for level in LEVELS {
        let bench = Bench::new(level)?;
        let mut host = bench.connect()?;
        bench.server.push_send_fault(Fault::LoseAnswer);
        // The host does not know yet, so the message leaves with the old queue.
        bench.server.expire_all_queues();
        submit(&mut host, "across the gap");
        submit(&mut host, "after it");
        bench.assert_sent_once(&mut host, &["across the gap", "after it"])?;
        assert_keys(&bench, level)?;
    }
    Ok(())
}

/// The request itself is lost with the queue. A server that knows keys gets it again. With an older
/// one nobody can tell whether it was sent, so the user decides.
#[test]
fn a_request_lost_with_the_queue_is_repeated_only_where_that_is_safe() -> TestResult {
    let bench = Bench::new(IDEMPOTENCY_KEY_FEATURE_LEVEL)?;
    let mut host = bench.connect()?;
    bench.server.push_send_fault(Fault::DropConnection);
    bench.server.expire_all_queues();
    submit(&mut host, "lost");
    bench.assert_sent_once(&mut host, &["lost"])?;

    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    for retry in [true, false] {
        bench.server.push_send_fault(Fault::DropConnection);
        bench.server.expire_all_queues();
        let text = if retry { "lost" } else { "lost again" };
        submit(&mut host, text);
        wait(&mut host, "the lookup", |h| {
            connected(h) && echoes(h) == [(text, &OutboxStatus::MaybeSent)]
        });
        assert_eq!(saved(bench.data.path())?, [text]);
        // Reconnecting does not send it either.
        bench.go_offline(&mut host);
        bench.server.set_blackout(None);
        wait(&mut host, "the connection", connected);
        poll_for(&mut host, Duration::from_millis(200));
        assert_eq!(echoes(&host), [(text, &OutboxStatus::MaybeSent)]);
        let id = outbox(&host)[0].local_id.clone();
        if retry {
            act(&mut host, UiAction::RetryOutboxEntry(id));
            bench.assert_sent_once(&mut host, &["lost"])?;
        } else {
            act(&mut host, UiAction::CancelOutboxEntry(id));
            assert_eq!(host.view.composer.body.text, "lost again");
            bench.assert_sent_once(&mut host, &["lost"])?;
        }
    }
    Ok(())
}

#[test]
fn a_message_stored_before_a_crash_is_found_though_the_first_lookup_fails() -> TestResult {
    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    let newest_before = active(&host).and_then(|a| a.messages.id_range());
    bench.go_offline(&mut host);
    submit(&mut host, "arrived");
    let mut entry = outbox(&host)[0].clone();
    host.shutdown();
    drop(host);

    entry.state = OutboxState::Sending { first: true };
    entry.sent_at = Some(entry.created_at);
    entry.keyed = false;
    entry.after_id = newest_before.map(|(_, newest)| newest);
    let index = AccountIndex::load(bench.data.path())?;
    let account = index.entries().first().ok_or("no Account")?;
    OutboxStore::new(outbox_db_path(bench.data.path(), &account.account_id)?).save(&entry)?;
    bench.server.set_blackout(None);
    let request_whose_answer_the_crash_lost = SendMessageRequest {
        to: MessageDestination::Channel {
            channel_id: CHANNEL.0,
            topic: TOPIC.to_owned(),
        },
        content: entry.body.clone(),
        queue_id: None,
        local_id: None,
        read_by_sender: Some(true),
        idempotency_key: None,
    };
    let client = ZulipClient::new(bench.server.credentials())?;
    bench
        .rt
        .block_on(client.send_message(&request_whose_answer_the_crash_lost))?;
    bench
        .server
        .push_fault_for_messages_of_one_sender(Fault::Status(500));

    let mut host = restart(bench.data.path())?;
    host.start_runtime(Some(Arc::new(|| {})));
    bench.assert_sent_once(&mut host, &["arrived"])?;
    assert_eq!(bench.server.pending_faults(), 0);
    Ok(())
}

/// A refusal is final until the user acts, and does not hold up the message after it.
#[test]
fn a_refused_message_waits_and_the_next_one_goes_out() -> TestResult {
    for level in LEVELS {
        let bench = Bench::new(level)?;
        let mut host = bench.connect()?;
        bench.server.push_send_fault(Fault::Status(400));
        submit(&mut host, "refused");
        submit(&mut host, "accepted");
        wait(&mut host, "the second message", |h| {
            mine(h) == ["accepted"] && outbox(h).len() == 1
        });
        assert!(host.view.conversation.outbox[0].status.is_failed());
        poll_for(&mut host, Duration::from_millis(200));
        assert_eq!(bench.server.sent_contents(), ["accepted"]);

        let refused = outbox(&host)[0].clone();
        act(
            &mut host,
            UiAction::RetryOutboxEntry(refused.local_id.clone()),
        );
        bench.assert_sent_once(&mut host, &["accepted", "refused"])?;
    }
    Ok(())
}

/// A clean exit offline: the next start shows the messages before it connects.
#[test]
fn queued_messages_survive_a_restart() -> TestResult {
    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    bench.go_offline(&mut host);
    submit(&mut host, "for tomorrow");
    host.shutdown();
    drop(host);
    let mut host = restart(bench.data.path())?;
    assert_eq!(echoes(&host), [("for tomorrow", &OutboxStatus::Queued)]);
    bench.server.set_blackout(None);
    host.start_runtime(Some(Arc::new(|| {})));
    bench.assert_sent_once(&mut host, &["for tomorrow"])
}

/// Signing in again replaces the connection that was sending. The queue goes on with the new one.
#[test]
fn signing_in_again_keeps_the_queue() -> TestResult {
    let bench = Bench::new(IDEMPOTENCY_KEY_FEATURE_LEVEL)?;
    let mut host = bench.connect()?;
    let hold = Fault::Delay(Duration::from_millis(500));
    bench.server.push_send_fault(hold);
    submit(&mut host, "in flight");
    submit(&mut host, "behind it");
    submit_login(&mut host, bench.server.url().as_str())?;
    wait(&mut host, "the second sign-in", |h| {
        !h.view.login.submitting
    });
    assert_eq!(host.app_state.accounts.len(), 1);
    wait(&mut host, "the Topic", |h| {
        h.view.conversation.key == Some(topic())
    });
    bench.assert_sent_once(&mut host, &["in flight", "behind it"])?;
    assert_keys(&bench, IDEMPOTENCY_KEY_FEATURE_LEVEL)
}

/// A new host on `data`, not connected yet, whose Account can sign in.
fn restart(data: &Path) -> Result<AppHost, Box<dyn Error>> {
    let index = AccountIndex::load(data)?;
    let account = index.entries().first().ok_or("no Account")?;
    let secrets = Arc::new(MemorySecretStore::new());
    let credentials = StoredCredentials {
        username: EMAIL.to_owned(),
        api_key: API_KEY.to_owned(),
    };
    store_credentials(secrets.as_ref(), account.account_id.as_str(), &credentials)?;
    Ok(AppHost::new_offline(data.to_path_buf(), secrets))
}

#[test]
#[ignore = "child process of messages_survive_sigkill"]
fn outbox_crash_child_helper() -> TestResult {
    let (Some(dir), Ok(realm)) = (
        std::env::var_os(CRASH_DIR_ENV),
        std::env::var(CRASH_REALM_ENV),
    ) else {
        return Ok(());
    };
    let mut host = sign_in(&PathBuf::from(dir), &realm)?;
    submit(&mut host, "in flight");
    submit(&mut host, "behind it");
    let states: Vec<_> = outbox(&host).iter().map(|e| e.state.clone()).collect();
    assert_eq!(
        states,
        [OutboxState::Sending { first: true }, OutboxState::Queued]
    );
    // Long enough for the request to arrive, and shorter than the server holds it.
    poll_for(&mut host, Duration::from_millis(300));
    let mut out = std::io::stdout().lock();
    out.write_all(b"READY\n")?;
    out.flush()?;
    drop(out);
    // Never returns, so the host is never dropped.
    loop {
        std::thread::park();
    }
}

/// Runs [`outbox_crash_child_helper`] until it is ready and kills it.
fn crash(data: &Path, realm: &str) -> TestResult {
    let mut child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "outbox_crash_child_helper",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CRASH_DIR_ENV, data)
        .env(CRASH_REALM_ENV, realm)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(stdout).lines().map_while(Result::ok);
        if lines.any(|line| line.contains("READY")) {
            let _ = tx.send(());
        }
    });
    let ready = rx.recv_timeout(Duration::from_secs(60));
    child.kill()?;
    let status = child.wait()?;
    assert!(ready.is_ok(), "the child never reported READY");
    assert!(!status.success(), "the child exited cleanly: {status:?}");
    Ok(())
}

#[test]
fn messages_survive_sigkill() -> TestResult {
    for level in LEVELS {
        let bench = Bench::new(level)?;
        let hold = Fault::Delay(Duration::from_secs(1));
        bench.server.push_send_fault(hold);
        crash(bench.data.path(), bench.server.url().as_str())?;

        // Still offline, the next start shows both as queued while keeping the in-flight state.
        let mut host = restart(bench.data.path())?;
        assert_eq!(
            echoes(&host),
            [
                ("in flight", &OutboxStatus::Queued),
                ("behind it", &OutboxStatus::Queued)
            ]
        );
        assert_eq!(
            outbox(&host)
                .iter()
                .map(|e| e.state.clone())
                .collect::<Vec<_>>(),
            [OutboxState::Unconfirmed, OutboxState::Queued]
        );
        // The server finishes the request of the dead process.
        let deadline = Instant::now() + TIMEOUT;
        while bench.server.sent_contents().is_empty() {
            assert!(Instant::now() < deadline, "the request never arrived");
            std::thread::sleep(Duration::from_millis(5));
        }
        host.start_runtime(Some(Arc::new(|| {})));
        bench.assert_sent_once(&mut host, &["in flight", "behind it"])?;
        assert_keys(&bench, level)?;
    }
    Ok(())
}

/// Below feature level 529, a request that never reached the server before a crash ends in
/// `MaybeSent` after reconnect so the user decides instead of silently duplicating it.
#[test]
fn a_lost_request_before_529_waits_for_the_user_after_restart() -> TestResult {
    let bench = Bench::new(FEATURE_LEVEL_13_5)?;
    let mut host = bench.connect()?;
    bench.go_offline(&mut host);
    submit(&mut host, "vanished");
    let mut entry = outbox(&host)[0].clone();
    host.shutdown();
    drop(host);

    // Simulate a crash after the entry was marked in flight and before the request arrived.
    entry.state = OutboxState::Sending { first: true };
    entry.sent_at = Some(1_800_000_000);
    entry.keyed = false;
    entry.after_id = None;
    let index = AccountIndex::load(bench.data.path())?;
    let account = index.entries().first().ok_or("no Account")?;
    OutboxStore::new(outbox_db_path(bench.data.path(), &account.account_id)?).save(&entry)?;

    let mut host = restart(bench.data.path())?;
    assert_eq!(echoes(&host), [("vanished", &OutboxStatus::Queued)]);
    assert_eq!(outbox(&host)[0].state, OutboxState::Unconfirmed);

    bench.server.set_blackout(None);
    host.start_runtime(Some(Arc::new(|| {})));
    wait(&mut host, "the ambiguous failure", |h| {
        connected(h) && echoes(h) == [("vanished", &OutboxStatus::MaybeSent)]
    });
    assert!(host.view.conversation.outbox[0].can_cancel);
    poll_for(&mut host, Duration::from_millis(200));
    assert!(bench.server.sent_contents().is_empty());
    Ok(())
}
