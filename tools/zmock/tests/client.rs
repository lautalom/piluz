//! End-to-end tests: `zapi::ZulipClient` against `MockServer`.

use std::error::Error;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zapi::{
    Anchor, ApiError, Credentials, FlagOp, GetMessagesQuery, MessageDestination, NarrowTerm,
    RegisterRequest, SecretString, SendMessageRequest, ZulipClient, ZulipEvent,
};
use zmock::{
    FEATURE_LEVEL_8_0, FEATURE_LEVEL_9_0, FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer,
    channel_message,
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
    let url = s.url();
    let c = ZulipClient::anonymous(url)?;
    c.server_settings().await?;
    s.shutdown().await;
    let err = c.server_settings().await.err();
    assert!(matches!(err, Some(ApiError::Transport(_))), "got {err:?}");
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
    assert!(matches!(err, Some(ApiError::InvalidUrl(_))), "got {err:?}");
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
