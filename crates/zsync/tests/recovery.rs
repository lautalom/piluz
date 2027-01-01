//! How `AccountSupervisor` recovers: from a short outage on a quiet Account, from a server
//! restart or upgrade, from proxies that answer for Zulip, and from rate limits. Also what it reports for
//! unfinished commands when it stops for good.

mod common;

use std::error::Error;
use std::time::{Duration, Instant};

use common::{MockSession, TestResult, WAIT, is_connected};
use zapi::{
    Anchor, FlagOp, GetMessagesQuery, MessageDestination, NarrowTerm, SendMessageRequest, TypingOp,
    TypingRequest, ZulipEvent,
};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ActiveView, ChannelId, ConversationKey,
    DeleteFailure, DraftKey, MessageId, SendFailure, VisibilityPolicy,
};
use zsync::{ConnectionState, MediaFetchErrorKind, SyncCommand, SyncConfig, SyncSignal};

const CHANNEL: u64 = 5;
/// A feature level after the one the servers here start at.
const UPGRADED: u32 = FEATURE_LEVEL_13_5 + 1;
const EVENTS: &str = "/api/v1/events";
const REGISTER: &str = "/api/v1/register";
const MESSAGES: &str = "/api/v1/messages";
/// The error text of a command cut off when the supervisor stops.
const CUT_OFF: &str = "stopped before finishing";

struct Session(MockSession);

impl std::ops::Deref for Session {
    type Target = MockSession;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Session {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Backoffs of 20 to 100 ms.
fn fast() -> SyncConfig {
    SyncConfig {
        min_backoff: Duration::from_millis(20),
        max_backoff: Duration::from_millis(100),
        ..SyncConfig::default()
    }
}

impl Session {
    /// A supervisor on a server whose long-polls stay open for a minute without news.
    async fn start(config: SyncConfig) -> Result<Self, Box<dyn Error>> {
        Ok(Self(
            MockSession::start(AccountId("acct-recovery".to_owned()), config, |_| {}).await?,
        ))
    }

    async fn connected(config: SyncConfig) -> Result<Self, Box<dyn Error>> {
        let mut s = Self::start(config).await?;
        s.wait_for(1, is_connected).await?;
        Ok(s)
    }

    /// Receives signals until the supervisor ends and closes the channel.
    async fn wait_for_end(&mut self) -> TestResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        while let Some((_, signal)) = tokio::time::timeout_at(deadline, self.rx.recv()).await? {
            self.seen.push(signal);
        }
        Ok(())
    }

    fn states(&self) -> Vec<ConnectionState> {
        self.seen
            .iter()
            .filter_map(|s| match s {
                SyncSignal::ConnectionState(state) => Some(*state),
                _ => None,
            })
            .collect()
    }

    async fn stop(self) -> TestResult {
        self.0.stop().await
    }
}

fn is_backoff(s: &SyncSignal) -> bool {
    matches!(
        s,
        SyncSignal::ConnectionState(ConnectionState::Backoff { .. })
    )
}

fn is_registered(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::Registered { .. })
}

/// Whether each registration so far said it took over from a queue read to its end.
fn planned(s: &Session) -> Vec<bool> {
    s.seen
        .iter()
        .filter_map(|s| match s {
            SyncSignal::Registered {
                planned_replacement,
                ..
            } => Some(*planned_replacement),
            _ => None,
        })
        .collect()
}

fn is_auth_failed(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::AuthFailed(_))
}

fn is_queue_expired(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::QueueExpired)
}

fn is_restart(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::Event(e) if matches!(e.event, ZulipEvent::Restart(_)))
}

fn is_message(s: &SyncSignal, id: u64) -> bool {
    matches!(s, SyncSignal::Event(e)
        if matches!(&e.event, ZulipEvent::Message { message, .. } if message.id == id))
}

fn topic_key(topic: &str) -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(CHANNEL), topic)
}

fn draft_key(topic: &str) -> DraftKey {
    DraftKey::Conversation(topic_key(topic))
}

fn send(topic: &str) -> SyncCommand {
    SyncCommand::Request(AccountRequest::SendMessage {
        request: SendMessageRequest {
            to: MessageDestination::Channel {
                channel_id: CHANNEL,
                topic: topic.to_owned(),
            },
            content: "hello".to_owned(),
            queue_id: None,
            local_id: Some(topic.to_owned()),
            read_by_sender: None,
            idempotency_key: None,
        },
    })
}

fn fetch_history(topic: &str) -> SyncCommand {
    SyncCommand::Request(AccountRequest::FetchHistory {
        conversation: topic_key(topic),
        query: GetMessagesQuery::newest(vec![NarrowTerm::channel(CHANNEL)], 10),
    })
}

fn fetch_topics(channel_id: u64) -> SyncCommand {
    SyncCommand::Request(AccountRequest::FetchChannelTopics {
        channel_id: ChannelId(channel_id),
        allow_empty_topic_name: true,
    })
}

/// Not the prefix `/api/v1/users/me/`, which presence reports share.
fn topics_path(channel_id: u64) -> String {
    format!("/api/v1/users/me/{channel_id}/topics")
}

