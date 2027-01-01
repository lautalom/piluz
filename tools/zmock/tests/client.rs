//! End-to-end tests: `zapi::ZulipClient` against `MockServer`.

use std::error::Error;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zapi::{
    Anchor, ApiError, Credentials, FlagOp, GetMessagesQuery, MessageDestination, NarrowTerm,
    PresenceStatusParam, RegisterRequest, SecretString, SendMessageRequest, UpdatePresenceRequest,
    UpdatePresenceResponse, UserPresenceDto, ZulipClient, ZulipEvent,
};
use zmock::{
    FEATURE_LEVEL_8_0, FEATURE_LEVEL_9_0, FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer,
    RegisterOverrides, channel_message, direct_message,
};

type TestResult = Result<(), Box<dyn Error>>;

const POLL: Duration = Duration::from_secs(5);

async fn server(feature_level: u32) -> Result<MockServer, Box<dyn Error>> {
    Ok(MockServer::spawn(MockConfig::new(feature_level)).await?)
}

fn client(server: &MockServer) -> Result<ZulipClient, ApiError> {
    ZulipClient::new(server.credentials())
}

fn wrong_key_client(server: &MockServer) -> Result<ZulipClient, ApiError> {
    let good = server.credentials();
    ZulipClient::new(Credentials {
        realm_url: good.realm_url,
        username: good.username,
        api_key: SecretString::new("not-the-key"),
    })
}

async fn register_queue(c: &ZulipClient) -> Result<(String, i64), ApiError> {
    let reg = c.register(&RegisterRequest::default()).await?;
    Ok((reg.queue_id, reg.last_event_id))
}

