//! `AccountSupervisor` against `zmock`: registration, concurrent fetches during a long-poll,
//! queue expiry, the feature-level floor, and media downloads.

use std::error::Error;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use zapi::{
    GetMessagesQuery, MessageDestination, NarrowTerm, RegisterRequest, SendMessageRequest,
    ZulipClient, ZulipEvent, ZulipEventEnvelope,
};
use zmock::{
    FEATURE_LEVEL_8_0, FEATURE_LEVEL_9_0, FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer,
};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ChannelId, ConversationKey, MessageId, TopicSummary,
};
use zsync::{
    AccountSupervisor, ConnectionState, MediaFetchError, MediaFetchErrorKind, SyncCommand,
    SyncConfig, SyncSignal,
};

type TestResult = Result<(), Box<dyn Error>>;
type Signals = mpsc::UnboundedReceiver<(AccountId, SyncSignal)>;

/// Upper bound for any single wait, far above the mock's 2 s long-poll.
const WAIT: Duration = Duration::from_secs(10);
/// The channel and topic of zmock's canned messages (ids 100 to 102).
const CANNED_CHANNEL: u64 = 5;

fn account() -> AccountId {
    AccountId("acct-test".to_owned())
}

async fn start(
    config: MockConfig,
) -> Result<(MockServer, AccountSupervisor, Signals), Box<dyn Error>> {
    let server = MockServer::spawn(config).await?;
    let client = ZulipClient::new(server.credentials())?;
    let (tx, rx) = mpsc::unbounded_channel();
    let sync_config = SyncConfig {
        min_backoff: Duration::from_millis(50),
        max_backoff: Duration::from_millis(200),
        ..SyncConfig::default()
    };
    let sup = AccountSupervisor::spawn(
        account(),
        client,
        RegisterRequest::default(),
        sync_config,
        tx,
    );
    Ok((server, sup, rx))
}

/// Receives signals until `pick` returns `Some`, failing after [`WAIT`].
async fn next_matching<T>(
    rx: &mut Signals,
    mut pick: impl FnMut(SyncSignal) -> Option<T>,
) -> Result<T, Box<dyn Error>> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let item = tokio::time::timeout_at(deadline, rx.recv()).await?;
        let Some((acct, signal)) = item else {
            return Err("signal channel closed".into());
        };
        assert_eq!(acct, account());
        if let Some(found) = pick(signal) {
            return Ok(found);
        }
    }
}

/// Posts a message through a second client; zmock queues a `message` event on every live
/// queue. Returns the new message id.
async fn post_message(s: &MockServer) -> Result<u64, Box<dyn Error>> {
    let other = ZulipClient::new(s.credentials())?;
    let resp = other
        .send_message(&SendMessageRequest {
            to: MessageDestination::Channel {
                channel_id: CANNED_CHANNEL,
                topic: "welcome".to_owned(),
            },
            content: "ping".to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: None,
            idempotency_key: None,
        })
        .await?;
    Ok(resp.id)
}

async fn next_event(rx: &mut Signals) -> Result<ZulipEventEnvelope, Box<dyn Error>> {
    next_matching(rx, |s| match s {
        SyncSignal::Event(e) => Some(e),
        _ => None,
    })
    .await
}

async fn next_media(rx: &mut Signals) -> Result<SyncSignal, Box<dyn Error>> {
    next_matching(rx, |s| match s {
        signal @ SyncSignal::MediaFetched { .. } => Some(signal),
        _ => None,
    })
    .await
}

async fn registered(rx: &mut Signals) -> Result<zapi::RegisterResponse, Box<dyn Error>> {
    next_matching(rx, |s| match s {
        SyncSignal::Registered { response, .. } => Some(*response),
        _ => None,
    })
    .await
}