#[tokio::test]
async fn a_quiet_account_reconnects_without_waiting_for_the_next_event() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    // A presence report cut off by the blackout would be sent again below.
    s.wait_for(1, |s| matches!(s, SyncSignal::PresenceUpdated { .. }))
        .await?;
    // The blackout ends the waiting long-poll, as a dropped network does.
    s.server.set_blackout(Some(Fault::DropConnection));
    s.wait_for(1, is_backoff).await?;
    s.server.set_blackout(None);
    let restored = Instant::now();
    s.wait_for(2, is_connected).await?;
    assert!(
        restored.elapsed() < Duration::from_secs(2),
        "{:?}",
        restored.elapsed()
    );
    // The poll after that waits again: a second non-blocking one would follow at once. A presence
    // report goes out beside it.
    let polls = |s: &Session| s.server.request_count() - s.server.presence_requests().len() as u64;
    let before = polls(&s);
    s.collect_for(Duration::from_millis(300)).await?;
    assert!(polls(&s) <= before + 1);
    s.stop().await
}

#[tokio::test]
async fn a_server_upgrade_keeps_writes_live_and_replaces_the_queue_later() -> TestResult {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(1500),
        ..fast()
    })
    .await?;
    let first = s.server.live_queues();
    assert_eq!(first.len(), 1);
    s.server.inject_upgrade(UPGRADED);
    s.wait_for(1, is_restart).await?;
    // `Connected` is repeated right after it.
    s.wait_for(2, is_connected).await?;

    s.sup.send(send("before"))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { result: Ok(_), .. })
        )
    })
    .await?;
    // A write that is running while the queue is replaced still reports its own result.
    s.server
        .push_fault_for(MESSAGES, Fault::Delay(Duration::from_millis(2500)));
    s.sup.send(send("across"))?;

    s.wait_for(2, is_registered).await?;
    assert!(
        matches!(s.seen.last(), Some(SyncSignal::Registered { response, planned_replacement: true })
            if response.zulip_feature_level == UPGRADED)
    );
    s.wait_for(2, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { result: Ok(_), .. })
        )
    })
    .await?;
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "after", "<p>x</p>", &[]);
    s.wait_for(1, |s| is_message(s, id)).await?;

    // Never offline on the way, and the old queue is gone.
    let states = s.states();
    assert_eq!(states[0], ConnectionState::Connecting);
    assert!(
        states[1..].iter().all(|s| *s == ConnectionState::Connected),
        "{states:?}"
    );
    let position =
        |pred: fn(&SyncSignal) -> bool| s.seen.iter().rposition(pred).unwrap_or_default();
    assert!(
        position(|s| matches!(s, SyncSignal::QueueExpired))
            < position(|s| matches!(s, SyncSignal::Registered { .. }))
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let live = s.server.live_queues();
        if live.len() == 1 {
            assert_ne!(live, first);
            break;
        }
        assert!(Instant::now() < deadline, "{live:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    s.stop().await
}

#[tokio::test]
async fn a_failed_replacement_after_an_upgrade_keeps_the_old_queue() -> TestResult {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(50),
        ..fast()
    })
    .await?;
    s.server.push_fault_for(REGISTER, Fault::Status(503));
    s.server.push_fault_for(REGISTER, Fault::DropConnection);
    s.server.inject_upgrade(UPGRADED);
    s.wait_for(2, is_registered).await?;
    assert_eq!(s.server.pending_faults(), 0);
    assert_eq!(s.count(is_backoff), 0);
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 0);
    assert_eq!(s.count(is_queue_expired), 1);
    s.stop().await
}

#[tokio::test]
async fn a_restart_at_the_same_feature_level_keeps_the_queue() -> TestResult {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(50),
        ..fast()
    })
    .await?;
    let queues = s.server.live_queues();
    s.server.inject_restart();
    s.wait_for(1, is_restart).await?;
    // Said again, although nothing was offline.
    s.wait_for(2, is_connected).await?;
    s.collect_for(Duration::from_millis(500)).await?;
    assert_eq!(s.count(is_registered), 1);
    assert_eq!(s.count(is_queue_expired), 0);
    assert_eq!(s.server.live_queues(), queues);
    // The queue still delivers, and a later upgrade still replaces it.
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for(1, |s| is_message(s, id)).await?;
    s.server.inject_upgrade(UPGRADED);
    s.wait_for(2, is_registered).await?;
    s.stop().await
}

#[tokio::test]
async fn a_restart_without_a_usable_feature_level_replaces_the_queue() -> TestResult {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(50),
        ..fast()
    })
    .await?;
    for (n, event) in [
        r#"{"type": "restart"}"#,
        r#"{"type": "restart", "zulip_feature_level": null}"#,
        r#"{"type": "restart", "zulip_feature_level": "517"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        s.server.broadcast_event(event.parse()?);
        s.wait_for(n + 2, is_registered).await?;
    }
    s.stop().await
}