#[tokio::test]
async fn server_settings_and_register_at_current_level() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let anon = ZulipClient::anonymous(s.url())?;
    let settings = anon.server_settings().await?;
    assert_eq!(settings.zulip_feature_level, 517);
    assert_eq!(settings.zulip_version, "13.5");
    assert_eq!(settings.realm_url, s.url());
    let reg = client(&s)?.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.zulip_feature_level, 517);
    assert!(!reg.queue_id.is_empty());
    assert_eq!(reg.last_event_id, -1);
    assert_eq!(reg.event_queue_longpoll_timeout_secs, 90);
    assert!(reg.unread_msgs.is_some_and(|u| u.count == 1));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn server_settings_and_register_at_the_9_0_floor() -> TestResult {
    let s = server(FEATURE_LEVEL_9_0).await?;
    let settings = ZulipClient::anonymous(s.url())?.server_settings().await?;
    assert_eq!(settings.zulip_feature_level, 277);
    assert_eq!(settings.zulip_version, "9.0");
    let reg = client(&s)?.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.zulip_feature_level, 277);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn register_rejects_8_0() -> TestResult {
    let s = server(FEATURE_LEVEL_8_0).await?;
    let settings = ZulipClient::anonymous(s.url())?.server_settings().await?;
    assert_eq!(settings.zulip_feature_level, 237);
    let err = client(&s)?
        .register(&RegisterRequest::default())
        .await
        .err();
    assert!(
        matches!(
            err,
            Some(ApiError::UnsupportedFeatureLevel {
                found: 237,
                minimum: 277
            })
        ),
        "got {err:?}"
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn fetch_api_key_returns_a_secret() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let anon = ZulipClient::anonymous(s.url())?;
    let (user, password) = s.login();
    let resp = anon.fetch_api_key(&user, &password).await?;
    assert_eq!(
        resp.api_key.expose_secret(),
        s.credentials().api_key.expose_secret()
    );
    assert_eq!(format!("{:?}", resp.api_key), "[REDACTED]");
    assert_eq!(resp.user_id, Some(10));

    let bad = anon
        .fetch_api_key(&user, &SecretString::new("wrong"))
        .await
        .err();
    assert!(matches!(bad, Some(ApiError::Unauthorized)), "got {bad:?}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn wrong_api_key_is_unauthorized_on_every_authenticated_endpoint() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = wrong_key_client(&s)?;
    let register = c.register(&RegisterRequest::default()).await.err();
    assert!(matches!(register, Some(ApiError::Unauthorized)));
    let events = c.get_events("q", -1, POLL).await.err();
    assert!(matches!(events, Some(ApiError::Unauthorized)));
    let msgs = c
        .get_messages(&GetMessagesQuery::newest(vec![], 5))
        .await
        .err();
    assert!(matches!(msgs, Some(ApiError::Unauthorized)));
    let anon = ZulipClient::anonymous(s.url())?;
    let no_creds = anon.register(&RegisterRequest::default()).await.err();
    assert!(matches!(no_creds, Some(ApiError::Unauthorized)));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn expired_queue_returns_bad_event_queue_id() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    assert!(s.expire_queue(&queue));
    let err = c.get_events(&queue, last, POLL).await.err();
    assert!(
        matches!(&err, Some(ApiError::BadEventQueueId { queue_id }) if *queue_id == queue),
        "got {err:?}"
    );
    let unknown = c.get_events("never-registered", -1, POLL).await.err();
    assert!(matches!(
        unknown,
        Some(ApiError::BadEventQueueId { ref queue_id }) if queue_id == "never-registered"
    ));
    assert!(!s.expire_queue("never-registered"));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn queue_expiry_wakes_a_waiting_long_poll() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let waiter = tokio::spawn({
        let c = c.clone();
        let queue = queue.clone();
        async move { c.get_events(&queue, last, POLL).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.expire_queue(&queue);
    let result = waiter.await?;
    assert!(matches!(result, Err(ApiError::BadEventQueueId { .. })));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn queued_events_replay_in_order_and_are_acknowledged() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let ids = s.enqueue_events(
        &queue,
        vec![
            json!({"type": "heartbeat"}),
            json!({"type": "message",
                   "message": channel_message(500, 5, "general", "welcome", "hi"),
                   "flags": []}),
            json!({"type": "update_message_flags", "op": "add", "flag": "read",
                   "messages": [102], "all": false}),
        ],
    )?;
    assert_eq!(ids, vec![0, 1, 2]);

    let first = c.get_events(&queue, last, POLL).await?;
    let got: Vec<i64> = first.events.iter().map(|e| e.id).collect();
    assert_eq!(got, vec![0, 1, 2]);
    assert!(matches!(first.events[0].event, ZulipEvent::Heartbeat));
    assert!(matches!(first.events[1].event, ZulipEvent::Message { .. }));
    assert!(matches!(
        &first.events[2].event,
        ZulipEvent::UpdateMessageFlags { op: FlagOp::Add, messages, .. } if messages == &[102]
    ));

    // Re-asking with an older cursor replays the unacknowledged tail.
    let again = c.get_events(&queue, 0, POLL).await?;
    assert_eq!(
        again.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![1, 2]
    );

    // Acknowledging everything leaves nothing; the long poll then times out empty.
    let started = Instant::now();
    let empty = c.get_events(&queue, 2, Duration::from_secs(10)).await?;
    assert!(empty.events.is_empty());
    assert!(started.elapsed() >= Duration::from_millis(1500));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn long_poll_returns_as_soon_as_an_event_arrives() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let waiter = tokio::spawn({
        let c = c.clone();
        let queue = queue.clone();
        async move { c.get_events(&queue, last, POLL).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    s.enqueue_events(&queue, vec![json!({"type": "heartbeat"})])?;
    let resp = waiter.await??;
    assert_eq!(resp.events.len(), 1);
    assert!(started.elapsed() < Duration::from_secs(1));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn out_of_order_fault_reverses_one_response() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.enqueue_events(
        &queue,
        vec![
            json!({"type": "heartbeat"}),
            json!({"type": "heartbeat"}),
            json!({"type": "heartbeat"}),
        ],
    )?;
    s.push_fault(Fault::OutOfOrderEvents);
    let shuffled = c.get_events(&queue, last, POLL).await?;
    assert_eq!(
        shuffled.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![2, 1, 0]
    );
    let normal = c.get_events(&queue, last, POLL).await?;
    assert_eq!(
        normal.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn out_of_order_fault_waits_for_a_non_empty_response() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.push_fault(Fault::OutOfOrderEvents);
    // An empty poll must not consume the fault.
    let empty = c.get_events(&queue, last, Duration::from_secs(10)).await?;
    assert!(empty.events.is_empty());
    s.enqueue_events(
        &queue,
        vec![json!({"type": "heartbeat"}), json!({"type": "heartbeat"})],
    )?;
    let shuffled = c.get_events(&queue, last, POLL).await?;
    assert_eq!(
        shuffled.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![1, 0]
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bad_event_queue_id_fault_hits_only_the_events_endpoint() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.push_fault(Fault::BadEventQueueId);
    // Another endpoint is not affected and does not consume the fault.
    c.get_messages(&GetMessagesQuery::newest(vec![], 1)).await?;
    let (queue, last) = register_queue(&c).await?;
    let err = c.get_events(&queue, last, POLL).await.err();
    assert!(
        matches!(&err, Some(ApiError::BadEventQueueId { queue_id }) if *queue_id == queue),
        "got {err:?}"
    );
    // One-shot: the queue itself is still live.
    let ok = c.get_events(&queue, last, Duration::from_secs(10)).await?;
    assert!(ok.events.is_empty());
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delete_queue_invalidates_it() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.delete_queue(&queue).await?;
    assert!(s.live_queues().is_empty());
    let err = c.get_events(&queue, last, POLL).await.err();
    assert!(matches!(err, Some(ApiError::BadEventQueueId { .. })));
    let again = c.delete_queue(&queue).await.err();
    assert!(matches!(again, Some(ApiError::BadEventQueueId { .. })));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn get_messages_honours_anchor_counts_and_narrow() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;

    let newest = c.get_messages(&GetMessagesQuery::newest(vec![], 2)).await?;
    let ids: Vec<u64> = newest.messages.iter().map(|m| m.id).collect();
    assert_eq!(ids, vec![102, 103]);
    assert!(newest.found_newest);
    assert!(!newest.found_oldest);

    let mut around = GetMessagesQuery::newest(vec![], 1);
    around.anchor = Anchor::Message(101);
    around.num_after = 1;
    let resp = c.get_messages(&around).await?;
    let ids: Vec<u64> = resp.messages.iter().map(|m| m.id).collect();
    assert_eq!(ids, vec![100, 101, 102]);
    assert!(resp.found_anchor);

    let mut oldest = GetMessagesQuery::newest(vec![], 0);
    oldest.anchor = Anchor::Oldest;
    oldest.num_after = 10;
    let resp = c.get_messages(&oldest).await?;
    assert_eq!(resp.messages.len(), 4);
    assert!(resp.found_oldest && resp.found_newest);

    let mut first_unread = GetMessagesQuery::newest(vec![], 0);
    first_unread.anchor = Anchor::FirstUnread;
    first_unread.num_after = 5;
    let resp = c.get_messages(&first_unread).await?;
    assert_eq!(resp.messages.first().map(|m| m.id), Some(102));

    let channel = c
        .get_messages(&GetMessagesQuery::newest(
            vec![NarrowTerm::channel(5), NarrowTerm::topic("welcome")],
            10,
        ))
        .await?;
    assert_eq!(channel.messages.len(), 3);
    assert!(channel.messages.iter().all(|m| m.is_channel_message()));

    let other_topic = c
        .get_messages(&GetMessagesQuery::newest(
            vec![NarrowTerm::channel(5), NarrowTerm::topic("elsewhere")],
            10,
        ))
        .await?;
    assert!(other_topic.messages.is_empty());
    assert!(other_topic.found_oldest && other_topic.found_newest);

    let dm = c
        .get_messages(&GetMessagesQuery::newest(vec![NarrowTerm::dm(&[11])], 10))
        .await?;
    assert_eq!(
        dm.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![103]
    );

    let mut negated = NarrowTerm::is("dm");
    negated.negated = true;
    let channels_only = c
        .get_messages(&GetMessagesQuery::newest(vec![negated], 10))
        .await?;
    assert_eq!(channels_only.messages.len(), 3);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn send_message_appears_in_history_and_in_the_queue() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let sent = c
        .send_message(&SendMessageRequest {
            to: MessageDestination::Channel {
                channel_id: 5,
                topic: "welcome".to_owned(),
            },
            content: "from the test".to_owned(),
            queue_id: Some(queue.clone()),
            local_id: Some("local-1".to_owned()),
            read_by_sender: None,
            idempotency_key: None,
        })
        .await?;
    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![NarrowTerm::channel(5)], 1))
        .await?;
    assert_eq!(history.messages.len(), 1);
    assert_eq!(history.messages[0].id, sent.id);
    assert_eq!(history.messages[0].content, "<p>from the test</p>");

    let events = c.get_events(&queue, last, POLL).await?;
    assert_eq!(events.events.len(), 1);
    assert!(matches!(
        &events.events[0].event,
        ZulipEvent::Message { message, local_message_id, .. }
            if message.id == sent.id && local_message_id.as_deref() == Some("local-1")
    ));

    let dm = c
        .send_message(&SendMessageRequest {
            to: MessageDestination::Direct { user_ids: vec![11] },
            content: "psst".to_owned(),
            queue_id: None,
            local_id: None,
            read_by_sender: None,
            idempotency_key: None,
        })
        .await?;
    assert!(dm.id > sent.id);
    let dms = c
        .get_messages(&GetMessagesQuery::newest(vec![NarrowTerm::dm(&[11])], 10))
        .await?;
    assert_eq!(dms.messages.len(), 2);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn message_flags_update_history_and_emit_events() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.update_message_flags(&[102], FlagOp::Add, "read").await?;
    let resp = c
        .get_messages(&GetMessagesQuery::newest(
            vec![NarrowTerm::is("unread")],
            10,
        ))
        .await?;
    assert!(resp.messages.is_empty());
    let events = c.get_events(&queue, last, POLL).await?;
    assert!(matches!(
        &events.events[0].event,
        ZulipEvent::UpdateMessageFlags { op: FlagOp::Add, flag, messages, .. }
            if flag == "read" && messages == &[102]
    ));
    c.update_message_flags(&[102], FlagOp::Remove, "read")
        .await?;
    let unread = c
        .get_messages(&GetMessagesQuery::newest(
            vec![NarrowTerm::is("unread")],
            10,
        ))
        .await?;
    assert_eq!(unread.messages.len(), 1);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn authorized_downloads_need_valid_credentials() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    s.add_upload("2/ab/cat.png", b"\x89PNG-bytes".to_vec());
    let c = client(&s)?;
    let bytes = c
        .fetch_authorized_bytes("/user_uploads/2/ab/cat.png")
        .await?;
    assert_eq!(bytes, b"\x89PNG-bytes");

    let bad = wrong_key_client(&s)?
        .fetch_authorized_bytes("/user_uploads/2/ab/cat.png")
        .await
        .err();
    assert!(matches!(bad, Some(ApiError::Unauthorized)), "got {bad:?}");

    let anon = ZulipClient::anonymous(s.url())?;
    let none = anon
        .fetch_authorized_bytes("/user_uploads/2/ab/cat.png")
        .await
        .err();
    assert!(matches!(none, Some(ApiError::Unauthorized)));

    let missing = c
        .fetch_authorized_bytes("/user_uploads/2/ab/dog.png")
        .await
        .err();
    assert!(
        matches!(missing, Some(ApiError::Http { status: 404, .. })),
        "got {missing:?}"
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn drop_connection_is_a_transport_error() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = ZulipClient::anonymous(s.url())?;
    s.push_fault(Fault::DropConnection);
    let err = c.server_settings().await.err();
    assert!(matches!(err, Some(ApiError::Transport(_))), "got {err:?}");
    // The fault is one-shot.
    assert_eq!(c.server_settings().await?.zulip_feature_level, 517);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn status_fault_maps_to_http_error() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.push_fault(Fault::Status(500));
    let err = c.register(&RegisterRequest::default()).await.err();
    assert!(
        matches!(
            &err,
            Some(ApiError::Http { status: 500, code: Some(code), .. }) if code == "MOCK_FAULT"
        ),
        "got {err:?}"
    );
    s.push_fault(Fault::Status(503));
    let err = c.register(&RegisterRequest::default()).await.err();
    assert!(matches!(err, Some(ApiError::Http { status: 503, .. })));
    s.push_fault(Fault::Status(401));
    let err = c.register(&RegisterRequest::default()).await.err();
    assert!(matches!(err, Some(ApiError::Unauthorized)));
    c.register(&RegisterRequest::default()).await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn rate_limit_fault_carries_retry_after() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.push_fault(Fault::RateLimit {
        retry_after_secs: 7,
    });
    let err = c.register(&RegisterRequest::default()).await.err();
    assert!(
        matches!(
            err,
            Some(ApiError::RateLimited {
                retry_after_secs: Some(7)
            })
        ),
        "got {err:?}"
    );
    c.register(&RegisterRequest::default()).await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_fault_for_a_message_search_passes_over_other_message_requests() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.push_fault_for_message_search(Fault::Status(400));
    let history = vec![NarrowTerm::channel(5), NarrowTerm::topic("welcome")];
    c.get_messages(&GetMessagesQuery::newest(history, 5))
        .await?;
    assert_eq!(s.pending_faults(), 1);
    let search = || GetMessagesQuery::newest(vec![NarrowTerm::search("welcome")], 5);
    let refused = c.get_messages(&search()).await.err();
    assert!(
        matches!(refused, Some(ApiError::Http { status: 400, .. })),
        "got {refused:?}"
    );
    c.get_messages(&search()).await?;
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delay_fault_postpones_the_response() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = ZulipClient::anonymous(s.url())?;
    s.push_fault(Fault::Delay(Duration::from_millis(300)));
    let started = Instant::now();
    c.server_settings().await?;
    assert!(started.elapsed() >= Duration::from_millis(290));

    // A client timeout shorter than the delay surfaces as a transport error.
    let creds = client(&s)?;
    s.push_fault(Fault::Delay(Duration::from_secs(2)));
    let err = creds
        .get_events("q", -1, Duration::from_millis(200))
        .await
        .err();
    assert!(matches!(err, Some(ApiError::Transport(_))), "got {err:?}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_delay_holds_a_request_until_the_test_ends_it() -> TestResult {
    const LONGER_THAN_THE_TEST_WAITS: Duration = Duration::from_secs(3600);
    let s = server(FEATURE_LEVEL_13_5).await?;
    let held = ZulipClient::anonymous(s.url())?;
    s.push_fault(Fault::Delay(LONGER_THAN_THE_TEST_WAITS));
    let request = tokio::spawn(async move { held.server_settings().await });
    while s.pending_faults() > 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(!request.is_finished());
    s.end_running_delays();
    tokio::time::timeout(Duration::from_secs(30), request).await???;

    let later = ZulipClient::anonymous(s.url())?;
    s.push_fault(Fault::Delay(Duration::from_millis(300)));
    let started = Instant::now();
    later.server_settings().await?;
    assert!(started.elapsed() >= Duration::from_millis(290));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn faults_apply_in_order_and_can_target_a_path() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.push_fault_for("/api/v1/messages", Fault::Status(502));
    // Other paths are untouched.
    c.register(&RegisterRequest::default()).await?;
    let err = c
        .get_messages(&GetMessagesQuery::newest(vec![], 1))
        .await
        .err();
    assert!(matches!(err, Some(ApiError::Http { status: 502, .. })));

    s.push_fault(Fault::Status(500));
    s.push_fault(Fault::RateLimit {
        retry_after_secs: 1,
    });
    let first = c.register(&RegisterRequest::default()).await.err();
    let second = c.register(&RegisterRequest::default()).await.err();
    assert!(matches!(first, Some(ApiError::Http { status: 500, .. })));
    assert!(matches!(second, Some(ApiError::RateLimited { .. })));

    s.push_fault(Fault::Status(500));
    s.clear_faults();
    c.register(&RegisterRequest::default()).await?;
    assert_eq!(s.request_count(), 5);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn fixtures_directory_drives_replay() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    std::fs::write(
        root.join("server_settings.json"),
        json!({"result": "success", "msg": "", "zulip_feature_level": 1,
               "zulip_version": "0", "realm_url": "http://ignored.test",
               "realm_name": "Fixture Org", "email_auth_enabled": true,
               "require_email_format_usernames": false,
               "external_authentication_methods": []})
        .to_string(),
    )?;
    std::fs::write(
        root.join("register.json"),
        json!({"result": "success", "msg": "", "queue_id": "recorded", "last_event_id": 41,
               "zulip_feature_level": 1, "realm_name": "Fixture Org"})
        .to_string(),
    )?;
    std::fs::write(
        root.join("messages.json"),
        json!({"messages": [channel_message(7, 9, "ops", "deploys", "recorded one")]}).to_string(),
    )?;
    std::fs::write(
        root.join("messages_channel.json"),
        json!([channel_message(8, 9, "ops", "deploys", "recorded two")]).to_string(),
    )?;
    std::fs::write(
        root.join("events.json"),
        json!({"events": [{"id": 99, "type": "heartbeat"}]}).to_string(),
    )?;
    std::fs::create_dir_all(root.join("uploads/3/xy"))?;
    std::fs::write(root.join("uploads/3/xy/notes.txt"), b"recorded upload")?;

    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.fixtures = zmock::Fixtures::load_dir(root)?;
    zmock::check(&config)?;
    let s = MockServer::spawn(config).await?;
    let c = client(&s)?;

    let settings = ZulipClient::anonymous(s.url())?.server_settings().await?;
    assert_eq!(settings.realm_name, "Fixture Org");
    assert_eq!(
        settings.zulip_feature_level, 517,
        "config overrides the fixture"
    );

    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.last_event_id, 41);
    assert_ne!(reg.queue_id, "recorded");
    let events = c.get_events(&reg.queue_id, reg.last_event_id, POLL).await?;
    assert_eq!(events.events.len(), 1);
    assert_eq!(events.events[0].id, 42);

    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![NarrowTerm::channel(9)], 10))
        .await?;
    assert_eq!(
        history.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![7, 8]
    );

    let bytes = c
        .fetch_authorized_bytes("/user_uploads/3/xy/notes.txt")
        .await?;
    assert_eq!(bytes, b"recorded upload");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn invalid_fixtures_report_the_file_without_its_content() -> TestResult {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("messages.json"), "{\"secret\": oops")?;
    let err = zmock::Fixtures::load_dir(dir.path())
        .err()
        .map(|e| e.to_string());
    let text = err.unwrap_or_default();
    assert!(text.contains("messages.json"));
    assert!(!text.contains("secret"));
    Ok(())
}

#[tokio::test]
async fn check_flags_a_fixture_that_does_not_match_zapi_types() -> TestResult {
    let mut config = MockConfig::default();
    config.fixtures.register = Some(json!({"queue_id": "q"}));
    let err = zmock::check(&config).err();
    assert!(matches!(err, Some(zmock::MockError::Schema(_))));
    Ok(())
}

#[tokio::test]
async fn shutdown_refuses_new_connections() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let addr = s.addr();
    ZulipClient::anonymous(s.url())?.server_settings().await?;
    s.shutdown().await;
    let refused = tokio::net::TcpStream::connect(addr).await.err();
    let kind = refused.map(|e| e.kind());
    assert_eq!(kind, Some(std::io::ErrorKind::ConnectionRefused));
    Ok(())
}

#[tokio::test]
async fn keep_alive_connections_serve_many_requests() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    for _ in 0..20 {
        c.get_messages(&GetMessagesQuery::newest(vec![], 1)).await?;
    }
    assert_eq!(s.request_count(), 20);
    s.shutdown().await;
    Ok(())
}

#[test]
fn responses_are_plain_json_values() {
    let v: Value = channel_message(1, 2, "c", "t", "<b>&");
    assert_eq!(v["content"], "<p>&lt;b&gt;&amp;</p>");
}

#[tokio::test]
async fn channel_topics_are_distinct_and_newest_first() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    for (id, topic) in [
        (200, "deploys"),
        (201, "standup"),
        (202, "Deploys"),
        (203, ""),
        (204, "standup"),
    ] {
        s.add_message(channel_message(id, 9, "ops", topic, "x"));
    }
    s.add_message(channel_message(205, 8, "other", "elsewhere", "x"));
    let c = client(&s)?;
    let topics = |resp: zapi::ChannelTopicsResponse| -> Vec<(String, u64)> {
        resp.topics
            .into_iter()
            .map(|t| (t.name, t.max_id))
            .collect()
    };
    assert_eq!(
        topics(c.get_channel_topics(9, true).await?),
        vec![
            ("standup".to_owned(), 204),
            (String::new(), 203),
            ("deploys".to_owned(), 202),
        ]
    );
    // Without allow_empty_topic_name the empty Topic uses the display name.
    assert_eq!(
        topics(c.get_channel_topics(9, false).await?),
        vec![
            ("standup".to_owned(), 204),
            ("general chat".to_owned(), 203),
            ("deploys".to_owned(), 202),
        ]
    );
    assert!(c.get_channel_topics(77, true).await?.topics.is_empty());

    let err = wrong_key_client(&s)?
        .get_channel_topics(9, true)
        .await
        .err();
    assert!(matches!(err, Some(ApiError::Unauthorized)), "got {err:?}");
    let anon = ZulipClient::anonymous(s.url())?;
    let err = anon.get_channel_topics(9, true).await.err();
    assert!(matches!(err, Some(ApiError::Unauthorized)), "got {err:?}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn channel_topics_from_recorded_fixtures() -> TestResult {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/zulip-13.5");
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.fixtures = zmock::Fixtures::load_dir(&root)?;
    let s = MockServer::spawn(config).await?;
    let resp = client(&s)?.get_channel_topics(4, true).await?;
    assert_eq!(
        resp.topics,
        vec![zapi::ChannelTopicDto {
            name: "rich-content".to_owned(),
            max_id: 25
        }]
    );
    s.shutdown().await;
    Ok(())
}

/// Reads one HTTP request head from `stream`.
async fn read_head(stream: &mut tokio::net::TcpStream) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(head)
}

#[tokio::test]
async fn authorized_downloads_do_not_follow_redirects() -> TestResult {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let thief = TcpListener::bind("127.0.0.1:0").await?;
    let thief_addr = thief.local_addr()?;
    let stolen = Arc::new(AtomicUsize::new(0));
    let stolen_in = stolen.clone();
    let thief_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = thief.accept().await {
            stolen_in.fetch_add(1, Ordering::SeqCst);
            let _ = read_head(&mut stream).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await;
        }
    });

    let realm = TcpListener::bind("127.0.0.1:0").await?;
    let realm_addr = realm.local_addr()?;
    let realm_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = realm.accept().await {
            let _ = read_head(&mut stream).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nlocation: http://{thief_addr}/steal?token=signed-secret\r\n\
                 content-length: 0\r\nconnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let c = ZulipClient::new(Credentials {
        realm_url: format!("http://{realm_addr}/").parse()?,
        username: "tester@zune.test".to_owned(),
        api_key: SecretString::new("redirect-test-key"),
    })?;
    let err = c
        .fetch_authorized_bytes("/user_uploads/1/ab/cat.png")
        .await
        .err();
    assert!(
        matches!(err, Some(ApiError::Redirect { status: 302 })),
        "got {err:?}"
    );
    let text = err.map(|e| e.to_string()).unwrap_or_default();
    assert!(!text.contains("signed-secret"), "{text}");
    assert!(!text.contains(&thief_addr.port().to_string()), "{text}");
    // Give a wrongly followed redirect time to land.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(stolen.load(Ordering::SeqCst), 0);
    thief_task.abort();
    realm_task.abort();
    Ok(())
}

fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Sends one raw request with the mock Account's Basic auth and returns the status and the
/// body parsed as JSON. Used where `zapi` types drop fields the test needs to see.
async fn raw_request(
    s: &MockServer,
    method: &str,
    target: &str,
    form: &str,
) -> Result<(u16, Value), Box<dyn Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let creds = s.credentials();
    let auth = base64(format!("{}:{}", creds.username, creds.api_key.expose_secret()).as_bytes());
    let mut stream = tokio::net::TcpStream::connect(s.addr()).await?;
    let req = format!(
        "{method} {target} HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {auth}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{form}",
        s.addr(),
        form.len()
    );
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("no status")?;
    Ok((status, serde_json::from_str(body)?))
}

/// The raw JSON events after `last` on `queue`, without waiting.
async fn raw_events(s: &MockServer, queue: &str, last: i64) -> Result<Vec<Value>, Box<dyn Error>> {
    let target = format!("/api/v1/events?queue_id={queue}&last_event_id={last}&dont_block=true");
    let (status, body) = raw_request(s, "GET", &target, "").await?;
    assert_eq!(status, 200, "{body}");
    Ok(body["events"].as_array().cloned().unwrap_or_default())
}

fn event_types(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|e| e["type"].as_str().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn patch_content_edit_updates_history_and_emits_update_message() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.update_message(
        101,
        &zapi::UpdateMessageRequest {
            content: Some("edited <b>text</b>".to_owned()),
            ..Default::default()
        },
    )
    .await?;
    let history = c
        .get_messages(&GetMessagesQuery {
            anchor: Anchor::Message(101),
            num_before: 0,
            num_after: 0,
            ..GetMessagesQuery::newest(vec![], 0)
        })
        .await?;
    let edited = &history.messages[0];
    assert_eq!(edited.content, "<p>edited &lt;b&gt;text&lt;/b&gt;</p>");
    let edit_ts = edited.last_edit_timestamp.ok_or("no last_edit_timestamp")?;

    let events = c.get_events(&queue, last, POLL).await?;
    assert_eq!(events.events.len(), 1);
    assert!(matches!(
        &events.events[0].event,
        ZulipEvent::UpdateMessage { message_id: Some(101), message_ids, rendering_only: false,
            stream_id: Some(5), rendered_content: Some(html), new_stream_id: None, .. }
            if message_ids == &[101] && html == &edited.content
    ));
    let raw = raw_events(&s, &queue, last).await?;
    assert_eq!(raw[0]["edit_timestamp"], json!(edit_ts));
    assert_eq!(raw[0]["flags"], json!(["read"]));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn patch_moves_topics_with_each_propagate_mode() -> TestResult {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    let mut messages: Vec<Value> = (200..=204)
        .map(|id| channel_message(id, 5, "general", "plans", "m"))
        .collect();
    messages.push(channel_message(205, 5, "general", "other", "m"));
    messages.push(channel_message(206, 7, "design", "mockups", "m"));
    messages.push(direct_message(207, 11, &[10, 11], "m"));
    config.fixtures.messages = Some(messages);
    let s = MockServer::spawn(config).await?;
    let c = client(&s)?;
    let (queue, mut last) = register_queue(&c).await?;
    let topic_of = |id: u64| {
        let c = c.clone();
        async move {
            let resp = c
                .get_messages(&GetMessagesQuery {
                    anchor: Anchor::Message(id),
                    num_before: 0,
                    num_after: 0,
                    ..GetMessagesQuery::newest(vec![], 0)
                })
                .await?;
            let m = resp.messages.into_iter().next().ok_or("missing message")?;
            Ok::<_, Box<dyn Error>>((m.stream_id, m.subject, m.display_recipient))
        }
    };
    let next_update = async |last: &mut i64| -> Result<ZulipEvent, Box<dyn Error>> {
        let batch = c.get_events(&queue, *last, POLL).await?;
        assert_eq!(batch.events.len(), 1);
        *last = batch.events[0].id;
        Ok(batch.events[0].event.clone())
    };

    // change_one (the default) moves only the target.
    c.update_message(
        201,
        &zapi::UpdateMessageRequest {
            topic: Some("solo".to_owned()),
            ..Default::default()
        },
    )
    .await?;
    assert!(matches!(
        next_update(&mut last).await?,
        ZulipEvent::UpdateMessage { message_ids, stream_id: Some(5), new_stream_id: None,
            orig_subject: Some(orig), subject: Some(new), rendering_only: false, .. }
            if message_ids == [201] && orig == "plans" && new == "solo"
    ));
    assert_eq!(topic_of(201).await?.1, "solo");
    assert_eq!(topic_of(202).await?.1, "plans");

    // change_later moves the target and later messages in the same Topic.
    c.update_message(
        202,
        &zapi::UpdateMessageRequest {
            topic: Some("later".to_owned()),
            propagate_mode: Some(zapi::PropagateMode::ChangeLater),
            ..Default::default()
        },
    )
    .await?;
    assert!(matches!(
        next_update(&mut last).await?,
        ZulipEvent::UpdateMessage { message_ids, .. } if message_ids == [202, 203, 204]
    ));
    assert_eq!(topic_of(200).await?.1, "plans");

    // change_all with a Channel move takes the whole Topic, earlier messages included.
    c.update_message(
        203,
        &zapi::UpdateMessageRequest {
            stream_id: Some(7),
            propagate_mode: Some(zapi::PropagateMode::ChangeAll),
            ..Default::default()
        },
    )
    .await?;
    assert!(matches!(
        next_update(&mut last).await?,
        ZulipEvent::UpdateMessage { message_ids, stream_id: Some(5), new_stream_id: Some(7),
            orig_subject: Some(orig), subject: Some(new), .. }
            if message_ids == [202, 203, 204] && orig == "later" && new == "later"
    ));
    let (stream, topic, recipient) = topic_of(204).await?;
    assert_eq!((stream, topic.as_str()), (Some(7), "later"));
    assert_eq!(
        recipient,
        zapi::DisplayRecipient::Channel("design".to_owned())
    );
    assert_eq!(topic_of(205).await?.0, Some(5));

    // Direct Messages cannot move, and an empty PATCH is refused.
    let dm_move = c
        .update_message(
            207,
            &zapi::UpdateMessageRequest {
                topic: Some("x".to_owned()),
                ..Default::default()
            },
        )
        .await
        .err();
    assert!(
        matches!(dm_move, Some(ApiError::Http { status: 400, .. })),
        "{dm_move:?}"
    );
    let empty = c
        .update_message(200, &zapi::UpdateMessageRequest::default())
        .await
        .err();
    assert!(
        matches!(empty, Some(ApiError::Http { status: 400, .. })),
        "{empty:?}"
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delete_message_removes_it_and_unknown_ids_are_404() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.delete_message(101).await?;
    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![], 10))
        .await?;
    assert!(history.messages.iter().all(|m| m.id != 101));
    let events = c.get_events(&queue, last, POLL).await?;
    assert!(matches!(
        &events.events[0].event,
        ZulipEvent::DeleteMessage { message_ids, message_type: Some(kind), stream_id: Some(5),
            topic: Some(topic), .. }
            if message_ids == &[101] && kind == "stream" && topic == "welcome"
    ));

    for err in [
        c.delete_message(101).await.err(),
        c.update_message(
            9999,
            &zapi::UpdateMessageRequest {
                content: Some("x".to_owned()),
                ..Default::default()
            },
        )
        .await
        .err(),
    ] {
        assert!(
            matches!(err, Some(ApiError::Http { status: 404, .. })),
            "{err:?}"
        );
    }
    let (status, body) = raw_request(&s, "PATCH", "/api/v1/messages/9999", "content=x").await?;
    assert_eq!(status, 404);
    assert_eq!(body["result"], "error");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn reactions_are_idempotent_per_user() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let thumbs = zapi::ReactionRequest {
        emoji_name: "thumbs_up".to_owned(),
        emoji_code: None,
        reaction_type: None,
    };
    c.add_reaction(100, &thumbs).await?;
    c.add_reaction(100, &thumbs).await?;
    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![], 10))
        .await?;
    let m = history
        .messages
        .iter()
        .find(|m| m.id == 100)
        .ok_or("missing")?;
    assert_eq!(
        m.reactions,
        vec![zapi::ReactionDto {
            emoji_name: "thumbs_up".to_owned(),
            emoji_code: "thumbs_up".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
            user_id: 10,
        }]
    );
    c.remove_reaction(100, &thumbs).await?;
    c.remove_reaction(100, &thumbs).await?;
    let events = c.get_events(&queue, last, POLL).await?;
    let ops: Vec<&str> = events
        .events
        .iter()
        .filter_map(|e| match &e.event {
            ZulipEvent::Reaction {
                op,
                message_id: 100,
                user_id: 10,
                emoji_code,
                reaction_type,
                ..
            } if emoji_code == "thumbs_up" && reaction_type == "unicode_emoji" => Some(op.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ops, ["add", "remove"]);
    let missing = c.add_reaction(9999, &thumbs).await.err();
    assert!(
        matches!(missing, Some(ApiError::Http { status: 404, .. })),
        "{missing:?}"
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn typing_events_name_the_sender_and_recipients() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.set_typing(&zapi::TypingRequest {
        op: zapi::TypingOp::Start,
        to: MessageDestination::Channel {
            channel_id: 5,
            topic: "welcome".to_owned(),
        },
    })
    .await?;
    c.set_typing(&zapi::TypingRequest {
        op: zapi::TypingOp::Stop,
        to: MessageDestination::Direct {
            user_ids: vec![11, 12],
        },
    })
    .await?;
    let raw = raw_events(&s, &queue, last).await?;
    assert_eq!(raw.len(), 2);
    assert_eq!(raw[0]["op"], "start");
    assert_eq!(raw[0]["message_type"], "stream");
    assert_eq!(raw[0]["stream_id"], 5);
    assert_eq!(raw[0]["topic"], "welcome");
    assert_eq!(
        raw[0]["sender"],
        json!({"user_id": 10, "email": "tester@zune.test"})
    );
    assert_eq!(raw[1]["op"], "stop");
    assert_eq!(raw[1]["message_type"], "direct");
    let recipients: Vec<u64> = raw[1]["recipients"]
        .as_array()
        .ok_or("no recipients")?
        .iter()
        .filter_map(|r| r["user_id"].as_u64())
        .collect();
    assert_eq!(recipients, [10, 11, 12]);
    let parsed = c.get_events(&queue, last, POLL).await?;
    assert!(matches!(
        &parsed.events[0].event,
        ZulipEvent::Typing { op, stream_id: Some(5), .. } if op == "start"
    ));
    let (status, _) =
        raw_request(&s, "POST", "/api/v1/typing", "op=wave&type=direct&to=[11]").await?;
    assert_eq!(status, 400);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn user_topics_are_stored_and_returned_by_register() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.update_user_topic(5, "welcome", 1).await?;
    c.update_user_topic(5, "news", 3).await?;
    c.update_user_topic(5, "news", 0).await?;
    let events = c.get_events(&queue, last, POLL).await?;
    let policies: Vec<(String, u8)> = events
        .events
        .iter()
        .filter_map(|e| match &e.event {
            ZulipEvent::UserTopic(t) => Some((t.topic_name.clone(), t.visibility_policy)),
            _ => None,
        })
        .collect();
    assert_eq!(
        policies,
        [
            ("welcome".to_owned(), 1),
            ("news".to_owned(), 3),
            ("news".to_owned(), 0)
        ]
    );
    let reg = c.register(&RegisterRequest::default()).await?;
    let topics = reg.user_topics.ok_or("no user_topics")?;
    assert_eq!(topics.len(), 1);
    assert_eq!(
        (topics[0].stream_id, topics[0].topic_name.as_str()),
        (5, "welcome")
    );
    assert_eq!(topics[0].visibility_policy, 1);
    assert!(topics[0].last_updated > 0);
    let (status, _) = raw_request(
        &s,
        "POST",
        "/api/v1/user_topics",
        "stream_id=5&topic=welcome&visibility_policy=4",
    )
    .await?;
    assert_eq!(status, 400);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn submessages_get_monotonic_ids() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.post_submessage(100, "widget", r#"{"type":"vote","key":"1,1","vote":1}"#)
        .await?;
    c.post_submessage(101, "widget", r#"{"type":"strike","key":"2"}"#)
        .await?;
    let events = c.get_events(&queue, last, POLL).await?;
    let ids: Vec<(u64, u64, u64)> = events
        .events
        .iter()
        .filter_map(|e| match &e.event {
            ZulipEvent::Submessage {
                message_id,
                sender_id,
                submessage_id,
                msg_type,
                ..
            } if msg_type == "widget" => Some((*message_id, *sender_id, *submessage_id)),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [(100, 10, 1), (101, 10, 2)]);
    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![], 10))
        .await?;
    let m = history
        .messages
        .iter()
        .find(|m| m.id == 100)
        .ok_or("missing")?;
    assert_eq!(m.submessages.len(), 1);
    assert_eq!(m.submessages[0].id, 1);
    let missing = c.post_submessage(9999, "widget", "{}").await.err();
    assert!(
        matches!(missing, Some(ApiError::Http { status: 404, .. })),
        "{missing:?}"
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn blackout_faults_every_request_and_keeps_one_shot_rules() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;

    // A long-poll already waiting ends as soon as the blackout starts.
    let waiter = tokio::spawn({
        let c = c.clone();
        let queue = queue.clone();
        async move { c.get_events(&queue, last, Duration::from_secs(30)).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.push_fault(Fault::Status(418));
    let started = Instant::now();
    s.set_blackout(Some(Fault::Status(503)));
    let ended = waiter.await?.err();
    assert!(
        matches!(ended, Some(ApiError::Http { status: 503, .. })),
        "{ended:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(1));

    for _ in 0..3 {
        let err = c
            .get_messages(&GetMessagesQuery::newest(vec![], 1))
            .await
            .err();
        assert!(
            matches!(err, Some(ApiError::Http { status: 503, .. })),
            "{err:?}"
        );
    }
    let settings = ZulipClient::anonymous(s.url())?
        .server_settings()
        .await
        .err();
    assert!(matches!(settings, Some(ApiError::Http { status: 503, .. })));
    assert_eq!(
        s.pending_faults(),
        1,
        "blackout must not consume one-shot rules"
    );

    s.set_blackout(Some(Fault::DropConnection));
    let dropped = c.register(&RegisterRequest::default()).await.err();
    assert!(
        matches!(dropped, Some(ApiError::Transport(_))),
        "{dropped:?}"
    );

    s.set_blackout(Some(Fault::RateLimit {
        retry_after_secs: 0,
    }));
    let limited = c.get_events(&queue, last, POLL).await.err();
    assert!(
        matches!(
            limited,
            Some(ApiError::RateLimited {
                retry_after_secs: Some(0)
            })
        ),
        "{limited:?}"
    );

    s.set_blackout(Some(Fault::BadEventQueueId));
    let expired = c.register(&RegisterRequest::default()).await.err();
    assert!(
        matches!(expired, Some(ApiError::BadEventQueueId { .. })),
        "{expired:?}"
    );

    s.set_blackout(Some(Fault::OutOfOrderEvents));
    let odd = c.get_events(&queue, last, POLL).await.err();
    assert!(
        matches!(odd, Some(ApiError::Http { status: 503, .. })),
        "{odd:?}"
    );

    // A delay blackout slows requests down but still serves them.
    s.set_blackout(Some(Fault::Delay(Duration::from_millis(300))));
    let started = Instant::now();
    c.get_messages(&GetMessagesQuery::newest(vec![], 1)).await?;
    assert!(started.elapsed() >= Duration::from_millis(300));

    // Service comes back; the queue kept its place and the queued rule applies next.
    s.set_blackout(None);
    let teapot = c
        .get_messages(&GetMessagesQuery::newest(vec![], 1))
        .await
        .err();
    assert!(
        matches!(teapot, Some(ApiError::Http { status: 418, .. })),
        "{teapot:?}"
    );
    assert_eq!(s.pending_faults(), 0);
    let id = s.post_as(11, "Mock Friend", 5, "welcome", "<p>back</p>", &[]);
    let events = c.get_events(&queue, last, POLL).await?;
    assert!(matches!(
        &events.events[..],
        [e] if matches!(&e.event, ZulipEvent::Message { message, .. } if message.id == id)
    ));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn expire_all_queues_ends_every_queue_and_wakes_waiters() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (q1, l1) = register_queue(&c).await?;
    let (q2, l2) = register_queue(&c).await?;
    let waiter = tokio::spawn({
        let c = c.clone();
        let q1 = q1.clone();
        async move { c.get_events(&q1, l1, Duration::from_secs(30)).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    s.expire_all_queues();
    assert!(matches!(
        waiter.await?,
        Err(ApiError::BadEventQueueId { .. })
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
    let err = c.get_events(&q2, l2, POLL).await.err();
    assert!(matches!(err, Some(ApiError::BadEventQueueId { .. })));
    assert!(s.live_queues().is_empty());
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn server_side_helpers_change_state_and_queue_events() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;

    let posted = s.post_as(
        11,
        "Mock Friend",
        5,
        "welcome",
        "<p>raw <em>html</em></p>",
        &[],
    );
    let dm = s.post_dm_as(12, "Third User", &[11], "<p>group</p>", &["read"]);
    assert!(dm > posted);
    assert!(s.edit_message(posted, "<p>edited</p>", 1_700_000_500));
    assert!(s.inject_render_only_update(posted, "<p>edited, with preview</p>"));
    assert!(s.add_reaction_as(posted, 11, "tada", "1f389", "unicode_emoji"));
    assert!(s.add_reaction_as(posted, 11, "tada", "1f389", "unicode_emoji"));
    assert!(s.remove_reaction_as(posted, 11, "tada", "1f389", "unicode_emoji"));
    s.send_typing_as(11, 5, "welcome", true);
    assert_eq!(s.append_submessage_as(posted, 11, "widget", "{}"), Some(1));
    assert_eq!(s.append_submessage_as(posted, 11, "widget", "{}"), Some(2));
    s.set_user_topic_server(5, "welcome", 3);
    s.update_flags_server(&[posted], true, "starred");
    assert!(s.delete_message_server(dm));
    assert!(!s.delete_message_server(dm));
    assert!(!s.edit_message(dm, "<p>gone</p>", 1));
    assert!(!s.add_reaction_as(dm, 11, "tada", "1f389", "unicode_emoji"));
    assert_eq!(s.append_submessage_as(dm, 11, "widget", "{}"), None);

    let raw = raw_events(&s, &queue, last).await?;
    assert_eq!(
        event_types(&raw),
        [
            "message",
            "message",
            "update_message",
            "update_message",
            "reaction",
            "reaction",
            "typing",
            "submessage",
            "submessage",
            "user_topic",
            "update_message_flags",
            "delete_message",
        ]
    );
    assert_eq!(raw[0]["message"]["content"], "<p>raw <em>html</em></p>");
    assert_eq!(raw[0]["message"]["sender_full_name"], "Mock Friend");
    assert_eq!(raw[0]["flags"], json!([]));
    let dm_people: Vec<u64> = raw[1]["message"]["display_recipient"]
        .as_array()
        .ok_or("no recipients")?
        .iter()
        .filter_map(|p| p["id"].as_u64())
        .collect();
    assert_eq!(dm_people, [10, 11, 12]);
    assert_eq!(raw[1]["flags"], json!(["read"]));
    assert_eq!(raw[2]["rendering_only"], false);
    assert_eq!(raw[2]["edit_timestamp"], 1_700_000_500);
    assert_eq!(raw[3]["rendering_only"], true);
    assert!(raw[3].get("edit_timestamp").is_none());
    assert_eq!(raw[4]["op"], "add");
    assert_eq!(raw[5]["op"], "remove");
    assert_eq!(raw[6]["sender"]["user_id"], 11);
    assert_eq!(raw[8]["submessage_id"], 2);
    assert_eq!(raw[9]["visibility_policy"], 3);
    assert_eq!(raw[11]["message_type"], "private");

    // Every event still parses as a known zapi type.
    let parsed = c.get_events(&queue, last, POLL).await?;
    assert!(
        parsed
            .events
            .iter()
            .all(|e| !matches!(e.event, ZulipEvent::Unknown))
    );

    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![], 10))
        .await?;
    let m = history
        .messages
        .iter()
        .find(|m| m.id == posted)
        .ok_or("missing")?;
    assert_eq!(m.content, "<p>edited, with preview</p>");
    assert_eq!(m.last_edit_timestamp, Some(1_700_000_500));
    assert!(m.reactions.is_empty());
    assert_eq!(m.submessages.len(), 2);
    assert!(m.flags.iter().any(|f| f == "starred"));
    assert!(history.messages.iter().all(|m| m.id != dm));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn re_register_reflects_server_side_unread_state() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let reg = c.register(&RegisterRequest::default()).await?;
    let unread = reg.unread_msgs.ok_or("no unread_msgs")?;
    assert_eq!(unread.count, 1);
    assert_eq!(unread.streams.len(), 1);
    assert_eq!(unread.streams[0].unread_message_ids, [102]);

    let a = s.post_as(11, "Mock Friend", 5, "welcome", "<p>a</p>", &[]);
    let b = s.post_as(11, "Mock Friend", 5, "news", "<p>b</p>", &["mentioned"]);
    let dm = s.post_dm_as(11, "Mock Friend", &[10], "<p>dm</p>", &[]);
    let group = s.post_dm_as(11, "Mock Friend", &[12], "<p>group</p>", &[]);
    let read = s.post_as(11, "Mock Friend", 5, "welcome", "<p>seen</p>", &["read"]);
    s.update_flags_server(&[102], true, "read");
    let gone = s.post_as(11, "Mock Friend", 5, "welcome", "<p>gone</p>", &[]);
    assert!(s.delete_message_server(gone));
    // Muting matches the Topic case-insensitively.
    s.set_user_topic_server(5, "NEWS", 1);

    // The supervisor re-registers after BAD_EVENT_QUEUE_ID; the new snapshot must match.
    s.expire_all_queues();
    let reg = c.register(&RegisterRequest::default()).await?;
    let unread = reg.unread_msgs.ok_or("no unread_msgs")?;
    // `b` is in a muted Topic: listed under streams, left out of the count.
    assert_eq!(unread.count, 3);
    let streams: Vec<(u64, &str, &[u64])> = unread
        .streams
        .iter()
        .map(|s| {
            (
                s.stream_id,
                s.topic.as_str(),
                s.unread_message_ids.as_slice(),
            )
        })
        .collect();
    assert_eq!(streams, [(5, "welcome", &[a][..]), (5, "news", &[b][..])]);
    assert_eq!(
        unread.pms,
        [zapi::UnreadDmDto {
            other_user_id: 11,
            unread_message_ids: vec![dm],
        }]
    );
    assert_eq!(
        unread.huddles,
        [zapi::UnreadGroupDmDto {
            user_ids_string: "10,11,12".to_owned(),
            unread_message_ids: vec![group],
        }]
    );
    assert_eq!(unread.mentions, [b]);
    assert!(
        !unread
            .streams
            .iter()
            .any(|s| s.unread_message_ids.contains(&read))
    );
    let topics = reg.user_topics.ok_or("no user_topics")?;
    assert_eq!(topics.len(), 1);
    assert_eq!(topics[0].topic_name, "NEWS");
    assert_eq!(topics[0].visibility_policy, 1);

    // Wildcard mentions count only outside muted Topics; a direct mention always counts,
    // and DMs are never muted. Topic spellings that differ only in case share one entry.
    let muted_wild = s.post_as(
        11,
        "Mock Friend",
        5,
        "News",
        "<p>w</p>",
        &["stream_wildcard_mentioned"],
    );
    let muted_topic_wild = s.post_as(
        11,
        "Mock Friend",
        5,
        "news",
        "<p>w</p>",
        &["topic_wildcard_mentioned"],
    );
    let muted_direct = s.post_as(11, "Mock Friend", 5, "news", "<p>m</p>", &["mentioned"]);
    let open_wild = s.post_as(
        11,
        "Mock Friend",
        5,
        "Welcome",
        "<p>w</p>",
        &["topic_wildcard_mentioned"],
    );
    let open_stream_wild = s.post_as(
        11,
        "Mock Friend",
        5,
        "welcome",
        "<p>w</p>",
        &["stream_wildcard_mentioned"],
    );
    let dm_wild = s.post_dm_as(
        11,
        "Mock Friend",
        &[10],
        "<p>w</p>",
        &["wildcard_mentioned"],
    );
    s.expire_all_queues();
    let unread = c
        .register(&RegisterRequest::default())
        .await?
        .unread_msgs
        .ok_or("no unread_msgs")?;
    // a, dm, group from before, plus the two open-Topic wildcards and the DM wildcard.
    assert_eq!(unread.count, 6);
    assert_eq!(
        unread.mentions,
        [b, muted_direct, open_wild, open_stream_wild, dm_wild]
    );
    let streams: Vec<(&str, Vec<u64>)> = unread
        .streams
        .iter()
        .map(|s| (s.topic.as_str(), s.unread_message_ids.clone()))
        .collect();
    assert_eq!(
        streams,
        [
            ("welcome", vec![a, open_wild, open_stream_wild]),
            ("news", vec![b, muted_wild, muted_topic_wild, muted_direct]),
        ]
    );

    // Unmuting brings the Topic back into the count and its wildcards into mentions.
    s.set_user_topic_server(5, "nEwS", 0);
    let unread = c
        .register(&RegisterRequest::default())
        .await?
        .unread_msgs
        .ok_or("no unread_msgs")?;
    assert_eq!(unread.count, 10);
    assert_eq!(unread.mentions.len(), 7);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn fixture_register_is_replayed_unchanged_after_mutations() -> TestResult {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    let mut register = json!({
        "queue_id": "",
        "last_event_id": -1,
        "zulip_feature_level": FEATURE_LEVEL_13_5,
        "unread_msgs": {"count": 7, "pms": [], "streams": [], "huddles": [], "mentions": []},
        "user_topics": []
    });
    register["result"] = json!("success");
    config.fixtures.register = Some(register);
    let s = MockServer::spawn(config).await?;
    let c = client(&s)?;
    s.post_as(11, "Mock Friend", 5, "welcome", "<p>a</p>", &[]);
    s.set_user_topic_server(5, "welcome", 1);
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.unread_msgs.map(|u| u.count), Some(7));
    assert_eq!(reg.user_topics.map(|t| t.len()), Some(0));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn submessage_ids_continue_after_fixture_submessages() -> TestResult {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/zulip-13.5");
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.fixtures = zmock::Fixtures::load_dir(&root)?;
    let s = MockServer::spawn(config).await?;
    let c = client(&s)?;
    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![], 100))
        .await?;
    let fixture_max = history
        .messages
        .iter()
        .flat_map(|m| m.submessages.iter().map(|sub| sub.id))
        .max()
        .ok_or("the fixtures carry submessages")?;
    let next = s
        .append_submessage_as(22, 11, "widget", "{}")
        .ok_or("message 22")?;
    assert_eq!(next, fixture_max + 1);

    // A message added later with a higher submessage id moves the counter past it.
    let mut extra = channel_message(900, 4, "general", "widgets", "poll");
    extra["submessages"] = json!([{"id": 50, "message_id": 900, "sender_id": 11,
                                   "msg_type": "widget", "content": "{}"}]);
    s.add_message(extra);
    assert_eq!(s.append_submessage_as(900, 11, "widget", "{}"), Some(51));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn long_poll_fault_spares_every_other_request() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let waiter = tokio::spawn({
        let c = c.clone();
        let queue = queue.clone();
        async move { c.get_events(&queue, last, Duration::from_secs(30)).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    s.set_long_poll_fault(Some(Fault::Status(504)));
    let is_504 = |err| matches!(err, Some(ApiError::Http { status: 504, .. }));
    assert!(is_504(waiter.await?.err()));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(is_504(c.get_events(&queue, last, POLL).await.err()));
    assert!(c.get_events_now(&queue, last).await?.events.is_empty());
    register_queue(&c).await?;

    s.set_long_poll_fault(None);
    s.post_as(11, "Mock Friend", 5, "t", "<p>x</p>", &[]);
    assert_eq!(c.get_events(&queue, last, POLL).await?.events.len(), 1);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn upgrade_names_the_new_feature_level_in_the_event_and_later_responses() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.inject_upgrade(518);
    let events = c.get_events(&queue, last, POLL).await?.events;
    assert!(
        matches!(&events[..], [e] if matches!(&e.event, ZulipEvent::Restart(raw)
            if raw.fields["zulip_feature_level"] == 518))
    );
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.zulip_feature_level, 518);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delay_blackout_keeps_a_queued_out_of_order_rule() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.post_as(11, "Mock Friend", 5, "welcome", "<p>1</p>", &[]);
    s.post_as(11, "Mock Friend", 5, "welcome", "<p>2</p>", &[]);
    s.push_fault(Fault::OutOfOrderEvents);
    s.set_blackout(Some(Fault::Delay(Duration::from_millis(50))));
    let slow = c.get_events(&queue, last, POLL).await?;
    assert_eq!(slow.events.iter().map(|e| e.id).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(s.pending_faults(), 1);
    s.set_blackout(None);
    let reversed = c.get_events(&queue, last, POLL).await?;
    assert_eq!(
        reversed.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        [1, 0]
    );
    assert_eq!(s.pending_faults(), 0);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn get_message_returns_raw_markdown_through_post_patch_and_delete() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let (status, body) = raw_request(
        &s,
        "POST",
        "/api/v1/messages",
        "type=channel&to=5&topic=raw&content=%2Abold%2A+%3Cb%3E",
    )
    .await?;
    assert_eq!(status, 200, "{body}");
    let id = body["id"].as_u64().ok_or("no id")?;
    let target = format!("/api/v1/messages/{id}");

    let (status, body) = raw_request(&s, "GET", &target, "").await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["raw_content"], "*bold* <b>");
    assert_eq!(body["message"]["id"], id);

    let (status, _) = raw_request(&s, "PATCH", &target, "content=%23+edited").await?;
    assert_eq!(status, 200);
    let (_, body) = raw_request(&s, "GET", &target, "").await?;
    assert_eq!(body["raw_content"], "# edited");

    // A canned message has no stored Markdown, so the `<p>` wrapper is stripped.
    let (status, body) = raw_request(&s, "GET", "/api/v1/messages/101", "").await?;
    assert_eq!(status, 200, "{body}");
    assert!(
        !body["raw_content"]
            .as_str()
            .ok_or("no raw")?
            .contains("<p>")
    );

    let (status, _) = raw_request(&s, "DELETE", &target, "").await?;
    assert_eq!(status, 200);
    for t in [target.as_str(), "/api/v1/messages/987654"] {
        let (status, body) = raw_request(&s, "GET", t, "").await?;
        assert_eq!(status, 404);
        assert_eq!(body["msg"], "Invalid message(s)");
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn user_uploads_round_trip_binary_bytes_and_sanitize_names() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let mut png = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0xFF, 0xFE, 0x00,
    ];
    png.extend_from_slice(b"\r\n--not-a-boundary\r\n");
    png.extend((0..=255u8).collect::<Vec<_>>());
    let up = c.upload_file("cat.png", png.clone()).await?;
    assert_eq!(up.filename.as_deref(), Some("cat.png"));
    assert_eq!(up.url, "/user_uploads/1/1/cat.png");
    assert_eq!(c.fetch_authorized_bytes(&up.url).await?, png);

    let evil = c.upload_file("../../evil.png", vec![1, 2, 3]).await?;
    assert_eq!(evil.filename.as_deref(), Some("evil.png"));
    assert_eq!(evil.url, "/user_uploads/1/2/evil.png");
    assert_eq!(c.fetch_authorized_bytes(&evil.url).await?, vec![1, 2, 3]);

    let (status, body) = raw_request(&s, "POST", "/api/v1/user_uploads", "a=b").await?;
    assert_eq!(status, 400, "{body}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn canned_register_lists_realm_emoji_and_the_upload_limit() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let (status, body) = raw_request(&s, "POST", "/api/v1/register", "").await?;
    assert_eq!(status, 200);
    assert_eq!(body["max_file_upload_size_mib"], 25);
    assert_eq!(body["realm_emoji"]["1"]["name"], "zune_party");
    assert_eq!(body["realm_emoji"]["1"]["deactivated"], false);
    assert_eq!(body["realm_emoji"]["2"]["deactivated"], true);
    s.shutdown().await;
    Ok(())
}

/// POSTs a hand-built multipart body with Basic auth (unless `auth` is false).
async fn raw_multipart(
    s: &MockServer,
    content_type: &str,
    body: &[u8],
    auth: bool,
) -> Result<(u16, Value), Box<dyn Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let creds = s.credentials();
    let token = base64(format!("{}:{}", creds.username, creds.api_key.expose_secret()).as_bytes());
    let auth_line = if auth {
        format!("Authorization: Basic {token}\r\n")
    } else {
        String::new()
    };
    let mut stream = tokio::net::TcpStream::connect(s.addr()).await?;
    let head = format!(
        "POST /api/v1/user_uploads HTTP/1.1\r\nHost: {}\r\n{auth_line}Content-Type: {content_type}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        s.addr(),
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("no status")?;
    Ok((status, serde_json::from_str(body)?))
}

fn multipart_body(boundary: &str, disposition: &str, data: &[u8]) -> Vec<u8> {
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: {disposition}\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn message_lookup_and_uploads_need_credentials() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let (status, _) = raw_multipart(
        &s,
        "multipart/form-data; boundary=b",
        &multipart_body("b", "form-data; name=\"file\"; filename=\"a.png\"", b"x"),
        false,
    )
    .await?;
    assert_eq!(status, 401);
    let mut stream = tokio::net::TcpStream::connect(s.addr()).await?;
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        stream
            .write_all(
                format!(
                    "GET /api/v1/messages/101 HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                    s.addr()
                )
                .as_bytes(),
            )
            .await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        assert!(String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 401"));
    }
    let bad = wrong_key_client(&s)?;
    assert!(matches!(
        bad.upload_file("a.png", vec![1]).await.err(),
        Some(ApiError::Unauthorized | ApiError::Http { status: 401, .. })
    ));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn multipart_payloads_survive_boundary_lookalikes_and_trailing_crlf() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let payloads: [Vec<u8>; 3] = [
        b"data ending in crlf\r\n".to_vec(),
        b"a--zune-b-oundary and --zune-b-oundary-x\r\n--zune-b-oundaryX more".to_vec(),
        b"\r\n\r\n--zune-b-oundary\0\xff".to_vec(),
    ];
    // The real boundary never appears inside these payloads, so lookalikes must not split.
    for (i, bytes) in payloads.into_iter().enumerate() {
        let body = multipart_body(
            "zune-b-oundary",
            "form-data; name=\"file\"; filename=\"p.bin\"",
            &bytes,
        );
        let (status, resp) = raw_multipart(
            &s,
            "multipart/form-data; boundary=zune-b-oundary",
            &body,
            true,
        )
        .await?;
        assert_eq!(status, 200, "{resp}");
        let url = resp["url"].as_str().ok_or("no url")?;
        assert_eq!(c.fetch_authorized_bytes(url).await?, bytes, "payload {i}");
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn multipart_boundary_may_be_quoted_or_uppercase() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let body = multipart_body("q;b", "form-data; name=\"file\"; filename=\"a.png\"", b"hi");
    for ct in [
        "multipart/form-data; boundary=\"q;b\"",
        "Multipart/Form-Data; BOUNDARY=\"q;b\"",
        "multipart/form-data;boundary=\"q;b\"; charset=utf-8",
    ] {
        let (status, resp) = raw_multipart(&s, ct, &body, true).await?;
        assert_eq!(status, 200, "{ct}: {resp}");
    }
    for ct in [
        "multipart/form-data; boundary=\"q;b",
        "multipart/form-data",
        "multipart/form-data; boundary=",
        "text/plain; boundary=q;b",
    ] {
        let (status, _) = raw_multipart(&s, ct, &body, true).await?;
        assert_eq!(status, 400, "{ct}");
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn multipart_without_a_file_part_is_rejected() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let ct = "multipart/form-data; boundary=b";
    for body in [
        multipart_body("b", "form-data; name=\"other\"", b"text"),
        multipart_body("b", "form-data; name=\"x filename=y\"", b"text"),
        b"--b--\r\n".to_vec(),
        b"not multipart".to_vec(),
        Vec::new(),
    ] {
        let (status, resp) = raw_multipart(&s, ct, &body, true).await?;
        assert_eq!(status, 400, "{resp}");
    }
    // A `filename=` hidden inside another parameter's quoted value is not a filename.
    let tricky = multipart_body(
        "b",
        "form-data; name=\"foo filename=bar\"; filename=\"real.png\"",
        b"z",
    );
    let (status, resp) = raw_multipart(&s, ct, &tricky, true).await?;
    assert_eq!(status, 200);
    assert_eq!(resp["filename"], "real.png");
    let tabbed = multipart_body(
        "b",
        "form-data;\tname=\"file\";\tfilename=\"tab.png\"",
        b"z",
    );
    let (status, resp) = raw_multipart(&s, ct, &tabbed, true).await?;
    assert_eq!(status, 200);
    assert_eq!(resp["filename"], "tab.png");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn uploaded_filenames_are_reduced_to_safe_ascii() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let cases = [
        ("..%2f..%2fevil.png", "_2f._2fevil.png"),
        ("%2e%2e/x.png", "x.png"),
        ("a;b.png", "a_b.png"),
        ("my cat.png", "my_cat.png"),
        ("caf\u{e9}.png", "caf_.png"),
        ("ctl\u{1}\u{7f}.png", "ctl__.png"),
        ("q?#.png", "q__.png"),
        ("..", "upload.bin"),
        (".", "upload.bin"),
        ("", "upload.bin"),
        ("/", "upload.bin"),
        ("a..b.png", "a.b.png"),
        (".hidden", "hidden"),
    ];
    for (input, expected) in cases {
        let bytes = format!("bytes for {input:?}").into_bytes();
        let up = c.upload_file(input, bytes.clone()).await?;
        assert_eq!(up.filename.as_deref(), Some(expected), "{input:?}");
        assert!(
            ZulipClient::is_authorized_media_url(&s.credentials().realm_url, &up.url),
            "{input:?} -> {}",
            up.url
        );
        assert_eq!(c.fetch_authorized_bytes(&up.url).await?, bytes, "{input:?}");
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn direct_message_edit_updates_raw_content() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let (status, body) = raw_request(
        &s,
        "POST",
        "/api/v1/messages",
        "type=direct&to=%5B11%5D&content=first",
    )
    .await?;
    assert_eq!(status, 200, "{body}");
    let id = body["id"].as_u64().ok_or("no id")?;
    let target = format!("/api/v1/messages/{id}");
    let (status, _) = raw_request(&s, "PATCH", &target, "content=%2Asecond%2A").await?;
    assert_eq!(status, 200);
    let (_, body) = raw_request(&s, "GET", &target, "").await?;
    assert_eq!(body["raw_content"], "*second*");
    s.shutdown().await;
    Ok(())
}

fn narrow_ids(resp: &zapi::GetMessagesResponse) -> Vec<u64> {
    resp.messages.iter().map(|m| m.id).collect()
}

async fn ids_for(c: &ZulipClient, narrow: Vec<NarrowTerm>) -> Result<Vec<u64>, ApiError> {
    Ok(narrow_ids(
        &c.get_messages(&GetMessagesQuery::newest(narrow, 100))
            .await?,
    ))
}

#[tokio::test]
async fn update_message_flags_for_narrow() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;

    // Marking the Channel read touches only the unread message 102.
    let req = zapi::FlagsForNarrowRequest {
        anchor: Anchor::Oldest,
        include_anchor: true,
        num_before: 0,
        num_after: 100,
        narrow: vec![NarrowTerm::channel(5)],
        op: FlagOp::Add,
        flag: "read".to_owned(),
    };
    let resp = c.update_message_flags_for_narrow(&req).await?;
    assert_eq!(resp.processed_count, 3);
    assert_eq!(resp.updated_count, 1);
    assert_eq!(resp.first_processed_id, Some(100));
    assert_eq!(resp.last_processed_id, Some(102));
    assert!(resp.found_oldest && resp.found_newest);
    assert_eq!(ids_for(&c, vec![NarrowTerm::is("unread")]).await?.len(), 0);

    let events = raw_events(&s, &queue, last).await?;
    let flag_events: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "update_message_flags")
        .collect();
    assert_eq!(flag_events.len(), 1);
    assert_eq!(flag_events[0]["op"], "add");
    assert_eq!(flag_events[0]["flag"], "read");
    assert_eq!(flag_events[0]["messages"], json!([102]));

    // Starring a window around message 101: one before, the anchor, one after.
    let star = zapi::FlagsForNarrowRequest {
        anchor: Anchor::Message(101),
        include_anchor: true,
        num_before: 1,
        num_after: 1,
        narrow: vec![],
        op: FlagOp::Add,
        flag: "starred".to_owned(),
    };
    let resp = c.update_message_flags_for_narrow(&star).await?;
    assert_eq!(resp.processed_count, 3);
    assert_eq!(resp.updated_count, 3);
    assert_eq!(resp.first_processed_id, Some(100));
    assert_eq!(resp.last_processed_id, Some(102));
    assert!(!resp.found_newest);
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::is("starred")]).await?,
        [100, 101, 102]
    );

    // Starring again changes nothing and emits no event.
    let (_, after_first) = {
        let evs = raw_events(&s, &queue, last).await?;
        let id = evs.last().and_then(|e| e["id"].as_i64()).unwrap_or(last);
        (evs, id)
    };
    let again = c.update_message_flags_for_narrow(&star).await?;
    assert_eq!((again.processed_count, again.updated_count), (3, 0));
    assert!(raw_events(&s, &queue, after_first).await?.is_empty());

    // Removing works through the same endpoint.
    let unstar = zapi::FlagsForNarrowRequest {
        op: FlagOp::Remove,
        ..star
    };
    let resp = c.update_message_flags_for_narrow(&unstar).await?;
    assert_eq!(resp.updated_count, 3);
    assert_eq!(ids_for(&c, vec![NarrowTerm::is("starred")]).await?.len(), 0);

    // first_unread anchors on the oldest unread message in the narrow.
    s.update_flags_server(&[103], false, "read");
    let unread = zapi::FlagsForNarrowRequest {
        anchor: Anchor::FirstUnread,
        include_anchor: true,
        num_before: 0,
        num_after: 5,
        narrow: vec![],
        op: FlagOp::Add,
        flag: "read".to_owned(),
    };
    let resp = c.update_message_flags_for_narrow(&unread).await?;
    assert_eq!(resp.first_processed_id, Some(103));

    let bad = wrong_key_client(&s)?
        .update_message_flags_for_narrow(&req)
        .await
        .err();
    assert!(matches!(bad, Some(ApiError::Unauthorized)), "{bad:?}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn narrow_operators_filter_get_messages() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;

    let mut linked = channel_message(110, 5, "general", "Links", "see <a>");
    linked["content"] = json!(r#"<p><a href="https://example.org/x">x</a></p>"#);
    linked["flags"] = json!(["read", "starred", "mentioned"]);
    linked["sender_id"] = json!(12);
    linked["sender_email"] = json!("Zed@Example.org");
    let mut image = channel_message(111, 6, "Random", "pics", "picture");
    image["content"] =
        json!(r#"<div class="message_inline_image"><a href="/x"><img src="/y"></a></div>"#);
    image["flags"] = json!(["read", "wildcard_mentioned"]);
    let mut file = channel_message(112, 6, "Random", "files", "upload");
    file["content"] = json!(r#"<p>file /user_uploads/2/ab/report.pdf</p>"#);
    file["flags"] = json!([]);
    for m in [linked, image, file] {
        s.add_message(m);
    }

    // Empty narrow is the Combined Feed.
    assert_eq!(
        ids_for(&c, vec![]).await?,
        [100, 101, 102, 103, 110, 111, 112]
    );
    assert_eq!(ids_for(&c, vec![NarrowTerm::is("starred")]).await?, [110]);
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::is("mentioned")]).await?,
        [110, 111]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::is("unread")]).await?,
        [102, 112]
    );
    assert_eq!(ids_for(&c, vec![NarrowTerm::is("dm")]).await?, [103]);
    assert_eq!(ids_for(&c, vec![NarrowTerm::is("private")]).await?, [103]);
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("has", "link")]).await?,
        [110, 111]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("has", "image")]).await?,
        [111]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("has", "attachment")]).await?,
        [112]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("sender", 12)]).await?,
        [110]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("sender", "zed@example.ORG")]).await?,
        [110]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("search", "SECOND")]).await?,
        [101]
    );
    // Search also looks at the topic.
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("search", "pics")]).await?,
        [111]
    );
    // Channel by name ignores case; with and without a topic.
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("channel", "RANDOM")]).await?,
        [111, 112]
    );
    assert_eq!(
        ids_for(
            &c,
            vec![
                NarrowTerm::new("channel", "random"),
                NarrowTerm::topic("FILES")
            ]
        )
        .await?,
        [112]
    );
    let mut not_random = NarrowTerm::new("channel", "random");
    not_random.negated = true;
    assert_eq!(
        ids_for(&c, vec![not_random]).await?,
        [100, 101, 102, 103, 110]
    );
    let mut not_link = NarrowTerm::new("has", "link");
    not_link.negated = true;
    assert_eq!(
        ids_for(&c, vec![not_link]).await?,
        [100, 101, 102, 103, 112]
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn register_lists_starred_messages_in_ascending_order() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (status, body) = raw_request(&s, "POST", "/api/v1/register", "").await?;
    assert_eq!(status, 200);
    assert_eq!(body["starred_messages"], json!([]));

    c.update_message_flags(&[102, 100], FlagOp::Add, "starred")
        .await?;
    let (_, body) = raw_request(&s, "POST", "/api/v1/register", "").await?;
    assert_eq!(body["starred_messages"], json!([100, 102]));

    c.update_message_flags(&[100], FlagOp::Remove, "starred")
        .await?;
    let (_, body) = raw_request(&s, "POST", "/api/v1/register", "").await?;
    assert_eq!(body["starred_messages"], json!([102]));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn post_submessage_round_trip() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;

    let bad = wrong_key_client(&s)?
        .post_submessage(100, "widget", "{}")
        .await
        .err();
    assert!(matches!(bad, Some(ApiError::Unauthorized)), "{bad:?}");

    c.post_submessage(100, "widget", r#"{"type":"vote"}"#)
        .await?;
    let history = c
        .get_messages(&GetMessagesQuery::newest(vec![], 10))
        .await?;
    let m = history
        .messages
        .iter()
        .find(|m| m.id == 100)
        .ok_or("missing message")?;
    assert_eq!(m.submessages.len(), 1);
    assert_eq!(m.submessages[0].content, r#"{"type":"vote"}"#);

    let events = raw_events(&s, &queue, last).await?;
    let sub: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "submessage")
        .collect();
    assert_eq!(sub.len(), 1);
    assert_eq!(sub[0]["message_id"], 100);
    assert_eq!(sub[0]["msg_type"], "widget");
    s.shutdown().await;
    Ok(())
}

fn narrow_req(
    anchor: Anchor,
    include_anchor: bool,
    before: u32,
    after: u32,
    narrow: Vec<NarrowTerm>,
    op: FlagOp,
    flag: &str,
) -> zapi::FlagsForNarrowRequest {
    zapi::FlagsForNarrowRequest {
        anchor,
        include_anchor,
        num_before: before,
        num_after: after,
        narrow,
        op,
        flag: flag.to_owned(),
    }
}

#[tokio::test]
async fn malformed_narrow_is_a_400() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    for bad in ["notjson", "%7B%22operator%22%3A%22is%22%7D", "42"] {
        let (status, body) = raw_request(
            &s,
            "GET",
            &format!("/api/v1/messages?anchor=newest&num_before=5&narrow={bad}"),
            "",
        )
        .await?;
        assert_eq!(status, 400, "{bad}: {body}");
        assert_eq!(body["code"], "BAD_REQUEST");
        let form = format!("anchor=newest&num_before=5&op=add&flag=read&narrow={bad}");
        let (status, _) = raw_request(&s, "POST", "/api/v1/messages/flags/narrow", &form).await?;
        assert_eq!(status, 400, "{bad}");
    }
    let (status, _) =
        raw_request(&s, "GET", "/api/v1/messages?anchor=newest&num_before=5", "").await?;
    assert_eq!(status, 200);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn flags_for_narrow_rejects_bad_op_and_empty_flag() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    for form in [
        "anchor=newest&num_before=5&op=toggle&flag=read&narrow=%5B%5D",
        "anchor=newest&num_before=5&op=add&flag=&narrow=%5B%5D",
        "anchor=newest&num_before=5&narrow=%5B%5D",
    ] {
        let (status, _) = raw_request(&s, "POST", "/api/v1/messages/flags/narrow", form).await?;
        assert_eq!(status, 400, "{form}");
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn flags_for_narrow_windows_and_found_markers() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let none = vec![NarrowTerm::topic("nothing")];

    // Empty matching set.
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Newest,
            true,
            5,
            0,
            none,
            FlagOp::Add,
            "read",
        ))
        .await?;
    assert_eq!((r.processed_count, r.updated_count), (0, 0));
    assert_eq!((r.first_processed_id, r.last_processed_id), (None, None));
    assert!(r.found_oldest && r.found_newest);

    // Anchor::Newest with num_before 0 processes nothing, but a Message anchor is not found_*.
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Newest,
            true,
            0,
            0,
            vec![],
            FlagOp::Add,
            "read",
        ))
        .await?;
    assert_eq!(r.processed_count, 0);
    assert!(!r.found_oldest);
    assert!(r.found_newest);

    // Anchor::Newest takes the last two.
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Newest,
            true,
            2,
            0,
            vec![],
            FlagOp::Add,
            "custom",
        ))
        .await?;
    assert_eq!(
        (r.first_processed_id, r.last_processed_id),
        (Some(102), Some(103))
    );
    assert_eq!(r.updated_count, 2);
    assert!(!r.found_oldest && r.found_newest);

    // include_anchor=false skips the anchor itself.
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Message(101),
            false,
            1,
            1,
            vec![],
            FlagOp::Add,
            "starred",
        ))
        .await?;
    assert_eq!(r.processed_count, 2);
    assert_eq!(
        (r.first_processed_id, r.last_processed_id),
        (Some(100), Some(102))
    );
    assert!(r.found_oldest && !r.found_newest);
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::is("starred")]).await?,
        [100, 102]
    );

    // Oldest with include_anchor=false still starts at the first message.
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Oldest,
            false,
            0,
            2,
            vec![],
            FlagOp::Add,
            "custom",
        ))
        .await?;
    assert_eq!(
        (r.first_processed_id, r.last_processed_id),
        (Some(100), Some(101))
    );
    assert!(r.found_oldest && !r.found_newest);

    // Paging past either end reports the end.
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Message(103),
            true,
            0,
            10,
            vec![],
            FlagOp::Add,
            "custom",
        ))
        .await?;
    assert_eq!(r.processed_count, 1);
    assert!(r.found_newest);
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::Message(100),
            true,
            10,
            0,
            vec![],
            FlagOp::Add,
            "custom",
        ))
        .await?;
    assert_eq!(r.processed_count, 1);
    assert!(r.found_oldest);

    // FirstUnread with everything read falls back to the newest end.
    c.update_message_flags(&[102], FlagOp::Add, "read").await?;
    let r = c
        .update_message_flags_for_narrow(&narrow_req(
            Anchor::FirstUnread,
            true,
            2,
            2,
            vec![],
            FlagOp::Add,
            "custom",
        ))
        .await?;
    assert_eq!(
        (r.first_processed_id, r.last_processed_id),
        (Some(102), Some(103))
    );
    assert!(r.found_newest && !r.found_oldest);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn get_messages_found_markers_at_the_edges() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let mut q = GetMessagesQuery::newest(vec![], 0);
    q.anchor = Anchor::Oldest;
    q.include_anchor = false;
    q.num_after = 2;
    let r = c.get_messages(&q).await?;
    assert_eq!(narrow_ids(&r), [100, 101]);
    assert!(r.found_oldest && !r.found_newest && !r.found_anchor);

    q.anchor = Anchor::Message(103);
    q.num_before = 10;
    q.num_after = 10;
    let r = c.get_messages(&q).await?;
    assert_eq!(narrow_ids(&r), [100, 101, 102]);
    assert!(r.found_oldest && r.found_newest);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn narrow_edge_cases_for_mentions_aliases_topics_and_images() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let mut stream_wild = channel_message(120, 5, "general", "wild", "a");
    stream_wild["flags"] = json!(["read", "stream_wildcard_mentioned"]);
    let mut topic_wild = channel_message(121, 5, "general", "wild", "b");
    topic_wild["flags"] = json!(["read", "topic_wildcard_mentioned"]);
    let mut img_tag = channel_message(122, 5, "general", "img", "c");
    img_tag["content"] = json!(r#"<p><img src="/y"></p>"#);
    let mut inline = channel_message(123, 5, "general", "img", "d");
    inline["content"] = json!(r#"<div class="message_inline_image">x</div>"#);
    for m in [stream_wild, topic_wild, img_tag, inline] {
        s.add_message(m);
    }
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::is("mentioned")]).await?,
        [120, 121]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("has", "image")]).await?,
        [122, 123]
    );
    assert_eq!(
        ids_for(&c, vec![NarrowTerm::new("stream", "GENERAL")]).await?,
        [100, 101, 102, 120, 121, 122, 123]
    );
    // An empty Topic does not match Direct Messages (103 has subject "").
    assert_eq!(ids_for(&c, vec![NarrowTerm::topic("")]).await?.len(), 0);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unknown_and_invalid_terms_match_nothing_even_when_negated() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let terms = [
        ("bogus", json!("x")),
        ("is", json!("bogus")),
        ("has", json!("bogus")),
        ("is", json!(5)),
        ("channel", json!(true)),
        ("topic", json!(5)),
        ("sender", json!([1])),
        ("search", json!(5)),
        ("dm", json!({})),
    ];
    for (op, operand) in terms {
        for negated in [false, true] {
            let mut t = NarrowTerm::new(op, operand.clone());
            t.negated = negated;
            let ids = ids_for(&c, vec![t]).await?;
            assert!(ids.is_empty(), "{op} {operand} negated={negated}: {ids:?}");
        }
    }
    // Valid terms still invert.
    let cases = [
        (NarrowTerm::is("starred"), 4),
        (NarrowTerm::is("unread"), 3),
        (NarrowTerm::is("mentioned"), 4),
        (NarrowTerm::new("sender", 11), 0),
        (NarrowTerm::new("search", "first"), 3),
    ];
    for (mut t, expected) in cases {
        t.negated = true;
        let ids = ids_for(&c, vec![t.clone()]).await?;
        assert_eq!(ids.len(), expected, "{t:?}");
    }
    s.shutdown().await;
    Ok(())
}