async fn concurrent_fetches_do_not_restart_the_long_poll(feature_level: u32) -> TestResult {
    let mut config = MockConfig::new(feature_level);
    config.poll_wait = Duration::from_secs(2);
    let (s, sup, mut rx) = start(config).await?;
    let reg = registered(&mut rx).await?;
    assert_eq!(reg.zulip_feature_level, feature_level);
    next_matching(&mut rx, |s| {
        matches!(s, SyncSignal::ConnectionState(ConnectionState::Connected)).then_some(())
    })
    .await?;
    // Let the first GET /events reach the server and start waiting.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let requests_before = s.request_count();
    let poll_started = Instant::now();

    let conversation = ConversationKey::channel_topic(ChannelId(CANNED_CHANNEL), "welcome");
    sup.send(SyncCommand::Request(AccountRequest::FetchHistory {
        conversation: conversation.clone(),
        query: GetMessagesQuery::newest(vec![NarrowTerm::channel(CANNED_CHANNEL)], 50),
    }))?;
    sup.send(SyncCommand::Request(AccountRequest::FetchChannelTopics {
        channel_id: ChannelId(CANNED_CHANNEL),
        allow_empty_topic_name: feature_level >= 334,
    }))?;

    let mut history = None;
    let mut topics = None;
    while history.is_none() || topics.is_none() {
        next_matching(&mut rx, |signal| {
            match signal {
                SyncSignal::Response(AccountResponse::HistoryLoaded {
                    conversation: c,
                    before_id: None,
                    messages,
                    ..
                }) => history = Some((c, messages)),
                SyncSignal::Response(AccountResponse::TopicsLoaded {
                    channel_id,
                    topics: t,
                }) => {
                    topics = Some((channel_id, t));
                }
                SyncSignal::Event(e) => panic!("long-poll answered early with {e:?}"),
                SyncSignal::Error(e) => panic!("fetch failed: {e}"),
                _ => {}
            }
            Some(())
        })
        .await?;
    }
    let elapsed = poll_started.elapsed();
    assert!(
        elapsed < Duration::from_millis(1500),
        "fetches took {elapsed:?}, as long as the long-poll"
    );
    let Some((c, messages)) = history else {
        return Err("no history".into());
    };
    assert_eq!(c, conversation);
    let ids: Vec<u64> = messages.iter().map(|m| m.id).collect();
    assert_eq!(ids, [100, 101, 102]);
    let Some((channel_id, topics)) = topics else {
        return Err("no topics".into());
    };
    assert_eq!(channel_id, ChannelId(CANNED_CHANNEL));
    assert_eq!(
        topics,
        vec![TopicSummary {
            name: "welcome".to_owned(),
            max_message_id: MessageId(102)
        }]
    );
    // Only the two fetches reached the server: the waiting GET /events was not re-issued.
    assert_eq!(s.request_count(), requests_before + 2);

    // The original long-poll is still live and delivers the next event.
    let id = post_message(&s).await?;
    let event = next_event(&mut rx).await?;
    assert!(matches!(&event.event, ZulipEvent::Message { message, .. } if message.id == id));
    assert!(poll_started.elapsed() < Duration::from_secs(2));
    // Two fetches plus the send; still no second GET /events.
    assert_eq!(s.request_count(), requests_before + 3);
    assert_eq!(s.live_queues(), vec![reg.queue_id.clone()]);

    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    assert!(s.live_queues().is_empty(), "shutdown deletes the queue");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn fetches_run_beside_the_long_poll_at_13_5() -> TestResult {
    concurrent_fetches_do_not_restart_the_long_poll(FEATURE_LEVEL_13_5).await
}

#[tokio::test]
async fn fetches_run_beside_the_long_poll_at_9_0() -> TestResult {
    concurrent_fetches_do_not_restart_the_long_poll(FEATURE_LEVEL_9_0).await
}

#[tokio::test]
async fn expired_queue_re_registers_and_keeps_receiving() -> TestResult {
    let (s, sup, mut rx) = start(MockConfig::new(FEATURE_LEVEL_13_5)).await?;
    s.push_fault(Fault::BadEventQueueId);
    let first = registered(&mut rx).await?;
    next_matching(&mut rx, |s| {
        matches!(s, SyncSignal::QueueExpired).then_some(())
    })
    .await?;
    let second = registered(&mut rx).await?;
    assert_ne!(first.queue_id, second.queue_id);
    let id = post_message(&s).await?;
    let event = next_event(&mut rx).await?;
    assert!(matches!(&event.event, ZulipEvent::Message { message, .. } if message.id == id));
    assert!(s.live_queues().contains(&second.queue_id));

    // A queue the server garbage-collects while the long-poll waits behaves the same way.
    assert!(s.expire_queue(&second.queue_id));
    next_matching(&mut rx, |s| {
        matches!(s, SyncSignal::QueueExpired).then_some(())
    })
    .await?;
    let third = registered(&mut rx).await?;
    assert_ne!(third.queue_id, second.queue_id);
    let id = post_message(&s).await?;
    let event = next_event(&mut rx).await?;
    assert!(matches!(&event.event, ZulipEvent::Message { message, .. } if message.id == id));
    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn servers_below_9_0_stop_the_supervisor() -> TestResult {
    let (s, sup, mut rx) = start(MockConfig::new(FEATURE_LEVEL_8_0)).await?;
    let err = next_matching(&mut rx, |s| match s {
        SyncSignal::Error(e) => Some(e),
        SyncSignal::Registered { .. } => panic!("registered with an 8.0 server"),
        _ => None,
    })
    .await?;
    assert!(err.contains("237"), "{err}");
    let state = next_matching(&mut rx, |s| match s {
        SyncSignal::ConnectionState(state) => Some(state),
        _ => None,
    })
    .await?;
    assert_eq!(state, ConnectionState::Offline);
    // The task ends and drops its sender, closing the channel.
    let rest = tokio::time::timeout(WAIT, rx.recv()).await?;
    assert!(rest.is_none(), "unexpected signal {rest:?}");
    assert!(sup.is_finished());
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn media_fetch_returns_bytes_and_redacts_failures() -> TestResult {
    let (s, sup, mut rx) = start(MockConfig::new(FEATURE_LEVEL_13_5)).await?;
    let image = b"\x89PNG\r\n\x1a\nfixture-pixels".to_vec();
    s.add_upload("2/ab/cat.png", image.clone());
    registered(&mut rx).await?;

    sup.send(SyncCommand::FetchMedia {
        url: "/user_uploads/2/ab/cat.png".to_owned(),
    })?;
    let signal = next_media(&mut rx).await?;
    let shown = format!("{signal:?}");
    let SyncSignal::MediaFetched { url, result } = signal else {
        return Err("not a media signal".into());
    };
    assert_eq!(url, "/user_uploads/2/ab/cat.png");
    assert_eq!(result.as_deref(), Ok(image.as_slice()));
    assert!(!shown.contains("cat.png"), "{shown}");
    assert!(!shown.contains("fixture-pixels"), "{shown}");
    assert!(!shown.contains("137, 80, 78, 71"), "{shown}");
    assert!(shown.contains(&image.len().to_string()), "{shown}");

    sup.send(SyncCommand::FetchMedia {
        url: "/user_uploads/2/ab/secret-dog.png?token=abc123".to_owned(),
    })?;
    let signal = next_media(&mut rx).await?;
    let shown = format!("{signal:?}");
    let SyncSignal::MediaFetched { result, .. } = signal else {
        return Err("not a media signal".into());
    };
    let err = result.err().ok_or("a missing file was served")?;
    assert_eq!(err.kind, MediaFetchErrorKind::Permanent);
    assert!(err.message.contains("404"), "{err:?}");
    for leak in ["secret-dog", "abc123", "user_uploads", "127.0.0.1"] {
        assert!(!err.message.contains(leak), "{err:?}");
        assert!(!shown.contains(leak), "{shown}");
    }

    // Credentials are never sent elsewhere; the error does not echo the foreign URL.
    sup.send(SyncCommand::FetchMedia {
        url: "https://evil.test/user_uploads/1/x.png".to_owned(),
    })?;
    let signal = next_media(&mut rx).await?;
    let SyncSignal::MediaFetched { result, .. } = signal else {
        return Err("not a media signal".into());
    };
    let refused = MediaFetchError {
        kind: MediaFetchErrorKind::Permanent,
        message: "invalid URL".to_owned(),
    };
    assert_eq!(result, Err(refused));

    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn public_media_fetch_sends_no_credentials() -> TestResult {
    let (s, sup, mut rx) = start(MockConfig::new(FEATURE_LEVEL_13_5)).await?;
    let image = b"\x89PNG\r\n\x1a\nemoji-pixels".to_vec();
    s.add_public_emoji("party.png", image.clone());
    s.add_public_emoji_redirect(
        "moved.png",
        s.url().join("public_emoji/party.png")?.as_str(),
    );
    s.add_public_emoji(
        "huge.png",
        vec![0; zapi::MAX_PUBLIC_MEDIA_RESPONSE_BYTES + 1],
    );
    registered(&mut rx).await?;

    for (name, want) in [
        ("party.png", Ok(image)),
        (
            "moved.png",
            Err(("HTTP 302 redirect refused", MediaFetchErrorKind::Transient)),
        ),
        (
            "huge.png",
            Err(("response too large", MediaFetchErrorKind::Permanent)),
        ),
    ] {
        let sent = s.url().join(&format!("public_emoji/{name}"))?.to_string();
        sup.send(SyncCommand::FetchPublicMedia { url: sent.clone() })?;
        let signal = next_media(&mut rx).await?;
        let shown = format!("{signal:?}");
        assert!(
            !shown.contains(name) && !shown.contains("127.0.0.1"),
            "{shown}"
        );
        let SyncSignal::MediaFetched { url, result } = signal else {
            return Err("not a media signal".into());
        };
        assert_eq!(url, sent);
        match (result, want) {
            (Ok(got), Ok(want)) => assert_eq!(got, want),
            (Err(got), Err(want)) => {
                assert_eq!((got.message.as_str(), got.kind), want, "{name}");
            }
            (got, _) => return Err(format!("{name}: {:?}", got.map(|b| b.len())).into()),
        }
    }
    let seen = s.public_emoji_requests();
    let paths: Vec<&str> = seen.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/public_emoji/party.png",
            "/public_emoji/moved.png",
            "/public_emoji/huge.png"
        ],
        "the redirect target was not requested"
    );
    assert!(seen.iter().all(|r| !r.had_authorization), "{seen:?}");

    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    s.shutdown().await;
    Ok(())
}

#[test]
fn media_signal_debug_hides_bytes_and_url() {
    let signal = SyncSignal::MediaFetched {
        url: "/user_uploads/9/zz/private-scan.png".to_owned(),
        result: Ok(vec![0xde, 0xad, 0xbe, 0xef, 0x42]),
    };
    let shown = format!("{signal:?}");
    assert!(!shown.contains("private-scan"), "{shown}");
    assert!(!shown.contains("222"), "{shown}");
    assert!(!shown.contains("[222, 173"), "{shown}");
    assert!(shown.contains("Ok(5)"), "{shown}");
    let command = SyncCommand::FetchMedia {
        url: "/user_uploads/9/zz/private-scan.png".to_owned(),
    };
    assert!(!format!("{command:?}").contains("private-scan"));
    let command = SyncCommand::FetchPublicMedia {
        url: "https://cdn.zune.test/private-scan.png".to_owned(),
    };
    assert_eq!(format!("{command:?}"), "FetchPublicMedia { .. }");
}

#[tokio::test]
async fn shutdown_does_not_wait_for_a_hung_fetch() -> TestResult {
    let (s, sup, mut rx) = start(MockConfig::new(FEATURE_LEVEL_13_5)).await?;
    registered(&mut rx).await?;
    s.push_fault_for("/api/v1/messages", Fault::Delay(Duration::from_secs(30)));
    sup.send(SyncCommand::Request(AccountRequest::FetchHistory {
        conversation: ConversationKey::channel_topic(ChannelId(CANNED_CHANNEL), "welcome"),
        query: GetMessagesQuery::newest(vec![], 10),
    }))?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    tokio::time::timeout(WAIT, sup.shutdown()).await?;
    assert!(started.elapsed() < Duration::from_secs(5));
    s.shutdown().await;
    Ok(())
}