/// A Session whose queue is being replaced after an upgrade, with the replacement's
/// `POST /register` held up for `delay`.
async fn replacing(delay: Duration) -> Result<Session, Box<dyn Error>> {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(50),
        ..fast()
    })
    .await?;
    s.server.push_fault_for(REGISTER, Fault::Delay(delay));
    s.server.inject_upgrade(UPGRADED);
    s.wait_for(1, is_restart).await?;
    s.faults_taken().await?;
    Ok(s)
}

/// Waits until the replacement queue exists next to the old one.
async fn both_queues(s: &Session) -> TestResult {
    let deadline = Instant::now() + WAIT;
    while s.server.live_queues().len() < 2 {
        assert!(Instant::now() < deadline, "no replacement queue");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_message_during_the_replacement_registration_is_delivered_once() -> TestResult {
    let mut s = replacing(Duration::from_millis(1500)).await?;
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    assert_eq!(s.server.live_queues().len(), 1, "registered too early");
    s.wait_for(2, is_registered).await?;
    s.collect_for(Duration::from_millis(300)).await?;
    assert_eq!(planned(&s), [false, true]);
    // It comes from the old queue, so before the snapshot that already counts it.
    assert_eq!(s.count(|s| is_message(s, id)), 1);
    let at = |pred: &dyn Fn(&SyncSignal) -> bool| s.seen.iter().rposition(pred);
    assert!(at(&|s| is_message(s, id)) < at(&is_queue_expired));
    assert!(at(&is_queue_expired) < at(&is_registered));
    s.stop().await
}

#[tokio::test]
async fn a_message_in_both_queues_is_delivered_once_after_the_snapshot() -> TestResult {
    let mut s = replacing(Duration::from_millis(500)).await?;
    // Holds up the last read of the old queue until the message is in both.
    s.server
        .push_fault_for(EVENTS, Fault::Delay(Duration::from_millis(1500)));
    both_queues(&s).await?;
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for(2, is_registered).await?;
    assert_eq!(s.server.pending_faults(), 0);
    assert_eq!(planned(&s), [false, true]);
    // The snapshot was made before the message, so an event before it would be undone.
    assert_eq!(s.count(|s| is_message(s, id)), 0);
    s.wait_for(1, |s| is_message(s, id)).await?;
    s.collect_for(Duration::from_millis(300)).await?;
    assert_eq!(s.count(|s| is_message(s, id)), 1);
    s.stop().await
}

#[tokio::test]
async fn a_failed_last_read_does_not_stop_the_replacement() -> TestResult {
    let mut s = replacing(Duration::from_millis(500)).await?;
    s.server.push_fault_for(EVENTS, Fault::Status(503));
    s.wait_for(2, is_registered).await?;
    assert_eq!(s.server.pending_faults(), 0);
    // Messages can be missing, so the receiver has to load its state again.
    assert_eq!(planned(&s), [false, false]);
    s.wait_for(3, is_connected).await?;
    assert_eq!(s.count(is_backoff), 0);
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 0);
    s.stop().await
}

#[tokio::test]
async fn a_last_read_that_times_out_is_not_a_clean_replacement() -> TestResult {
    let mut s = replacing(Duration::from_millis(500)).await?;
    // Longer than the 10 s the read may take.
    s.server
        .push_fault_for(EVENTS, Fault::Delay(Duration::from_secs(60)));
    s.wait_for(2, is_registered).await?;
    assert_eq!(s.server.pending_faults(), 0);
    assert_eq!(planned(&s), [false, false]);
    s.stop().await
}

#[tokio::test]
async fn a_failed_look_at_the_new_queue_is_not_a_clean_replacement() -> TestResult {
    let mut s = replacing(Duration::from_millis(1500)).await?;
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    // The old queue answers after the message is in it, then the new one does not answer.
    s.server
        .push_fault_for(EVENTS, Fault::Delay(Duration::from_millis(1)));
    s.server.push_fault_for(EVENTS, Fault::Status(503));
    s.wait_for(2, is_registered).await?;
    assert_eq!(s.server.pending_faults(), 0);
    assert_eq!(s.count(|s| is_message(s, id)), 1, "the message is kept");
    assert_eq!(planned(&s), [false, false]);
    s.stop().await
}

#[tokio::test]
async fn an_expired_queue_is_not_a_planned_replacement() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    s.server.expire_all_queues();
    s.wait_for(2, is_registered).await?;
    assert_eq!(planned(&s), [false, false]);
    s.stop().await
}

#[tokio::test]
async fn shutdown_during_the_last_read_deletes_both_queues() -> TestResult {
    let s = replacing(Duration::from_millis(500)).await?;
    s.server
        .push_fault_for(EVENTS, Fault::Delay(Duration::from_secs(30)));
    both_queues(&s).await?;
    s.faults_taken().await?;
    tokio::time::timeout(WAIT, s.0.sup.shutdown()).await?;
    assert_eq!(s.0.server.live_queues(), Vec::<String>::new());
    s.0.server.shutdown().await;
    Ok(())
}