fn sso_method(name: &str, login_url: &str) -> zapi::ExternalAuthMethod {
    zapi::ExternalAuthMethod {
        name: name.to_owned(),
        display_name: name.to_owned(),
        display_icon: None,
        login_url: login_url.to_owned(),
        signup_url: format!("/accounts/register/social/{name}"),
    }
}

fn mock_user_id() -> u64 {
    MockConfig::default().user_id
}

async fn sso_server(feature_level: u32) -> Result<MockServer, Box<dyn Error>> {
    let mut config = MockConfig::new(feature_level);
    config.external_authentication_methods = vec![
        sso_method("google", "/accounts/login/social/google"),
        sso_method("saml:okta", "/accounts/login/social/saml/okta"),
    ];
    Ok(MockServer::spawn(config).await?)
}

#[tokio::test]
async fn fetch_server_settings_is_unauthenticated_and_lists_sso_methods() -> TestResult {
    let s = sso_server(FEATURE_LEVEL_13_5).await?;
    let before = s.request_count();
    let settings = ZulipClient::fetch_server_settings(&s.url()).await?;
    assert_eq!(s.request_count(), before + 1);
    assert_eq!(settings.zulip_feature_level, FEATURE_LEVEL_13_5);
    assert_eq!(settings.realm_url, s.url());
    let names: Vec<_> = settings
        .external_authentication_methods
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(names, ["google", "saml:okta"]);

    // Without configured methods the canned list is empty.
    let plain = server(FEATURE_LEVEL_9_0).await?;
    let settings = ZulipClient::fetch_server_settings(&plain.url()).await?;
    assert_eq!(settings.zulip_feature_level, FEATURE_LEVEL_9_0);
    assert!(settings.external_authentication_methods.is_empty());
    s.shutdown().await;
    plain.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn fetch_server_settings_rejects_old_servers_and_bad_realms() -> TestResult {
    let s = sso_server(FEATURE_LEVEL_8_0).await?;
    let err = ZulipClient::fetch_server_settings(&s.url()).await.err();
    assert!(
        matches!(
            err,
            Some(ApiError::UnsupportedFeatureLevel {
                found: 237,
                minimum: 277
            })
        ),
        "got {err:?}"
    );
    for bad in [
        "http://chat.zune.test/",
        "ftp://127.0.0.1/",
        "http://u:p@127.0.0.1/",
    ] {
        let err = ZulipClient::fetch_server_settings(&url::Url::parse(bad)?)
            .await
            .err();
        assert!(
            matches!(err, Some(ApiError::InvalidUrl(_))),
            "{bad}: {err:?}"
        );
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn sso_login_url_and_callback_round_trip_against_the_mock() -> TestResult {
    let s = sso_server(FEATURE_LEVEL_13_5).await?;
    let settings = ZulipClient::fetch_server_settings(&s.url()).await?;
    let method = settings
        .external_authentication_methods
        .first()
        .ok_or("no SSO method")?;
    let otp = zapi::SsoOtp::generate()?;
    let otp_hex = otp.to_hex();

    let login = zapi::build_sso_login_url(&s.url(), method, &otp)?;
    assert_eq!(login.origin(), s.url().origin());
    assert_eq!(login.path(), "/accounts/login/social/google");
    let pads: Vec<_> = login
        .query_pairs()
        .filter(|(k, _)| k == "mobile_flow_otp")
        .map(|(_, v)| v.into_owned())
        .collect();
    assert_eq!(pads, [otp_hex.expose_secret()]);

    let raw = s.sso_callback_url(otp_hex.expose_secret());
    assert!(zapi::is_zulip_sso_callback(&raw));
    let callback = zapi::parse_sso_callback(&raw, &s.url(), &otp)?;
    let creds = s.credentials();
    assert_eq!(callback.api_key, creds.api_key);
    assert_eq!(callback.email, creds.username);
    assert_eq!(callback.user_id, Some(mock_user_id()));
    assert_eq!(callback.realm_url, s.url());

    // The decrypted key logs in.
    let client = ZulipClient::new(Credentials {
        realm_url: callback.realm_url.clone(),
        username: callback.email.clone(),
        api_key: callback.api_key.clone(),
    })?;
    let reg = client.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.zulip_feature_level, FEATURE_LEVEL_13_5);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn sso_rejects_off_origin_login_urls_from_the_server() -> TestResult {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.external_authentication_methods = vec![
        sso_method("evil", "https://evil.test/accounts/login/social/google"),
        sso_method("relative", "//evil.test/accounts/login/social/google"),
        sso_method("script", "javascript:alert(1)"),
        sso_method("userinfo", "http://u:p@127.0.0.1/accounts/login"),
        sso_method("preset", "/accounts/login/social/google?mobile_flow_otp=00"),
        sso_method("control", "/accounts/login/\nsocial/google"),
    ];
    let s = MockServer::spawn(config).await?;
    let settings = ZulipClient::fetch_server_settings(&s.url()).await?;
    assert_eq!(settings.external_authentication_methods.len(), 6);
    let otp = zapi::SsoOtp::generate()?;
    let otp_hex = otp.to_hex();
    for method in &settings.external_authentication_methods {
        let result = zapi::build_sso_login_url(&s.url(), method, &otp);
        let Err(err) = result else {
            panic!("{} accepted", method.name);
        };
        assert!(
            matches!(err, ApiError::InvalidUrl(_)),
            "{}: {err:?}",
            method.name
        );
        assert!(!format!("{err:?}").contains(otp_hex.expose_secret()));
    }
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn sso_callbacks_from_the_mock_fail_closed() -> TestResult {
    let s = sso_server(FEATURE_LEVEL_13_5).await?;
    let other = server(FEATURE_LEVEL_13_5).await?;
    let otp = zapi::SsoOtp::generate()?;
    let otp_hex = otp.to_hex();
    let raw = s.sso_callback_url(otp_hex.expose_secret());
    let (email, key) = {
        let creds = s.credentials();
        (creds.username, creds.api_key)
    };

    let mut cases: Vec<(&str, Result<zapi::SsoCallback, ApiError>)> = Vec::new();
    let wrong = zapi::SsoOtp::from_bytes([0xff; zapi::SSO_OTP_BYTES]);
    cases.push((
        "wrong otp",
        zapi::parse_sso_callback(&raw, &s.url(), &wrong),
    ));
    cases.push((
        "other realm",
        zapi::parse_sso_callback(&raw, &other.url(), &otp),
    ));
    let dup_email = format!("{raw}&email=intruder%40evil.test");
    cases.push((
        "duplicate email",
        zapi::parse_sso_callback(&dup_email, &s.url(), &otp),
    ));
    let dup_realm = format!("{raw}&realm=https%3A%2F%2Fevil.test");
    cases.push((
        "duplicate realm",
        zapi::parse_sso_callback(&dup_realm, &s.url(), &otp),
    ));
    let fragment = format!("{raw}#x");
    cases.push((
        "fragment",
        zapi::parse_sso_callback(&fragment, &s.url(), &otp),
    ));
    let userinfo = raw.replacen("zulip://login", "zulip://me@login", 1);
    cases.push((
        "userinfo",
        zapi::parse_sso_callback(&userinfo, &s.url(), &otp),
    ));
    let oversized = format!("{raw}&pad={}", "a".repeat(4096));
    cases.push((
        "oversized",
        zapi::parse_sso_callback(&oversized, &s.url(), &otp),
    ));
    let uid = format!("user_id={}", mock_user_id());
    for (case, replacement) in [
        ("user_id zero", "user_id=0"),
        ("user_id text", "user_id=abc"),
        ("control", "user_id=1%0A\n"),
    ] {
        let bad = raw.replace(&uid, replacement);
        cases.push((case, zapi::parse_sso_callback(&bad, &s.url(), &otp)));
    }
    cases.push((
        "bad otp hex",
        zapi::parse_sso_callback(&s.sso_callback_url("not-hex"), &s.url(), &otp),
    ));

    for (case, result) in cases {
        let Err(err) = result else {
            panic!("{case}: accepted");
        };
        assert!(matches!(err, ApiError::InvalidUrl(_)), "{case}: {err:?}");
        let text = format!("{err} {err:?}");
        for secret in [
            key.expose_secret(),
            otp_hex.expose_secret(),
            email.as_str(),
            raw.as_str(),
        ] {
            assert!(!text.contains(secret), "{case}: leaked in {text}");
        }
    }
    s.shutdown().await;
    other.shutdown().await;
    Ok(())
}

fn https_client(server: &MockServer) -> Result<ZulipClient, Box<dyn Error>> {
    let mut credentials = server.credentials();
    credentials.realm_url = "https://chat.zune.test/".parse()?;
    Ok(ZulipClient::new(credentials)?)
}

#[tokio::test]
async fn public_media_is_fetched_without_authorization() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.add_public_emoji("party.png", b"pixels".to_vec());
    // The realm and the target are both http on loopback, so plain http is accepted.
    let url = s.url().join("public_emoji/party.png")?;
    assert_eq!(c.fetch_public_media_bytes(url.as_str()).await?, b"pixels");
    let missing = s.url().join("public_emoji/none.png")?;
    let err = c.fetch_public_media_bytes(missing.as_str()).await.err();
    assert!(
        matches!(err, Some(ApiError::Http { status: 404, .. })),
        "{err:?}"
    );
    let seen = s.public_emoji_requests();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|r| !r.had_authorization), "{seen:?}");

    // The recorder does see the header when a client sends one.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(s.addr()).await?;
    stream
        .write_all(
            b"GET /public_emoji/party.png HTTP/1.1\r\nHost: x\r\nAuthorization: Basic eDp5\r\n\
              Connection: close\r\n\r\n",
        )
        .await?;
    stream.read_to_end(&mut Vec::new()).await?;
    assert!(
        s.public_emoji_requests()
            .last()
            .is_some_and(|r| r.had_authorization)
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn public_media_redirects_are_not_followed() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    s.add_public_emoji("target.png", b"pixels".to_vec());
    let target = s.url().join("public_emoji/target.png?sig=LOCATIONSECRET")?;
    s.add_public_emoji_redirect("moved.png", target.as_str());
    let url = s.url().join("public_emoji/moved.png")?;
    let result = client(&s)?.fetch_public_media_bytes(url.as_str()).await;
    let Err(err) = result else {
        panic!("redirect was treated as success");
    };
    assert!(matches!(err, ApiError::Redirect { status: 302 }), "{err:?}");
    assert!(!format!("{err} {err:?}").contains("LOCATIONSECRET"));
    let seen = s.public_emoji_requests();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].path, "/public_emoji/moved.png");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn public_media_over_two_mib_is_refused() -> TestResult {
    const LIMIT: usize = 2 * 1024 * 1024;
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.add_public_emoji("limit.png", vec![7; LIMIT]);
    s.add_public_emoji("over.png", vec![7; LIMIT + 1]);
    let limit = s.url().join("public_emoji/limit.png")?;
    assert_eq!(
        c.fetch_public_media_bytes(limit.as_str()).await?.len(),
        LIMIT
    );
    let over = s.url().join("public_emoji/over.png")?;
    let err = c.fetch_public_media_bytes(over.as_str()).await.err();
    assert!(
        matches!(err, Some(ApiError::BodyTooLarge { limit: LIMIT })),
        "{err:?}"
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn public_media_refuses_cleartext_and_userinfo() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    s.add_public_emoji("party.png", b"pixels".to_vec());
    let plain = s.url().join("public_emoji/party.png")?;
    let mut userinfo = plain.clone();
    userinfo
        .set_username("user")
        .and_then(|()| userinfo.set_password(Some("pass")))
        .map_err(|()| "URL cannot carry userinfo")?;
    for (c, url) in [
        (https_client(&s)?, plain.as_str()),
        (client(&s)?, userinfo.as_str()),
        (client(&s)?, "http://cdn.zune.test/party.png"),
        (client(&s)?, "https://user:pass@cdn.zune.test/party.png"),
        (client(&s)?, "/public_emoji/party.png"),
    ] {
        let err = c.fetch_public_media_bytes(url).await.err();
        assert!(
            matches!(err, Some(ApiError::InvalidUrl(_))),
            "{url}: {err:?}"
        );
    }
    assert_eq!(s.request_count(), 0, "a refused URL was requested");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn register_reports_inactive_users_and_other_channels() -> TestResult {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.fixtures.register_overrides = RegisterOverrides {
        realm_non_active_users: Some(vec![json!({"user_id": 20, "full_name": "Gone"})]),
        cross_realm_bots: Some(vec![
            json!({"user_id": 21, "full_name": "Notification Bot", "is_bot": true}),
        ]),
        unsubscribed: Some(vec![
            json!({"stream_id": 30, "name": "left", "is_muted": true, "color": "#ffffff"}),
        ]),
        never_subscribed: Some(vec![json!({"stream_id": 31, "name": "never"})]),
        realm_emoji: Some(vec![
            json!({"id": "7", "name": "old", "source_url": "/e/7.png", "deactivated": true}),
        ]),
    };
    zmock::check(&config)?;
    let s = MockServer::spawn(config).await?;
    let reg = client(&s)?.register(&RegisterRequest::default()).await?;
    let gone = reg.realm_non_active_users.unwrap_or_default();
    assert_eq!((gone[0].user_id, gone[0].full_name.as_str()), (20, "Gone"));
    let bots = reg.cross_realm_bots.unwrap_or_default();
    assert!(bots[0].user_id == 21 && bots[0].is_bot);
    let left = reg.unsubscribed.unwrap_or_default();
    assert_eq!((left[0].stream_id, left[0].name.as_str()), (30, "left"));
    assert!(left[0].is_muted && !left[0].pin_to_top);
    let never = reg.never_subscribed.unwrap_or_default();
    assert_eq!((never[0].stream_id, never[0].name.as_str()), (31, "never"));
    assert_eq!(never[0].color, None);
    let emoji = reg.realm_emoji.unwrap_or_default();
    assert_eq!(emoji.len(), 1);
    assert!(emoji.get("7").is_some_and(|e| e.deactivated));
    s.shutdown().await;

    let s = server(FEATURE_LEVEL_13_5).await?;
    let reg = client(&s)?.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.realm_non_active_users, Some(Vec::new()));
    assert_eq!(reg.never_subscribed, Some(Vec::new()));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn gateway_faults_look_like_a_proxy() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.push_fault(Fault::GatewayStatus(401));
    let err = c.get_events_now(&queue, last).await.err();
    assert!(
        matches!(err, Some(ApiError::ProxyUnauthorized)),
        "got {err:?}"
    );
    s.push_fault(Fault::Status(401));
    let err = c.get_events_now(&queue, last).await.err();
    assert!(matches!(err, Some(ApiError::Unauthorized)), "got {err:?}");
    s.push_fault(Fault::Redirect {
        location: "https://login.zune.test/?next=SECRETNEXT".to_owned(),
    });
    let err = c.get_events_now(&queue, last).await.err();
    assert!(
        matches!(err, Some(ApiError::Redirect { status: 302 })),
        "got {err:?}"
    );
    assert!(!format!("{err:?}").contains("SECRETNEXT"));
    // The queue is still there, and an empty one answers without waiting.
    let started = Instant::now();
    assert!(c.get_events_now(&queue, last).await?.events.is_empty());
    assert!(started.elapsed() < Duration::from_secs(1));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn restart_and_directory_helpers_queue_events_that_zapi_parses() -> TestResult {
    use zapi::{RealmUserEvent, StreamChange, StreamEvent};

    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.inject_restart();
    s.add_realm_user(40, "New Person", false);
    s.rename_realm_user(40, "Renamed Person");
    s.set_realm_user_active(40, false);
    s.remove_realm_user(40, "Renamed Person");
    s.create_channel(50, "design");
    s.update_channel(50, "design", "name", json!("Design"));
    s.update_channel(50, "Design", "is_archived", json!(true));
    s.delete_channel(50);
    let events = c.get_events(&queue, last, POLL).await?.events;
    assert_eq!(events.len(), 9);
    assert!(
        matches!(&events[0].event, ZulipEvent::Restart(raw) if raw.fields["zulip_feature_level"] == 517)
    );
    let users: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.event {
            ZulipEvent::RealmUser(raw) => raw.parse_realm_user(),
            _ => None,
        })
        .collect();
    assert!(
        matches!(&users[..], [
            RealmUserEvent::Add(added),
            RealmUserEvent::Update(renamed),
            RealmUserEvent::Update(deactivated),
            RealmUserEvent::Remove { user_id: 40 },
        ] if added.full_name == "New Person"
            && renamed.full_name.as_deref() == Some("Renamed Person")
            && renamed.is_active.is_none()
            && deactivated.is_active == Some(false)),
        "{users:?}"
    );
    let channels: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.event {
            ZulipEvent::Stream(raw) => raw.parse_stream(),
            _ => None,
        })
        .collect();
    assert!(
        matches!(&channels[..], [
            StreamEvent::Create(created),
            StreamEvent::Update { stream_id: 50, change: StreamChange::Name(name) },
            StreamEvent::Update { stream_id: 50, change: StreamChange::Archived(true) },
            StreamEvent::Delete(deleted),
        ] if created[0].name == "design" && name == "Design" && deleted == &[50]),
        "{channels:?}"
    );
    s.shutdown().await;
    Ok(())
}

fn seen(active: Option<i64>, idle: Option<i64>) -> UserPresenceDto {
    UserPresenceDto {
        active_timestamp: active,
        idle_timestamp: idle,
    }
}

fn presence_request(last_update_id: Option<i64>) -> UpdatePresenceRequest {
    UpdatePresenceRequest {
        status: PresenceStatusParam::Active,
        ping_only: false,
        new_user_input: true,
        last_update_id,
        history_limit_days: None,
    }
}

fn presence_ids(resp: &UpdatePresenceResponse) -> Vec<&str> {
    resp.presences.keys().map(String::as_str).collect()
}

#[tokio::test]
async fn presence_answers_everything_first_and_then_what_changed() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.set_presence(11, seen(Some(100), Some(150)));
    s.set_presence(12, seen(None, Some(90)));

    let all = c.update_presence(&presence_request(Some(-1))).await?;
    assert_eq!(presence_ids(&all), ["10", "11", "12"], "the user included");
    assert_eq!(all.presences["11"], seen(Some(100), Some(150)));
    assert_eq!(all.presence_last_update_id, Some(3));
    let server_now = all.server_timestamp.ok_or("no server_timestamp")?;
    let me = all.presences["10"];
    assert!(me.active_timestamp.is_some() && me.active_timestamp == me.idle_timestamp);
    assert!((server_now - me.active_timestamp.unwrap_or(0) as f64).abs() < 5.0);
    let omitted = c.update_presence(&presence_request(None)).await?;
    assert_eq!(presence_ids(&omitted), ["10", "11", "12"]);

    let seen_until = s.set_presence(11, seen(Some(200), Some(200)));
    assert_eq!(seen_until, 5, "after two seeds and two requests");
    let changed = c
        .update_presence(&presence_request(all.presence_last_update_id))
        .await?;
    assert_eq!(presence_ids(&changed), ["10", "11"]);
    assert_eq!(changed.presences["11"], seen(Some(200), Some(200)));
    let idle = c
        .update_presence(&UpdatePresenceRequest {
            status: PresenceStatusParam::Idle,
            new_user_input: false,
            ..presence_request(changed.presence_last_update_id)
        })
        .await?;
    assert_eq!(presence_ids(&idle), ["10"], "nobody else changed");

    let asked: Vec<_> = s
        .presence_requests()
        .into_iter()
        .map(|r| (r.status, r.new_user_input, r.last_update_id))
        .collect();
    assert_eq!(
        asked,
        [
            ("active".to_owned(), true, Some(-1)),
            ("active".to_owned(), true, None),
            ("active".to_owned(), true, Some(3)),
            ("idle".to_owned(), false, Some(6)),
        ]
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_presence_ping_returns_nothing_but_counts_as_activity() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.set_presence(11, seen(Some(100), Some(150)));
    let ping = UpdatePresenceRequest {
        ping_only: true,
        ..presence_request(Some(-1))
    };
    assert_eq!(
        c.update_presence(&ping).await?,
        UpdatePresenceResponse::default()
    );
    let after = c.update_presence(&presence_request(Some(1))).await?;
    assert_eq!(presence_ids(&after), ["10"]);
    let err = wrong_key_client(&s)?.update_presence(&ping).await.err();
    assert!(matches!(err, Some(ApiError::Unauthorized)), "{err:?}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn register_reports_presence_settings_and_what_was_seeded() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.server_presence_offline_threshold_seconds, Some(200));
    assert_eq!(reg.server_presence_ping_interval_seconds, Some(60));
    assert_eq!(reg.realm_presence_disabled, Some(false));
    assert_eq!((reg.presences, reg.presence_last_update_id), (None, None));
    s.set_presence(11, seen(Some(100), None));
    s.set_realm_presence_disabled(true);
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.realm_presence_disabled, Some(true));
    assert_eq!(reg.presence_last_update_id, Some(1));
    assert!(reg.server_timestamp.is_some());
    let presences = reg.presences.ok_or("no presences")?;
    assert_eq!(presences["11"], seen(Some(100), None));
    s.shutdown().await;

    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.server_presence_offline_threshold_seconds = Some(140);
    config.server_presence_ping_interval_seconds = Some(50);
    let s = MockServer::spawn(config).await?;
    let reg = client(&s)?.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.server_presence_offline_threshold_seconds, Some(140));
    assert_eq!(reg.server_presence_ping_interval_seconds, Some(50));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn presence_events_take_the_form_of_the_feature_level() -> TestResult {
    for (level, has_server_time) in [(FEATURE_LEVEL_13_5, false), (FEATURE_LEVEL_9_0, true)] {
        let s = server(level).await?;
        let c = client(&s)?;
        let (queue, last) = register_queue(&c).await?;
        s.send_presence_as(11, seen(Some(100), Some(150)));
        let events = c.get_events(&queue, last, POLL).await?.events;
        let [ZulipEvent::Presence(raw)] = &events.iter().map(|e| &e.event).collect::<Vec<_>>()[..]
        else {
            return Err(format!("{events:?}").into());
        };
        let event = raw.parse_presence().ok_or("did not parse")?;
        assert_eq!(event.entries, [(11, seen(Some(100), Some(150)))], "{level}");
        assert_eq!(event.server_timestamp.is_some(), has_server_time, "{level}");
        s.shutdown().await;
    }
    Ok(())
}

fn subscription_events(events: &[zapi::ZulipEventEnvelope]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.event {
            ZulipEvent::Subscription {
                op,
                stream_id,
                property,
                value,
                subscriptions,
                ..
            } => Some(match (stream_id, property, value) {
                (Some(id), Some(property), Some(value)) => format!("{op} {id} {property}={value}"),
                _ => {
                    let ids: Vec<u64> = subscriptions.iter().map(|s| s.stream_id).collect();
                    format!("{op} {ids:?}")
                }
            }),
            _ => None,
        })
        .collect()
}

