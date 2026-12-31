//! What `Send` and `FindSent` tell the outbox: the `local_id` on the message's event, the
//! idempotency key for servers that honour one, and whether a message that got no answer was sent.

mod common;

use std::error::Error;

use common::{MockHarness, TestResult};
use zapi::{
    GetMessagesQuery, IDEMPOTENCY_KEY_FEATURE_LEVEL, MessageDestination, NarrowTerm,
    SendMessageRequest, ZulipEvent,
};
use zmock::{FEATURE_LEVEL_13_5, Fault};
use zmodel::{AccountId, AccountRequest, AccountResponse, MessageId, SendFailure, SentLookup};
use zsync::{SyncCommand, SyncSignal};

const CHANNEL: u64 = 5;
const KEY: &str = "4c1b6d2e-7a51-4c5e-9d4f-0b8f3b2a6c11";

async fn harness(feature_level: u32) -> Result<MockHarness, Box<dyn Error>> {
    MockHarness::connected_at(AccountId("acct-outbox".to_owned()), feature_level).await
}

fn send(local_id: &str, content: &str) -> SyncCommand {
    SyncCommand::Request(AccountRequest::SendMessage {
        request: SendMessageRequest {
            to: MessageDestination::Channel {
                channel_id: CHANNEL,
                topic: "outbox".to_owned(),
            },
            content: content.to_owned(),
            queue_id: None,
            local_id: Some(local_id.to_owned()),
            read_by_sender: Some(true),
            idempotency_key: Some(KEY.to_owned()),
        },
    })
}

/// The results for `local_id`, once there are `n`.
async fn results(
    h: &MockHarness,
    local_id: &str,
    n: usize,
) -> Result<Vec<Result<MessageId, SendFailure>>, Box<dyn Error>> {
    h.rec
        .wait_until("SendFinished", |s| {
            let found: Vec<_> = s
                .iter()
                .filter_map(|sig| match sig {
                    SyncSignal::Response(AccountResponse::SendFinished {
                        local_id: id,
                        result,
                    }) if id == local_id => Some(result.clone()),
                    _ => None,
                })
                .collect();
            (found.len() >= n).then_some(found)
        })
        .await
}

async fn sent_id(h: &MockHarness, local_id: &str) -> Result<MessageId, Box<dyn Error>> {
    match results(h, local_id, 1).await?.pop() {
        Some(Ok(id)) => Ok(id),
        other => Err(format!("{other:?}").into()),
    }
}

#[tokio::test]
async fn the_event_of_a_sent_message_names_its_local_id() -> TestResult {
    let h = harness(FEATURE_LEVEL_13_5).await?;
    h.sup.send(send("local-1", "hello"))?;
    let id = sent_id(&h, "local-1").await?;
    let local_id = h
        .rec
        .wait_until("message event", |s| {
            s.iter().find_map(|sig| match sig {
                SyncSignal::Event(e) => match &e.event {
                    ZulipEvent::Message {
                        message,
                        local_message_id,
                        ..
                    } if message.id == id.0 => Some(local_message_id.clone()),
                    _ => None,
                },
                _ => None,
            })
        })
        .await?;
    assert_eq!(local_id.as_deref(), Some("local-1"));
    let requests = h.server.send_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].queue_id, h.server.live_queues().pop());
    h.finish().await
}