/// `(attempt, retry_in_ms)` of every `Backoff`.
fn backoffs(s: &Session) -> Vec<(u32, u64)> {
    s.states()
        .into_iter()
        .filter_map(|state| match state {
            ConnectionState::Backoff {
                attempt,
                retry_in_ms,
            } => Some((attempt, retry_in_ms)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn failing_long_polls_back_off_even_when_short_polls_work() -> TestResult {
    const FAILURES: usize = 7;
    let mut s = Session::connected(SyncConfig {
        min_backoff: Duration::from_millis(20),
        max_backoff: Duration::from_secs(2),
        ..SyncConfig::default()
    })
    .await?;
    s.server
        .set_long_poll_fault(Some(Fault::GatewayStatus(504)));
    s.wait_for(FAILURES, is_backoff).await?;
    let seen = backoffs(&s);
    let attempts: Vec<u32> = seen.iter().map(|(attempt, _)| *attempt).collect();
    assert_eq!(attempts, [1, 2, 3, 4, 5, 6, 7]);
    // Each delay is 50 to 100 % of 20 ms doubled per attempt, so none is below the one before.
    assert!(seen.is_sorted_by_key(|(_, delay)| *delay), "{seen:?}");
    assert!(seen[0].1 <= 20 && seen[FAILURES - 1].1 >= 640, "{seen:?}");
    // The short poll after each failure still says that the Account is connected.
    let states = s.states();
    for pair in states[1..].chunks(2) {
        assert!(
            matches!(
                pair,
                [ConnectionState::Connected, ConnectionState::Backoff { .. }]
            ),
            "{states:?}"
        );
    }

    // A long-poll that works ends the count.
    s.server.set_long_poll_fault(None);
    s.wait_for(FAILURES + 1, is_connected).await?;
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for(1, |s| is_message(s, id)).await?;
    s.server
        .set_long_poll_fault(Some(Fault::GatewayStatus(504)));
    s.wait_for(FAILURES + 1, is_backoff).await?;
    assert_eq!(backoffs(&s)[FAILURES].0, 1);
    s.stop().await
}

#[tokio::test]
async fn a_proxy_401_on_long_polls_alone_still_stops_the_supervisor() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    s.server
        .set_long_poll_fault(Some(Fault::GatewayStatus(401)));
    s.wait_for_end().await?;
    // Two retries, each followed by a short poll that worked. The third 401 is the last.
    assert_eq!(s.count(is_backoff), 2);
    assert_eq!(s.count(is_connected), 3);
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 3);
    assert_eq!(s.states().last(), Some(&ConnectionState::Offline));
    s.stop().await
}

#[tokio::test]
async fn redirects_are_retried_at_the_longest_delay() -> TestResult {
    let config = SyncConfig {
        min_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(400),
        ..SyncConfig::default()
    };
    let mut s = Session::connected(config).await?;
    s.server.set_blackout(Some(Fault::Redirect {
        location: "https://login.zune.test/".to_owned(),
    }));
    s.wait_for(4, is_backoff).await?;
    s.server.set_blackout(None);
    s.wait_for(2, is_connected).await?;
    for state in s.states() {
        if let ConnectionState::Backoff { retry_in_ms, .. } = state {
            assert!((200..=400).contains(&retry_in_ms), "{retry_in_ms}");
        }
    }
    assert!(s.count(|s| *s == SyncSignal::Error("HTTP 302 redirect refused".to_owned())) >= 4);
    s.stop().await
}

#[tokio::test]
async fn a_401_from_a_proxy_stops_the_supervisor_only_when_it_repeats() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    // Twice, then something else, then twice again: never three in a row.
    for fault in [
        Fault::GatewayStatus(401),
        Fault::GatewayStatus(401),
        Fault::Status(503),
        Fault::GatewayStatus(401),
        Fault::GatewayStatus(401),
    ] {
        s.server.push_fault_for(EVENTS, fault);
    }
    // End the poll that is already waiting.
    s.server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for(5, is_backoff).await?;
    s.wait_for(2, is_connected).await?;
    assert!(!s.sup.is_finished());
    // Only a long-poll that works ends the last row of two.
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for(1, |s| is_message(s, id)).await?;

    s.server.set_blackout(Some(Fault::GatewayStatus(401)));
    s.wait_for_end().await?;
    assert_eq!(s.count(is_backoff), 7, "two more retries");
    let auth_failed = SyncSignal::AuthFailed("HTTP 401 from a proxy".to_owned());
    assert_eq!(s.count(|s| *s == auth_failed), 1);
    assert_eq!(s.states().last(), Some(&ConnectionState::Offline));
    s.stop().await
}

#[tokio::test]
async fn a_zulip_401_reports_every_unfinished_command_before_stopping() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    // Six requests hang on the server: the first four writes and the two fetches below. Channel
    // changes run one at a time, so the three after `UpdateUserTopic` wait for it.
    const HANG: Fault = Fault::Delay(Duration::from_secs(30));
    for path in [
        "/api/v1/messages/100",
        "/api/v1/messages/flags",
        "/api/v1/user_uploads",
        "/api/v1/user_topics",
        &topics_path(CHANNEL),
        "/user_uploads/",
    ] {
        s.server.push_fault_for(path, HANG);
    }
    s.sup
        .send(SyncCommand::Request(AccountRequest::DeleteMessage {
            message_id: MessageId(100),
        }))?;
    s.sup.send(SyncCommand::Request(AccountRequest::MarkFlags {
        message_ids: vec![MessageId(101)],
        op: FlagOp::Add,
        flag: "read".to_owned(),
    }))?;
    s.sup.send(SyncCommand::UploadFile {
        key: draft_key("upload"),
        filename: "plan.pdf".to_owned(),
        bytes: vec![1, 2, 3],
    })?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::UpdateUserTopic {
            channel_id: ChannelId(CHANNEL),
            topic: "t".to_owned(),
            policy: VisibilityPolicy::Muted,
            previous_policy: VisibilityPolicy::Followed,
        }))?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::SubscribeChannel {
            channel_id: ChannelId(30),
            name: "design".to_owned(),
        }))?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::UnsubscribeChannel {
            channel_id: ChannelId(CHANNEL),
            name: "general".to_owned(),
        }))?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::SetChannelMuted {
            channel_id: ChannelId(CHANNEL),
            muted: false,
            previous_muted: true,
        }))?;
    s.sup.send(fetch_topics(CHANNEL))?;
    s.sup.send(SyncCommand::FetchMedia {
        url: "/user_uploads/1/a.png".to_owned(),
    })?;
    s.faults_taken().await?;
    // 40 sends fill the write slots, so some of them are still waiting for one.
    for _ in 0..40 {
        s.server.push_fault_for(MESSAGES, HANG);
    }
    for n in 0..40 {
        s.sup.send(send(&format!("send {n}")))?;
    }
    // Reports nothing, before or after.
    s.sup.send(SyncCommand::Request(AccountRequest::SetTyping {
        request: TypingRequest {
            op: TypingOp::Start,
            to: MessageDestination::Direct { user_ids: vec![11] },
        },
    }))?;
    let deadline = Instant::now() + WAIT;
    while s.server.pending_faults() > 11 {
        assert!(Instant::now() < deadline, "29 sends did not start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    s.server.push_fault_for(EVENTS, Fault::Status(401));
    s.server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for_end().await?;

    let cut_off = || Err::<(), _>(CUT_OFF.to_owned());
    for n in 0..40 {
        // A send that was running may have reached the server. One that was waiting did not.
        let error = CUT_OFF.to_owned();
        let failure = if n < 29 {
            SendFailure::Unknown { error }
        } else {
            SendFailure::NotSent {
                error,
                retry_after_secs: None,
            }
        };
        let expected = SyncSignal::Response(AccountResponse::SendFinished {
            local_id: format!("send {n}"),
            result: Err(failure),
        });
        assert_eq!(s.count(|s| *s == expected), 1, "send {n}");
    }
    for expected in [
        SyncSignal::Response(AccountResponse::DeleteMessageFinished {
            message_id: MessageId(100),
            result: cut_off().map_err(DeleteFailure::Request),
        }),
        SyncSignal::Response(AccountResponse::FlagsUpdated {
            message_ids: vec![MessageId(101)],
            op: FlagOp::Add,
            flag: "read".to_owned(),
            result: cut_off(),
        }),
        SyncSignal::FileUploaded {
            key: draft_key("upload"),
            filename: "plan.pdf".to_owned(),
            result: Err(CUT_OFF.to_owned()),
        },
        SyncSignal::Response(AccountResponse::TopicVisibilityUpdated {
            channel_id: ChannelId(CHANNEL),
            topic: "t".to_owned(),
            previous_policy: VisibilityPolicy::Followed,
            result: cut_off(),
        }),
        SyncSignal::Response(AccountResponse::ChannelSubscriptionFinished {
            channel_id: ChannelId(30),
            subscribed: true,
            result: cut_off(),
        }),
        SyncSignal::Response(AccountResponse::ChannelSubscriptionFinished {
            channel_id: ChannelId(CHANNEL),
            subscribed: false,
            result: cut_off(),
        }),
        SyncSignal::Response(AccountResponse::ChannelMuteUpdated {
            channel_id: ChannelId(CHANNEL),
            previous_muted: true,
            result: cut_off(),
        }),
        SyncSignal::Response(AccountResponse::TopicsFailed {
            channel_id: ChannelId(CHANNEL),
            error: CUT_OFF.to_owned(),
        }),
    ] {
        assert_eq!(s.count(|s| *s == expected), 1, "{expected:?}");
    }
    assert_eq!(
        s.count(
            |s| matches!(s, SyncSignal::MediaFetched { result: Err(e), .. }
            if e.kind == MediaFetchErrorKind::Transient)
        ),
        1
    );
    // The reason comes first and `Offline` last, once nothing is unfinished. The request to sign
    // in again comes just before `Offline`.
    let error = SyncSignal::Error("unauthorized".to_owned());
    let error_at = s.seen.iter().position(|s| *s == error);
    let first_failure = s.seen.iter().position(|s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { .. })
        )
    });
    assert!(error_at.is_some() && error_at < first_failure);
    assert_eq!(
        s.seen[s.seen.len() - 2..],
        [
            SyncSignal::AuthFailed("unauthorized".to_owned()),
            SyncSignal::ConnectionState(ConnectionState::Offline)
        ]
    );
    assert_eq!(s.count(is_auth_failed), 1);
    assert_eq!(s.count(is_backoff), 0);
    // Nothing can be handed to a supervisor that has stopped.
    assert!(s.sup.send(send("late")).is_err());
    s.stop().await
}