/// The IDs in the three Channel lists of a new registration.
async fn channel_lists(c: &ZulipClient) -> Result<[Vec<u64>; 3], ApiError> {
    let reg = c.register(&RegisterRequest::default()).await?;
    Ok([reg.subscriptions, reg.unsubscribed, reg.never_subscribed]
        .map(|list| list.iter().flatten().map(|s| s.stream_id).collect()))
}

#[tokio::test]
async fn subscribing_and_unsubscribing_move_the_channel_and_queue_events() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    s.add_channel(30, "design", "Pixels", false);
    s.add_channel(31, "secret", "", true);
    assert_eq!(channel_lists(&c).await?, [vec![5], vec![], vec![30, 31]]);

    c.subscribe_channel("design").await?;
    c.subscribe_channel("Design").await?;
    assert_eq!(channel_lists(&c).await?, [vec![5, 30], vec![], vec![31]]);
    c.unsubscribe_channel("design").await?;
    c.unsubscribe_channel("design").await?;
    assert_eq!(channel_lists(&c).await?, [vec![5], vec![30], vec![31]]);
    c.subscribe_channel("design").await?;
    let reg = c.register(&RegisterRequest::default()).await?;
    let subscriptions = reg.subscriptions.unwrap_or_default();
    let design = subscriptions
        .iter()
        .find(|c| c.stream_id == 30)
        .ok_or("not subscribed")?;
    assert_eq!(design.description, "Pixels");
    assert!(!design.invite_only && !design.is_muted);

    for refused in [
        c.subscribe_channel("secret").await,
        c.subscribe_channel("nowhere").await,
        c.unsubscribe_channel("nowhere").await,
    ] {
        assert!(
            matches!(refused, Err(ApiError::Http { status: 400, .. })),
            "{refused:?}"
        );
    }
    let events = c.get_events(&queue, last, POLL).await?.events;
    assert_eq!(
        subscription_events(&events),
        ["add [30]", "remove [30]", "add [30]"],
        "a repeated request queues nothing"
    );
    let err = wrong_key_client(&s)?.subscribe_channel("design").await;
    assert!(matches!(err, Err(ApiError::Unauthorized)), "{err:?}");
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn created_renamed_and_deleted_channels_change_the_lists() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    s.create_channel(30, "design");
    s.update_channel(30, "design", "name", json!("art"));
    s.update_channel(404, "nowhere", "name", json!("somewhere"));
    assert_eq!(channel_lists(&c).await?, [vec![5], vec![], vec![30]]);
    assert!(c.subscribe_channel("design").await.is_err(), "the old name");
    c.subscribe_channel("art").await?;
    s.update_channel(30, "art", "description", json!("Pixels"));
    let reg = c.register(&RegisterRequest::default()).await?;
    let subscriptions = reg.subscriptions.unwrap_or_default();
    let art = subscriptions.iter().find(|c| c.stream_id == 30);
    let art = art.map(|c| (c.name.as_str(), c.description.as_str()));
    assert_eq!(art, Some(("art", "Pixels")));
    s.delete_channel(30);
    assert_eq!(channel_lists(&c).await?, [vec![5], vec![], vec![]]);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn muting_a_channel_queues_both_events_and_lasts() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    let muted = |reg: zapi::RegisterResponse| {
        let count = reg.unread_msgs.map(|u| u.count);
        (reg.subscriptions.is_some_and(|c| c[0].is_muted), count)
    };
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(muted(reg), (false, Some(1)));

    c.set_channel_muted(5, true).await?;
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(muted(reg), (true, Some(0)));
    c.set_channel_muted(5, false).await?;
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(muted(reg), (false, Some(1)));

    let err = c.set_channel_muted(404, true).await;
    assert!(
        matches!(err, Err(ApiError::Http { status: 400, .. })),
        "{err:?}"
    );
    let events = c.get_events(&queue, last, POLL).await?.events;
    assert_eq!(
        subscription_events(&events),
        [
            "update 5 is_muted=true",
            "update 5 in_home_view=false",
            "update 5 is_muted=false",
            "update 5 in_home_view=true",
        ]
    );
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn the_organization_icon_is_reported_and_changes_with_an_event() -> TestResult {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.realm_icon_url = Some("/user_avatars/2/realm/icon.png".to_owned());
    config.realm_icon_source = Some("U".to_owned());
    let s = MockServer::spawn(config).await?;
    let c = client(&s)?;
    let icon = |reg: zapi::RegisterResponse| (reg.realm_icon_url, reg.realm_icon_source);
    let some = |url: &str, source: &str| (Some(url.to_owned()), Some(source.to_owned()));
    let reg = c.register(&RegisterRequest::default()).await?;
    let (queue, last) = (reg.queue_id.clone(), reg.last_event_id);
    assert_eq!(icon(reg), some("/user_avatars/2/realm/icon.png", "U"));
    let settings = ZulipClient::fetch_server_settings(&s.url()).await?;
    assert_eq!(
        settings.realm_icon.as_deref(),
        Some("/user_avatars/2/realm/icon.png")
    );

    s.set_realm_icon("https://secure.gravatar.com/avatar/ab", "G");
    let events = c.get_events(&queue, last, POLL).await?.events;
    let [ZulipEvent::Realm(raw)] = &events.iter().map(|e| &e.event).collect::<Vec<_>>()[..] else {
        return Err(format!("{events:?}").into());
    };
    let update = raw.parse_realm_icon().ok_or("did not parse")?;
    assert_eq!(update.icon_url, "https://secure.gravatar.com/avatar/ab");
    assert_eq!(update.icon_source, "G");
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(
        icon(reg),
        some("https://secure.gravatar.com/avatar/ab", "G")
    );
    s.shutdown().await;

    let s = server(FEATURE_LEVEL_13_5).await?;
    let reg = client(&s)?.register(&RegisterRequest::default()).await?;
    assert_eq!(icon(reg), (None, None));
    s.shutdown().await;
    Ok(())
}

