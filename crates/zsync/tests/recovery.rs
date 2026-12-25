//! How `AccountSupervisor` recovers: from a short outage on a quiet Account, from a server
//! restart, from proxies that answer for Zulip, and from rate limits. Also what it reports for
//! unfinished commands when it stops for good.

use std::error::Error;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use zapi::{
    FlagOp, GetMessagesQuery, MessageDestination, NarrowTerm, RegisterRequest, SendMessageRequest,
    TypingOp, TypingRequest, ZulipClient, ZulipEvent,
};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{
    AccountId, ActiveView, ChannelId, ConversationKey, DraftKey, MessageId, VisibilityPolicy,
};
use zsync::{
    AccountSupervisor, ConnectionState, MediaFetchErrorKind, SyncCommand, SyncConfig, SyncSignal,
};

type TestResult = Result<(), Box<dyn Error>>;

/// Upper bound for any single wait.
const WAIT: Duration = Duration::from_secs(20);
const CHANNEL: u64 = 5;
const EVENTS: &str = "/api/v1/events";
const REGISTER: &str = "/api/v1/register";
const MESSAGES: &str = "/api/v1/messages";
/// The error text of a command cut off when the supervisor stops.
const CUT_OFF: &str = "stopped before finishing";

struct Session {
    server: MockServer,
    sup: AccountSupervisor,
    rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>,
    seen: Vec<SyncSignal>,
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
        let mut mock = MockConfig::new(FEATURE_LEVEL_13_5);
        mock.poll_wait = Duration::from_secs(60);
        let server = MockServer::spawn(mock).await?;
        let client = ZulipClient::new(server.credentials())?;
        let (tx, rx) = mpsc::unbounded_channel();
        let sup = AccountSupervisor::spawn(
            AccountId("acct-recovery".to_owned()),
            client,
            RegisterRequest::default(),
            config,
            tx,
        );
        Ok(Self {
            server,
            sup,
            rx,
            seen: Vec::new(),
        })
    }

    async fn connected(config: SyncConfig) -> Result<Self, Box<dyn Error>> {
        let mut s = Self::start(config).await?;
        s.wait_for(1, is_connected).await?;
        Ok(s)
    }

    /// Receives signals until `n` of them, counted from the start, match `pred`.
    async fn wait_for(&mut self, n: usize, pred: impl Fn(&SyncSignal) -> bool) -> TestResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.count(&pred) < n {
            let item = tokio::time::timeout_at(deadline, self.rx.recv())
                .await
                .map_err(|_| format!("timed out; seen {:?}", self.seen))?;
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    /// Receives signals until the supervisor ends and closes the channel.
    async fn wait_for_end(&mut self) -> TestResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        while let Some((_, signal)) = tokio::time::timeout_at(deadline, self.rx.recv()).await? {
            self.seen.push(signal);
        }
        Ok(())
    }

    async fn collect_for(&mut self, time: Duration) -> TestResult {
        let deadline = tokio::time::Instant::now() + time;
        while let Ok(item) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            self.seen.push(item.ok_or("signal channel closed")?.1);
        }
        Ok(())
    }

    fn count(&self, pred: impl Fn(&SyncSignal) -> bool) -> usize {
        self.seen.iter().filter(|s| pred(s)).count()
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

    /// Waits until the server has taken every queued fault, so faulted requests are in flight.
    async fn faults_taken(&self) -> TestResult {
        let deadline = Instant::now() + WAIT;
        while self.server.pending_faults() > 0 {
            if Instant::now() > deadline {
                return Err("faults were not taken".into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }

    async fn stop(self) -> TestResult {
        tokio::time::timeout(WAIT, self.sup.shutdown()).await?;
        self.server.shutdown().await;
        Ok(())
    }
}

fn is_connected(s: &SyncSignal) -> bool {
    matches!(s, SyncSignal::ConnectionState(ConnectionState::Connected))
}

fn is_backoff(s: &SyncSignal) -> bool {
    matches!(
        s,
        SyncSignal::ConnectionState(ConnectionState::Backoff { .. })
    )
}

fn topic_key(topic: &str) -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(CHANNEL), topic)
}

fn draft_key(topic: &str) -> DraftKey {
    DraftKey::Conversation(topic_key(topic))
}

fn send(topic: &str) -> SyncCommand {
    SyncCommand::Send {
        key: draft_key(topic),
        request: SendMessageRequest {
            to: MessageDestination::Channel {
                channel_id: CHANNEL,
                topic: topic.to_owned(),
            },
            content: "hello".to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: None,
        },
    }
}

fn fetch_history(topic: &str) -> SyncCommand {
    SyncCommand::FetchHistory {
        conversation: topic_key(topic),
        query: GetMessagesQuery::newest(vec![NarrowTerm::channel(CHANNEL)], 10),
    }
}

fn fetch_topics(channel_id: u64) -> SyncCommand {
    SyncCommand::FetchChannelTopics {
        channel_id: ChannelId(channel_id),
        allow_empty_topic_name: true,
    }
}

#[tokio::test]
async fn a_quiet_account_reconnects_without_waiting_for_the_next_event() -> TestResult {
    let mut s = Session::connected(fast()).await?;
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
    // The poll after that waits again: a second non-blocking one would follow at once.
    let requests = s.server.request_count();
    s.collect_for(Duration::from_millis(300)).await?;
    assert!(s.server.request_count() <= requests + 1);
    s.stop().await
}

#[tokio::test]
async fn a_server_restart_keeps_writes_live_and_replaces_the_queue_later() -> TestResult {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(1500),
        ..fast()
    })
    .await?;
    let first = s.server.live_queues();
    assert_eq!(first.len(), 1);
    s.server.inject_restart();
    s.wait_for(
        1,
        |s| matches!(s, SyncSignal::Event(e) if matches!(e.event, ZulipEvent::Restart(_))),
    )
    .await?;
    // `zmodel` stops writes on this event, so `Connected` is repeated right after it.
    s.wait_for(2, is_connected).await?;

    s.sup.send(send("before"))?;
    s.wait_for(1, |s| {
        matches!(s, SyncSignal::SendFinished { result: Ok(_), .. })
    })
    .await?;
    // A write that is running while the queue is replaced still reports its own result.
    s.server
        .push_fault_for(MESSAGES, Fault::Delay(Duration::from_millis(2500)));
    s.sup.send(send("across"))?;

    s.wait_for(2, |s| matches!(s, SyncSignal::Registered(_)))
        .await?;
    s.wait_for(2, |s| {
        matches!(s, SyncSignal::SendFinished { result: Ok(_), .. })
    })
    .await?;
    let id = s
        .server
        .post_as(11, "Mock Friend", CHANNEL, "after", "<p>x</p>", &[]);
    s.wait_for(1, |s| {
        matches!(s, SyncSignal::Event(e)
            if matches!(&e.event, ZulipEvent::Message { message, .. } if message.id == id))
    })
    .await?;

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
            < position(|s| matches!(s, SyncSignal::Registered(_)))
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
async fn a_failed_replacement_after_a_restart_keeps_the_old_queue() -> TestResult {
    let mut s = Session::connected(SyncConfig {
        restart_reregister_delay: Duration::from_millis(50),
        ..fast()
    })
    .await?;
    s.server.push_fault_for(REGISTER, Fault::Status(503));
    s.server.push_fault_for(REGISTER, Fault::DropConnection);
    s.server.inject_restart();
    s.wait_for(2, |s| matches!(s, SyncSignal::Registered(_)))
        .await?;
    assert_eq!(s.server.pending_faults(), 0);
    assert_eq!(s.count(is_backoff), 0);
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 0);
    assert_eq!(s.count(|s| matches!(s, SyncSignal::QueueExpired)), 1);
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

    s.server.set_blackout(Some(Fault::GatewayStatus(401)));
    s.wait_for_end().await?;
    assert_eq!(s.count(is_backoff), 7, "two more retries");
    assert_eq!(s.states().last(), Some(&ConnectionState::Offline));
    s.stop().await
}