#[tokio::test]
async fn a_finished_write_is_not_reported_again_when_the_supervisor_stops() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    for n in 0..20 {
        s.sup.send(send(&format!("send {n}")))?;
    }
    s.wait_for(5, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { .. })
        )
    })
    .await?;
    s.server.set_blackout(Some(Fault::Status(401)));
    s.wait_for_end().await?;
    for n in 0..20 {
        let id = format!("send {n}");
        let reports = s.count(|s| {
            matches!(s, SyncSignal::Response(AccountResponse::SendFinished { local_id, .. }) if *local_id == id)
        });
        assert_eq!(reports, 1, "send {n}");
    }
    s.stop().await
}

#[tokio::test]
async fn commands_sent_while_registering_fail_when_the_supervisor_stops() -> TestResult {
    let mut s = Session::start(fast()).await?;
    // Queued before the loop has a chance to run, on this single-threaded runtime.
    s.server.set_blackout(Some(Fault::Status(401)));
    s.sup.send(send("early"))?;
    s.sup.send(fetch_history("early"))?;
    s.wait_for_end().await?;
    assert_eq!(
        s.count(|s| matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { result: Err(_), .. })
        )),
        1
    );
    assert_eq!(
        s.count(|s| matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryFailed { .. })
        )),
        1
    );
    s.stop().await
}