const AVATAR_PATH: &str = "/api/v1/users/me/avatar";

/// The mock user's avatar in `realm_users` of a fresh registration.
async fn registered_avatar(c: &ZulipClient, me: u64) -> Result<Option<String>, ApiError> {
    let reg = c.register(&RegisterRequest::default()).await?;
    let users = reg.realm_users.unwrap_or_default();
    let user = users.into_iter().find(|u| u.user_id == me);
    Ok(user.and_then(|u| u.avatar_url))
}

/// Waits for the next `realm_user` update of an avatar and returns the URL in it.
async fn avatar_event(
    c: &ZulipClient,
    queue: &mut (String, i64),
) -> Result<String, Box<dyn Error>> {
    let resp = c.get_events(&queue.0, queue.1, POLL).await?;
    for e in resp.events {
        queue.1 = queue.1.max(e.id);
        if let ZulipEvent::RealmUser(raw) = &e.event
            && let Some(url) = raw.fields["person"]["avatar_url"].as_str()
        {
            return Ok(url.to_owned());
        }
    }
    Err("no avatar event".into())
}

#[tokio::test]
async fn a_profile_picture_is_uploaded_replaced_and_removed() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let me = MockConfig::new(FEATURE_LEVEL_13_5).user_id;
    let mut queue = register_queue(&c).await?;

    // Bytes that would end a carelessly built body early.
    let mut png = b"\x89PNG\r\n\x1a\n\xff\x00".to_vec();
    png.extend_from_slice(b"\r\n--not-a-boundary--\r\n");
    let first = c.upload_avatar("avatar.png", png.clone()).await?;
    let first = first.avatar_url.ok_or("no URL")?;
    assert_eq!(
        s.uploaded_avatar(),
        Some(("avatar.png".to_owned(), png.clone()))
    );
    assert_eq!(c.fetch_authorized_bytes(&first).await?, png);
    assert_eq!(avatar_event(&c, &mut queue).await?, first);
    assert_eq!(registered_avatar(&c, me).await?.as_deref(), Some(&*first));

    let second = c.upload_avatar("avatar.gif", b"GIF89a".to_vec()).await?;
    let second = second.avatar_url.ok_or("no URL")?;
    assert_ne!(first, second, "a new picture has a new URL");
    assert_eq!(avatar_event(&c, &mut queue).await?, second);

    let removed = c.delete_avatar().await?.avatar_url.ok_or("no URL")?;
    assert!(zapi::is_gravatar_url(&removed), "{removed}");
    assert_eq!(s.uploaded_avatar(), None);
    assert_eq!(avatar_event(&c, &mut queue).await?, removed);
    // `client_gravatar` leaves the generated picture to the client.
    assert_eq!(registered_avatar(&c, me).await?, None);

    // Nothing is left to remove, and the answer stays the same.
    assert_eq!(c.delete_avatar().await?.avatar_url, Some(removed));
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_refused_profile_picture_changes_nothing() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let refused = |r: Result<zapi::AvatarResponse, ApiError>| match r {
        Ok(_) => Err("accepted"),
        Err(err) => Ok(err.to_string()),
    };
    let err = refused(c.upload_avatar("notes.txt", b"text".to_vec()).await)?;
    assert!(err.contains("Invalid image format"), "{err}");
    let big = vec![0; 5 * 1024 * 1024 + 1];
    let err = refused(c.upload_avatar("avatar.png", big).await)?;
    assert!(err.contains("larger than the allowed limit"), "{err}");
    assert_eq!(s.uploaded_avatar(), None);

    assert!(wrong_key_client(&s)?.delete_avatar().await.is_err());
    let (status, _) = raw_request(&s, "POST", AVATAR_PATH, "a=b").await?;
    assert_eq!(status, 400);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_organization_can_turn_profile_picture_changes_off_and_on() -> TestResult {
    let mut config = MockConfig::new(FEATURE_LEVEL_13_5);
    config.realm_avatar_changes_disabled = true;
    let s = MockServer::spawn(config).await?;
    let c = client(&s)?;
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.realm_avatar_changes_disabled, Some(true));
    for result in [
        c.upload_avatar("avatar.png", vec![1]).await,
        c.delete_avatar().await,
    ] {
        let Err(ApiError::Http { message, .. }) = result else {
            return Err("not refused".into());
        };
        assert!(message.contains("disabled"), "{message}");
    }

    s.set_avatar_changes_disabled(false);
    let resp = c.get_events(&reg.queue_id, reg.last_event_id, POLL).await?;
    let disabled = resp.events.iter().find_map(|e| match &e.event {
        ZulipEvent::Realm(raw) => raw.parse_realm_avatar_changes_disabled(),
        _ => None,
    });
    assert_eq!(disabled, Some(false));
    c.upload_avatar("avatar.png", vec![1]).await?;
    s.shutdown().await;
    Ok(())
}