#[tokio::test]
async fn only_servers_that_honour_the_key_get_it() -> TestResult {
    for (level, expected) in [
        (FEATURE_LEVEL_13_5, None),
        (IDEMPOTENCY_KEY_FEATURE_LEVEL - 1, None),
        (IDEMPOTENCY_KEY_FEATURE_LEVEL, Some(KEY)),
    ] {
        let h = harness(level).await?;
        h.sup.send(send("local-1", "hello"))?;
        sent_id(&h, "local-1").await?;
        let keys: Vec<_> = h
            .server
            .send_requests()
            .into_iter()
            .map(|r| r.idempotency_key)
            .collect();
        assert_eq!(keys, [expected.map(str::to_owned)], "level {level}");
        h.finish().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_lost_answer_is_unknown_and_the_same_key_finds_the_same_message() -> TestResult {
    let h = harness(IDEMPOTENCY_KEY_FEATURE_LEVEL).await?;
    h.server.push_send_fault(Fault::LoseAnswer);
    h.sup.send(send("local-1", "only once"))?;
    let first = results(&h, "local-1", 1).await?;
    assert!(
        matches!(first.as_slice(), [Err(SendFailure::Unknown { .. })]),
        "{first:?}"
    );
    h.sup.send(send("local-1", "only once"))?;
    let both = results(&h, "local-1", 2).await?;
    assert!(both[1].is_ok(), "{both:?}");
    assert_eq!(h.server.sent_contents(), ["only once"]);
    h.finish().await
}

#[tokio::test]
async fn each_answer_says_whether_the_message_can_be_there() -> TestResult {
    let h = harness(FEATURE_LEVEL_13_5).await?;
    for (n, (fault, kind)) in [
        (Fault::Status(400), "refused"),
        (Fault::Status(403), "refused"),
        (Fault::Status(408), "unknown"),
        (Fault::Status(500), "unknown"),
        (Fault::GatewayStatus(502), "unknown"),
        (Fault::GatewayStatus(401), "not sent"),
        (Fault::DropConnection, "unknown"),
    ]
    .into_iter()
    .enumerate()
    {
        let what = format!("{fault:?}");
        h.server.push_send_fault(fault);
        let local_id = format!("local-{n}");
        h.sup.send(send(&local_id, "never stored"))?;
        let result = results(&h, &local_id, 1).await?.pop();
        let actual = match &result {
            Some(Err(SendFailure::NotSent { .. })) => "not sent",
            Some(Err(SendFailure::Unknown { .. })) => "unknown",
            Some(Err(SendFailure::Refused { .. })) => "refused",
            Some(Ok(_)) | None => "sent",
        };
        assert_eq!(actual, kind, "{what}: {result:?}");
    }
    assert!(h.server.sent_contents().is_empty());
    h.finish().await
}

#[tokio::test]
async fn a_message_whose_answer_was_lost_can_be_looked_up() -> TestResult {
    let h = harness(FEATURE_LEVEL_13_5).await?;
    let before = h
        .server
        .post_as(11, "Mock Friend", CHANNEL, "outbox", "<p>x</p>", &[]);
    h.server.push_send_fault(Fault::LoseAnswer);
    h.sup.send(send("local-1", "**did** it arrive?"))?;
    results(&h, "local-1", 1).await?;

    let lookup = |local_id: &str, content: &str| {
        SyncCommand::Request(AccountRequest::FindSent {
            lookup: SentLookup {
                local_id: local_id.to_owned(),
                query: GetMessagesQuery {
                    apply_markdown: false,
                    ..GetMessagesQuery::newest(
                        vec![NarrowTerm::channel(CHANNEL), NarrowTerm::topic("outbox")],
                        50,
                    )
                },
                content: content.to_owned(),
                after_id: Some(MessageId(before)),
                sent_at: 0,
            },
        })
    };
    h.sup.send(lookup("local-1", "**did** it arrive?"))?;
    h.sup.send(lookup("local-2", "something else"))?;
    let found = |local_id: &'static str| {
        h.rec.wait_until("SentLookedUp", move |s| {
            s.iter().find_map(|sig| match sig {
                SyncSignal::Response(AccountResponse::SentLookedUp {
                    local_id: id,
                    result,
                }) if id == local_id => Some(result.clone()),
                _ => None,
            })
        })
    };
    let there = found("local-1").await??;
    assert!(there.is_some_and(|id| id.0 > before), "{there:?}");
    assert_eq!(found("local-2").await??, None);
    h.finish().await
}