#[tokio::test]
async fn failed_fetches_name_what_failed() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    s.server.push_fault_for(MESSAGES, Fault::Status(500));
    s.sup.send(fetch_history("secret plan"))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryFailed { .. })
        )
    })
    .await?;
    s.server.push_fault_for(MESSAGES, Fault::DropConnection);
    s.sup.send(SyncCommand::Request(AccountRequest::FetchFeed {
        view: ActiveView::Starred,
        generation: 7,
        query: GetMessagesQuery::newest(vec![NarrowTerm::is("starred")], 10),
    }))?;
    s.wait_for(1, |s| {
        matches!(s, SyncSignal::Response(AccountResponse::FeedFailed { .. }))
    })
    .await?;
    s.server
        .push_fault_for(&topics_path(CHANNEL), Fault::Status(503));
    s.sup.send(fetch_topics(CHANNEL))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsFailed { .. })
        )
    })
    .await?;
    for expected in [
        SyncSignal::Response(AccountResponse::HistoryFailed {
            conversation: topic_key("secret plan"),
            before_id: None,
            error: "HTTP 500 (MOCK_FAULT)".to_owned(),
        }),
        SyncSignal::Response(AccountResponse::FeedFailed {
            view: ActiveView::Starred,
            generation: 7,
            error: "network error".to_owned(),
        }),
        SyncSignal::Response(AccountResponse::TopicsFailed {
            channel_id: ChannelId(CHANNEL),
            error: "HTTP 503 (MOCK_FAULT)".to_owned(),
        }),
    ] {
        assert_eq!(s.count(|s| *s == expected), 1, "{expected:?}");
        assert!(!format!("{expected:?}").contains("secret plan"));
    }
    // An older page names the message it was asked for, whether it fails or not.
    s.server.push_fault_for(MESSAGES, Fault::Status(500));
    for _ in 0..2 {
        s.sup
            .send(SyncCommand::Request(AccountRequest::FetchHistory {
                conversation: topic_key("secret plan"),
                query: GetMessagesQuery {
                    anchor: Anchor::Message(101),
                    ..GetMessagesQuery::newest(Vec::new(), 10)
                },
            }))?;
        s.collect_for(Duration::from_millis(200)).await?;
    }
    let anchor = Some(MessageId(101));
    s.wait_for(
        1,
        |s| matches!(s, SyncSignal::Response(AccountResponse::HistoryLoaded { before_id, .. }) if *before_id == anchor),
    )
    .await?;
    assert_eq!(
        s.count(
            |s| matches!(s, SyncSignal::Response(AccountResponse::HistoryFailed { before_id, .. })
            if *before_id == anchor)
        ),
        1
    );
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 0);
    s.stop().await
}

#[test]
fn failed_fetch_debug_hides_topics_and_queries() {
    let failed = |view| {
        SyncSignal::Response(AccountResponse::FeedFailed {
            view,
            generation: 1,
            error: "HTTP 500".to_owned(),
        })
    };
    for (signal, shown) in [
        (
            SyncSignal::Response(AccountResponse::HistoryFailed {
                conversation: topic_key("swordfish"),
                before_id: Some(MessageId(9)),
                error: "HTTP 500".to_owned(),
            }),
            "topic_len: 9",
        ),
        (
            failed(ActiveView::Search {
                query: "swordfish".to_owned(),
            }),
            "query_len: 9",
        ),
        (
            failed(ActiveView::Conversation(topic_key("swordfish"))),
            "topic_len: 9",
        ),
        (failed(ActiveView::Mentions), "Mentions"),
    ] {
        let text = format!("{signal:?}");
        assert!(!text.contains("swordfish"), "{text}");
        assert!(text.contains(shown) && text.contains("HTTP 500"), "{text}");
    }
}