#[tokio::test]
async fn a_zulip_401_reports_every_unfinished_command_before_stopping() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    // Six requests hang on the server: these four writes and two of the fetches below.
    const HANG: Fault = Fault::Delay(Duration::from_secs(30));
    for path in [
        "/api/v1/messages/100",
        "/api/v1/messages/flags",
        "/api/v1/user_uploads",
        "/api/v1/user_topics",
        "/api/v1/users/me/",
        "/user_uploads/",
    ] {
        s.server.push_fault_for(path, HANG);
    }
    s.sup.send(SyncCommand::DeleteMessage {
        message_id: MessageId(100),
    })?;
    s.sup.send(SyncCommand::MarkFlags {
        message_ids: vec![MessageId(101)],
        op: FlagOp::Add,
        flag: "read".to_owned(),
    })?;
    s.sup.send(SyncCommand::UploadFile {
        key: draft_key("upload"),
        filename: "plan.pdf".to_owned(),
        bytes: vec![1, 2, 3],
    })?;
    s.sup.send(SyncCommand::UpdateUserTopic {
        channel_id: ChannelId(CHANNEL),
        topic: "t".to_owned(),
        policy: VisibilityPolicy::Muted,
    })?;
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
    s.sup.send(SyncCommand::SetTyping {
        request: TypingRequest {
            op: TypingOp::Start,
            to: MessageDestination::Direct { user_ids: vec![11] },
        },
    })?;
    let deadline = Instant::now() + WAIT;
    while s.server.pending_faults() > 12 {
        assert!(Instant::now() < deadline, "28 sends did not start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    s.server.push_fault_for(EVENTS, Fault::Status(401));
    s.server
        .post_as(11, "Mock Friend", CHANNEL, "t", "<p>x</p>", &[]);
    s.wait_for_end().await?;

    let cut_off = || Err::<(), _>(CUT_OFF.to_owned());
    for n in 0..40 {
        let expected = SyncSignal::SendFinished {
            key: draft_key(&format!("send {n}")),
            result: Err(CUT_OFF.to_owned()),
        };
        assert_eq!(s.count(|s| *s == expected), 1, "send {n}");
    }
    for expected in [
        SyncSignal::DeleteMessageFinished {
            message_id: MessageId(100),
            result: cut_off(),
        },
        SyncSignal::FlagsUpdated { result: cut_off() },
        SyncSignal::FileUploaded {
            key: draft_key("upload"),
            filename: "plan.pdf".to_owned(),
            result: Err(CUT_OFF.to_owned()),
        },
        SyncSignal::UserTopicUpdated { result: cut_off() },
        SyncSignal::TopicsFailed {
            channel_id: ChannelId(CHANNEL),
            error: CUT_OFF.to_owned(),
        },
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
    // The reason comes first and `Offline` last, once nothing is unfinished.
    let error = SyncSignal::Error("unauthorized".to_owned());
    let error_at = s.seen.iter().position(|s| *s == error);
    let first_failure = s
        .seen
        .iter()
        .position(|s| matches!(s, SyncSignal::SendFinished { .. }));
    assert!(error_at.is_some() && error_at < first_failure);
    assert_eq!(
        s.seen.last(),
        Some(&SyncSignal::ConnectionState(ConnectionState::Offline))
    );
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
    s.wait_for(5, |s| matches!(s, SyncSignal::SendFinished { .. }))
        .await?;
    s.server.set_blackout(Some(Fault::Status(401)));
    s.wait_for_end().await?;
    for n in 0..20 {
        let key = draft_key(&format!("send {n}"));
        let reports =
            s.count(|s| matches!(s, SyncSignal::SendFinished { key: k, .. } if *k == key));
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
        s.count(|s| matches!(s, SyncSignal::SendFinished { result: Err(_), .. })),
        1
    );
    assert_eq!(
        s.count(|s| matches!(s, SyncSignal::HistoryFailed { .. })),
        1
    );
    s.stop().await
}

#[tokio::test]
async fn failed_fetches_name_what_failed() -> TestResult {
    let mut s = Session::connected(fast()).await?;
    s.server.push_fault_for(MESSAGES, Fault::Status(500));
    s.sup.send(fetch_history("secret plan"))?;
    s.wait_for(1, |s| matches!(s, SyncSignal::HistoryFailed { .. }))
        .await?;
    s.server.push_fault_for(MESSAGES, Fault::DropConnection);
    s.sup.send(SyncCommand::FetchFeed {
        view: ActiveView::Starred,
        query: GetMessagesQuery::newest(vec![NarrowTerm::is("starred")], 10),
    })?;
    s.wait_for(1, |s| matches!(s, SyncSignal::FeedFailed { .. }))
        .await?;
    s.server
        .push_fault_for("/api/v1/users/me/", Fault::Status(503));
    s.sup.send(fetch_topics(CHANNEL))?;
    s.wait_for(1, |s| matches!(s, SyncSignal::TopicsFailed { .. }))
        .await?;
    for expected in [
        SyncSignal::HistoryFailed {
            conversation: topic_key("secret plan"),
            error: "HTTP 500 (MOCK_FAULT)".to_owned(),
        },
        SyncSignal::FeedFailed {
            view: ActiveView::Starred,
            error: "network error".to_owned(),
        },
        SyncSignal::TopicsFailed {
            channel_id: ChannelId(CHANNEL),
            error: "HTTP 503 (MOCK_FAULT)".to_owned(),
        },
    ] {
        assert_eq!(s.count(|s| *s == expected), 1, "{expected:?}");
        assert!(!format!("{expected:?}").contains("secret plan"));
    }
    assert_eq!(s.count(|s| matches!(s, SyncSignal::Error(_))), 0);
    s.stop().await
}

#[test]
fn failed_fetch_debug_hides_topics_and_queries() {
    let failed = |view| SyncSignal::FeedFailed {
        view,
        error: "HTTP 500".to_owned(),
    };
    for (signal, shown) in [
        (
            SyncSignal::HistoryFailed {
                conversation: topic_key("swordfish"),
                error: "HTTP 500".to_owned(),
            },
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
    for _ in 0..4 {
        s.server
            .push_fault_for("/api/v1/users/me/", Fault::Delay(Duration::from_secs(30)));
    }
    for channel in 0..CHANNELS {
        s.sup.send(fetch_topics(channel))?;
    }
    s.faults_taken().await?;
    let started = Instant::now();
    s.sup.send(fetch_history("welcome"))?;
    s.wait_for(1, |s| matches!(s, SyncSignal::HistoryLoaded { .. }))
        .await?;
    assert!(started.elapsed() < Duration::from_secs(5));
    // None was refused, and none beyond the four hanging ones was sent.
    assert_eq!(s.count(|s| matches!(s, SyncSignal::TopicsFailed { .. })), 0);
    assert_eq!(s.count(|s| matches!(s, SyncSignal::TopicsLoaded { .. })), 0);
    s.stop().await
}

#[tokio::test]
async fn a_rate_limited_fetch_holds_back_the_others_until_retry_after() -> TestResult {
    // `max_backoff` is far below the server's two seconds and must not shorten them.
    let mut s = Session::connected(fast()).await?;
    s.server.push_fault_for(
        "/api/v1/users/me/",
        Fault::RateLimit {
            retry_after_secs: 2,
        },
    );
    s.sup.send(fetch_topics(CHANNEL))?;
    s.wait_for(1, |s| matches!(s, SyncSignal::TopicsFailed { .. }))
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
        matches!(s, SyncSignal::SendFinished { result: Ok(_), .. })
    })
    .await?;
    assert!(limited.elapsed() < Duration::from_millis(1900));

    s.wait_for(1, |s| matches!(s, SyncSignal::HistoryLoaded { .. }))
        .await?;
    assert!(limited.elapsed() >= Duration::from_millis(1900));
    s.wait_for(1, |s| matches!(s, SyncSignal::TopicsLoaded { .. }))
        .await?;
    s.wait_for(1, |s| matches!(s, SyncSignal::MediaFetched { .. }))
        .await?;
    assert_eq!(s.count(is_backoff), 0);
    s.stop().await
}