fn keyed(content: &str, key: Option<&str>) -> SendMessageRequest {
    SendMessageRequest {
        to: MessageDestination::Channel {
            channel_id: 5,
            topic: "welcome".to_owned(),
        },
        content: content.to_owned(),
        queue_id: None,
        local_id: None,
        read_by_sender: None,
        idempotency_key: key.map(str::to_owned),
    }
}

#[tokio::test]
async fn a_repeated_idempotency_key_gets_the_first_answer_from_529_on() -> TestResult {
    let key = "6f0a2f1e-1c1d-4f4e-9d5a-0123456789ab";
    for (level, copies) in [(528, 2), (529, 1)] {
        let s = server(level).await?;
        let c = client(&s)?;
        let (queue, last) = register_queue(&c).await?;
        // The message is sent, and only the answer is lost.
        s.push_fault_for("/api/v1/messages", Fault::LoseAnswer);
        let lost = c.send_message(&keyed("once", Some(key))).await.err();
        assert!(matches!(lost, Some(ApiError::Transport(_))), "{lost:?}");
        assert_eq!(s.sent_contents(), ["once"]);

        c.send_message(&keyed("once", Some(key))).await?;
        assert_eq!(s.sent_contents().len(), copies, "level {level}");
        let events = c.get_events(&queue, last, POLL).await?;
        assert_eq!(events.events.len(), copies, "level {level}");
        let requests = s.send_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|r| r.idempotency_key.as_deref() == Some(key))
        );
        s.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn different_or_missing_idempotency_keys_send_again_and_bad_ones_are_refused() -> TestResult {
    let s = server(529).await?;
    let c = client(&s)?;
    for key in [
        None,
        None,
        Some("6f0a2f1e-1c1d-4f4e-9d5a-0123456789ab"),
        Some("6f0a2f1e-1c1d-4f4e-9d5a-0123456789ac"),
    ] {
        c.send_message(&keyed("hi", key)).await?;
    }
    assert_eq!(s.sent_contents().len(), 4);
    let refused = c.send_message(&keyed("hi", Some("not-a-uuid"))).await.err();
    assert!(
        matches!(&refused, Some(ApiError::Http { status: 400, code: Some(code), .. })
            if code == "INVALID_IDEMPOTENCY_KEY"),
        "{refused:?}"
    );
    assert_eq!(s.sent_contents().len(), 4);
    s.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn presence_setting_and_status_change_as_on_zulip() -> TestResult {
    let s = server(FEATURE_LEVEL_13_5).await?;
    let c = client(&s)?;
    let (queue, last) = register_queue(&c).await?;
    c.set_presence_enabled(false).await?;
    let status = zapi::UserStatusDto {
        status_text: "Commuting".to_owned(),
        emoji_name: "bus".to_owned(),
        emoji_code: "1f68c".to_owned(),
        reaction_type: "unicode_emoji".to_owned(),
    };
    c.update_user_status(&status).await?;
    let events = c.get_events(&queue, last, POLL).await?.events;
    let [
        ZulipEvent::UserSettings(setting),
        ZulipEvent::UserStatus(changed),
    ] = &events.iter().map(|e| &e.event).collect::<Vec<_>>()[..]
    else {
        return Err(format!("{events:?}").into());
    };
    assert_eq!(setting.parse_user_settings_presence_enabled(), Some(false));
    let changed = changed.parse_user_status(|_| zapi::UserStatusDto::default());
    let me = MockConfig::default().user_id;
    assert_eq!(changed, Some((me, status.clone())));

    let reg = c.register(&RegisterRequest::default()).await?;
    let hidden = reg.user_settings.and_then(|s| s.presence_enabled);
    assert_eq!(hidden, Some(false));
    let statuses = reg.user_status.ok_or("no statuses")?;
    assert_eq!(statuses.get(&me.to_string()), Some(&status));

    // Reports of an invisible user say nothing about them.
    let answer = c.update_presence(&presence_request(None)).await?;
    assert!(!presence_ids(&answer).contains(&me.to_string().as_str()));

    c.update_user_status(&zapi::UserStatusDto::default())
        .await?;
    let reg = c.register(&RegisterRequest::default()).await?;
    assert_eq!(reg.user_status, None);
    s.shutdown().await;
    Ok(())
}