#[tokio::test]
async fn media_failures_say_whether_trying_again_can_help() -> TestResult {
    use MediaFetchErrorKind::{Permanent, Transient};

    let mut s = Session::connected(SyncConfig {
        min_backoff: Duration::from_millis(1),
        ..fast()
    })
    .await?;
    for (n, (fault, kind)) in [
        (Fault::Status(403), Permanent),
        (Fault::Status(404), Permanent),
        (Fault::Status(400), Permanent),
        (Fault::DropConnection, Transient),
        (Fault::Status(500), Transient),
        (Fault::Status(502), Transient),
        (
            Fault::RateLimit {
                retry_after_secs: 0,
            },
            Transient,
        ),
        (Fault::GatewayStatus(401), Transient),
        (
            Fault::Redirect {
                location: "/maintenance".to_owned(),
            },
            Transient,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("{fault:?}");
        s.server.push_fault_for("/user_uploads/", fault);
        s.sup.send(SyncCommand::FetchMedia {
            url: "/user_uploads/1/a.png".to_owned(),
        })?;
        s.wait_for(n + 1, |s| matches!(s, SyncSignal::MediaFetched { .. }))
            .await?;
        let Some(SyncSignal::MediaFetched {
            result: Err(err), ..
        }) = s.seen.last()
        else {
            return Err(format!("{name}: {:?}", s.seen.last()).into());
        };
        assert_eq!(err.kind, kind, "{name}: {err:?}");
    }
    s.stop().await
}

#[tokio::test]
async fn opening_a_conversation_does_not_wait_for_topic_lists() -> TestResult {
    const CHANNELS: u64 = 3_000;
    let mut s = Session::connected(fast()).await?;
    // The first four Topic lists hang, which is as many as run at once.
    for channel in 0..4 {
        s.server
            .push_fault_for(&topics_path(channel), Fault::Delay(Duration::from_secs(30)));
    }
    for channel in 0..CHANNELS {
        s.sup.send(fetch_topics(channel))?;
    }
    s.faults_taken().await?;
    let started = Instant::now();
    s.sup.send(fetch_history("welcome"))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )
    })
    .await?;
    assert!(started.elapsed() < Duration::from_secs(5));
    // None was refused, and none beyond the four hanging ones was sent.
    assert_eq!(
        s.count(|s| matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsFailed { .. })
        )),
        0
    );
    assert_eq!(
        s.count(|s| matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsLoaded { .. })
        )),
        0
    );
    s.stop().await
}

#[tokio::test]
async fn a_rate_limited_fetch_holds_back_the_others_until_retry_after() -> TestResult {
    // `max_backoff` is far below the server's two seconds and must not shorten them.
    let mut s = Session::connected(fast()).await?;
    s.server.push_fault_for(
        &topics_path(CHANNEL),
        Fault::RateLimit {
            retry_after_secs: 2,
        },
    );
    s.sup.send(fetch_topics(CHANNEL))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsFailed { .. })
        )
    })
    .await?;
    let limited = Instant::now();
    // Give the loop a moment to see that the task has ended.
    s.collect_for(Duration::from_millis(50)).await?;

    let requests = s.server.request_count();
    s.sup.send(fetch_history("welcome"))?;
    s.sup.send(fetch_topics(CHANNEL))?;
    s.sup.send(SyncCommand::FetchMedia {
        url: "/user_uploads/1/a.png".to_owned(),
    })?;
    s.collect_for(Duration::from_millis(1200)).await?;
    assert_eq!(s.server.request_count(), requests, "sent during the pause");
    // Writes and events go on, and the Account stays connected.
    s.sup.send(send("welcome"))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { result: Ok(_), .. })
        )
    })
    .await?;
    assert!(limited.elapsed() < Duration::from_millis(1900));

    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )
    })
    .await?;
    assert!(limited.elapsed() >= Duration::from_millis(1900));
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsLoaded { .. })
        )
    })
    .await?;
    s.wait_for(1, |s| matches!(s, SyncSignal::MediaFetched { .. }))
        .await?;
    assert_eq!(s.count(is_backoff), 0);
    s.stop().await
}

#[tokio::test]
async fn a_rate_limited_emoji_host_does_not_hold_back_the_realm() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    let cdn = MockServer::spawn(MockConfig::new(FEATURE_LEVEL_13_5)).await?;
    cdn.add_public_emoji("2.png", vec![1, 2, 3]);
    cdn.push_fault_for(
        "/public_emoji/",
        Fault::RateLimit {
            retry_after_secs: 600,
        },
    );
    let public = |name: &str| SyncCommand::FetchPublicMedia {
        url: format!("{}public_emoji/{name}", cdn.url()),
    };
    s.sup.send(public("1.png"))?;
    s.wait_for(1, |s| matches!(s, SyncSignal::MediaFetched { .. }))
        .await?;
    assert_eq!(cdn.pending_faults(), 0);
    // Give the loop a moment to see that the task has ended.
    s.collect_for(Duration::from_millis(50)).await?;

    let started = Instant::now();
    s.server.add_upload("1/a.png", vec![4, 5, 6]);
    s.sup.send(fetch_history("welcome"))?;
    s.sup.send(fetch_topics(CHANNEL))?;
    s.sup.send(SyncCommand::FetchMedia {
        url: "/user_uploads/1/a.png".to_owned(),
    })?;
    s.sup.send(public("2.png"))?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
        )
    })
    .await?;
    s.wait_for(1, |s| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::TopicsLoaded { .. })
        )
    })
    .await?;
    s.wait_for(2, |s| {
        matches!(s, SyncSignal::MediaFetched { result: Ok(_), .. })
    })
    .await?;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    cdn.shutdown().await;
    s.stop().await
}

#[tokio::test]
async fn supervisor_reports_is_stopped_before_auth_failed_and_after_shutdown() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    assert!(!s.sup.is_stopped());
    s.server.set_long_poll_fault(Some(Fault::Status(401)));
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let item = tokio::time::timeout_at(deadline, s.rx.recv())
            .await?
            .ok_or("signal channel closed")?;
        if matches!(item.1, SyncSignal::AuthFailed(_)) {
            assert!(
                s.sup.is_stopped(),
                "is_stopped must already be true when AuthFailed arrives"
            );
            assert!(matches!(
                s.sup.send(fetch_topics(CHANNEL)),
                Err(zsync::SyncError::Stopped)
            ));
            break;
        }
    }
    s.wait_for_end().await?;
    s.stop().await?;

    let s2 = Session::connected(fast()).await?;
    assert!(!s2.sup.is_stopped());
    assert!(s2.sup.send(SyncCommand::Shutdown).is_ok());
    let deadline = Instant::now() + WAIT;
    while !s2.sup.is_stopped() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(s2.sup.is_stopped());
    s2.stop().await
}

#[tokio::test]
async fn fatal_error_during_planned_replacement_stops_and_deletes_old_queue() -> TestResult {
    let config = SyncConfig {
        restart_reregister_delay: Duration::from_millis(20),
        ..fast()
    };
    let mut s = Session::connected(config).await?;
    let old_queues = s.server.live_queues();
    assert_eq!(old_queues.len(), 1);
    s.server
        .push_fault_for(MESSAGES, Fault::Delay(Duration::from_secs(30)));
    s.sup.send(fetch_history("held"))?;
    s.faults_taken().await?;
    s.server.push_fault_for(REGISTER, Fault::Status(401));
    s.server.inject_upgrade(UPGRADED);
    s.wait_for_end().await?;
    let auth_pos = s
        .seen
        .iter()
        .position(|sig| matches!(sig, SyncSignal::AuthFailed(_)))
        .ok_or("missing AuthFailed")?;
    let offline_pos = s
        .seen
        .iter()
        .position(|sig| matches!(sig, SyncSignal::ConnectionState(ConnectionState::Offline)))
        .ok_or("missing Offline")?;
    assert!(auth_pos < offline_pos, "{:?}", s.seen);
    assert!(s.seen.iter().any(|sig| matches!(
        sig,
        SyncSignal::Response(AccountResponse::HistoryFailed { .. })
    )));
    assert!(
        s.server.live_queues().is_empty(),
        "{:?}",
        s.server.live_queues()
    );
    s.stop().await
}

#[tokio::test]
async fn set_channel_color_syncs_and_broadcasts_subscription_update() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    s.sup
        .send(SyncCommand::Request(AccountRequest::SetChannelColor {
            channel_id: ChannelId(CHANNEL),
            color: "#4f8de4".to_owned(),
            previous_color: None,
        }))?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::ChannelColorUpdated {
                channel_id,
                result: Ok(()),
                ..
            }) if *channel_id == ChannelId(CHANNEL)
        )
    })
    .await?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Event(env) if matches!(
                &env.event,
                zapi::ZulipEvent::Subscription {
                    op,
                    stream_id: Some(id),
                    property: Some(prop),
                    value: Some(val),
                    ..
                } if op == "update"
                    && *id == CHANNEL
                    && prop == "color"
                    && val.as_str() == Some("#4f8de4")
            )
        )
    })
    .await?;

    // Unsubscribed channel returns an error response with previous_color intact.
    s.sup
        .send(SyncCommand::Request(AccountRequest::SetChannelColor {
            channel_id: ChannelId(9999),
            color: "#e4523d".to_owned(),
            previous_color: Some("#76ce90".to_owned()),
        }))?;
    s.wait_for(1, |sig| {
        matches!(
            sig,
            SyncSignal::Response(AccountResponse::ChannelColorUpdated {
                channel_id,
                previous_color,
                result: Err(_),
            }) if *channel_id == ChannelId(9999)
                && previous_color.as_deref() == Some("#76ce90")
        )
    })
    .await?;
    s.stop().await
}
