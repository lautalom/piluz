//! Write commands (`Send`, `FetchRawMessage`, `EditMessage`, `DeleteMessage`,
//! `ToggleReaction`, `UploadFile`, `UploadAvatar`, `ResetAvatar`, `SetTyping`) against `zmock`, the
//! queue-expiry race that must not abort an in-flight write, and `Debug` redaction of write commands and results.

mod common;

use common::{MockHarness, TestResult};
use std::error::Error;
use std::time::{Duration, Instant};

use zapi::{
    GetMessagesQuery, MessageDestination, NarrowTerm, ReactionRequest, SendMessageRequest,
    TypingOp, TypingRequest, UpdateMessageRequest, ZulipEvent,
};
use zmock::Fault;
use zmodel::{
    AccountId, AccountRequest, AccountResponse, AvatarError, ChannelId, ConversationKey,
    DeleteFailure, DraftKey, MessageId, OwnUpdateError, SendFailure, UserStatus,
};
use zsync::{SyncCommand, SyncSignal};

const CHANNEL: u64 = 5;
const FRIEND: u64 = 11;
const TOPIC: &str = "writes";

fn account() -> AccountId {
    AccountId("acct-writes".to_owned())
}

struct Harness(MockHarness);

impl std::ops::Deref for Harness {
    type Target = MockHarness;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Harness {
    /// Starts a mock server and a supervisor, and waits until the queue is connected.
    async fn connected() -> Result<Self, Box<dyn Error>> {
        Ok(Self(MockHarness::connected(account()).await?))
    }

    fn send(&self, command: SyncCommand) -> TestResult {
        self.sup.send(command)?;
        Ok(())
    }

    /// Stops the supervisor, drains every signal, and asserts that none was an error.
    async fn finish(self) -> TestResult {
        self.0.finish().await
    }

    /// Sends a channel message through the supervisor and returns its ID.
    async fn send_message(
        &self,
        local_id: &str,
        content: &str,
    ) -> Result<MessageId, Box<dyn Error>> {
        self.send(SyncCommand::Request(AccountRequest::SendMessage {
            request: channel_request(local_id, content),
        }))?;
        let result = self.wait_send(local_id).await?;
        result.map_err(|failure| format!("{failure:?}").into())
    }

    async fn wait_send(
        &self,
        local_id: &str,
    ) -> Result<Result<MessageId, SendFailure>, Box<dyn Error>> {
        self.rec
            .wait_until("SendFinished", |s| {
                s.iter().find_map(|sig| match sig {
                    SyncSignal::Response(AccountResponse::SendFinished {
                        local_id: id,
                        result,
                    }) if id == local_id => Some(result.clone()),
                    _ => None,
                })
            })
            .await
    }

    /// Waits for the first signal `pick` accepts.
    async fn wait_for<T>(
        &self,
        what: &str,
        mut pick: impl FnMut(&SyncSignal) -> Option<T>,
    ) -> Result<T, Box<dyn Error>> {
        self.rec
            .wait_until(what, |s| s.iter().find_map(&mut pick))
            .await
    }
}

fn draft_key(topic: &str) -> DraftKey {
    DraftKey::Conversation(ConversationKey::channel_topic(ChannelId(CHANNEL), topic))
}

fn channel_request(local_id: &str, content: &str) -> SendMessageRequest {
    SendMessageRequest {
        to: MessageDestination::Channel {
            channel_id: CHANNEL,
            topic: TOPIC.to_owned(),
        },
        content: content.to_owned(),
        queue_id: None,
        local_id: Some(local_id.to_owned()),
        read_by_sender: None,
        idempotency_key: None,
    }
}

fn thumbs_up() -> ReactionRequest {
    ReactionRequest {
        emoji_name: "thumbs_up".to_owned(),
        emoji_code: Some("1f44d".to_owned()),
        reaction_type: Some("unicode_emoji".to_owned()),
    }
}

fn edit_content(content: &str) -> UpdateMessageRequest {
    UpdateMessageRequest {
        content: Some(content.to_owned()),
        ..UpdateMessageRequest::default()
    }
}

fn message_event_ids(signals: &[SyncSignal]) -> Vec<u64> {
    signals
        .iter()
        .filter_map(|s| match s {
            SyncSignal::Event(e) => match &e.event {
                ZulipEvent::Message { message, .. } => Some(message.id),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn send_reports_the_message_id_and_the_live_event() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.send_message("l1", "hello from the composer").await?;
    h.rec
        .wait_until("message event", |s| {
            message_event_ids(s).contains(&id.0).then_some(())
        })
        .await?;
    h.finish().await
}

/// A reply has its own signal, so its result never settles a send from the composer.
#[tokio::test]
async fn a_reply_reports_its_conversation_and_no_send() -> TestResult {
    let h = Harness::connected().await?;
    let conversation = ConversationKey::channel_topic(ChannelId(CHANNEL), TOPIC);
    let reply = SyncCommand::Request(AccountRequest::SendReply {
        conversation: conversation.clone(),
        request: channel_request("", "typed into a notification"),
    });
    let results = |signals: &[SyncSignal]| -> Vec<Result<MessageId, String>> {
        let finished = signals.iter().filter_map(|s| match s {
            SyncSignal::Response(AccountResponse::ReplyFinished {
                conversation: c,
                result,
            }) if *c == conversation => Some(result.clone()),
            _ => None,
        });
        finished.collect()
    };
    h.send(reply.clone())?;
    let id = h
        .wait_for("the message event", |s| match s {
            SyncSignal::Event(_) => message_event_ids(std::slice::from_ref(s)).pop(),
            _ => None,
        })
        .await?;
    h.rec
        .wait_until("the first result", |s| {
            (results(s).len() == 1).then_some(())
        })
        .await?;
    h.server
        .push_fault_for("/api/v1/messages", Fault::Status(400));
    h.send(reply)?;
    let both = h
        .rec
        .wait_until("both results", |s| {
            Some(results(s)).filter(|r| r.len() == 2)
        })
        .await?;
    assert_eq!(both[0], Ok(MessageId(id)));
    assert_eq!(both[1], Err("HTTP 400 (MOCK_FAULT)".to_owned()));
    let sends = |s: &&SyncSignal| {
        matches!(
            s,
            SyncSignal::Response(AccountResponse::SendFinished { .. })
        )
    };
    assert_eq!(h.rec.snapshot().iter().filter(sends).count(), 0);
    h.finish().await
}

#[tokio::test]
async fn send_reports_a_server_error() -> TestResult {
    let h = Harness::connected().await?;
    h.server
        .push_fault_for("/api/v1/messages", Fault::Status(500));
    h.send(SyncCommand::Request(AccountRequest::SendMessage {
        request: channel_request("l1", "doomed body text"),
    }))?;
    let result = h.wait_send("l1").await?;
    // The server may have stored the message before it failed.
    let Err(SendFailure::Unknown { error }) = result else {
        return Err(format!("{result:?}").into());
    };
    assert!(error.contains("500"), "{error}");
    assert!(!error.contains("doomed body text"), "{error}");
    h.finish().await
}

#[tokio::test]
async fn raw_message_loads_markdown_and_reports_a_missing_message() -> TestResult {
    let h = Harness::connected().await?;
    let markdown = "**bold** and `code`";
    let id = h.send_message("l1", markdown).await?;

    h.send(SyncCommand::Request(AccountRequest::FetchRawMessage {
        message_id: id,
    }))?;
    let raw = h
        .wait_for("RawMessageLoaded", |s| match s {
            SyncSignal::Response(AccountResponse::RawMessageLoaded { message_id, result })
                if *message_id == id =>
            {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    assert_eq!(raw.as_deref(), Ok(markdown));

    let missing = MessageId(9_999_999);
    h.send(SyncCommand::Request(AccountRequest::FetchRawMessage {
        message_id: missing,
    }))?;
    let raw = h
        .wait_for("RawMessageLoaded for a missing message", |s| match s {
            SyncSignal::Response(AccountResponse::RawMessageLoaded { message_id, result })
                if *message_id == missing =>
            {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    let err = raw.err().ok_or("missing message should fail")?;
    assert!(err.contains("404"), "{err}");
    h.finish().await
}

#[tokio::test]
async fn edit_reports_success_with_a_live_update_and_reports_failure() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.send_message("l1", "first draft").await?;

    h.send(SyncCommand::Request(AccountRequest::EditMessage {
        message_id: id,
        request: edit_content("second draft"),
    }))?;
    let result = h
        .wait_for("EditMessageFinished", |s| match s {
            SyncSignal::Response(AccountResponse::EditMessageFinished { message_id, result })
                if *message_id == id =>
            {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    assert_eq!(result, Ok(()));
    h.wait_for("update_message event", |s| match s {
        SyncSignal::Event(e) => match &e.event {
            ZulipEvent::UpdateMessage {
                message_id: Some(m),
                ..
            } if *m == id.0 => Some(()),
            _ => None,
        },
        _ => None,
    })
    .await?;

    let missing = MessageId(9_999_998);
    h.send(SyncCommand::Request(AccountRequest::EditMessage {
        message_id: missing,
        request: edit_content("never stored text"),
    }))?;
    let result = h
        .wait_for("failed EditMessageFinished", |s| match s {
            SyncSignal::Response(AccountResponse::EditMessageFinished { message_id, result })
                if *message_id == missing =>
            {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    let err = result
        .err()
        .ok_or("editing a missing message should fail")?;
    assert!(!err.contains("never stored text"), "{err}");
    h.finish().await
}

#[tokio::test]
async fn delete_reports_success_with_a_live_delete() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.send_message("l1", "short-lived").await?;

    h.send(SyncCommand::Request(AccountRequest::DeleteMessage {
        message_id: id,
    }))?;
    let result = h
        .wait_for("DeleteMessageFinished", |s| match s {
            SyncSignal::Response(AccountResponse::DeleteMessageFinished { message_id, result })
                if *message_id == id =>
            {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    assert_eq!(result, Ok(()));
    h.wait_for("delete_message event", |s| match s {
        SyncSignal::Event(e) => match &e.event {
            ZulipEvent::DeleteMessage {
                message_ids,
                message_id,
                ..
            } if message_ids.contains(&id.0) || *message_id == Some(id.0) => Some(()),
            _ => None,
        },
        _ => None,
    })
    .await?;
    h.finish().await
}

#[tokio::test]
async fn a_failed_delete_tells_a_refusal_from_a_missing_message() -> TestResult {
    let h = Harness::connected().await?;
    let kept = h.send_message("l1", "stays").await?;
    h.server
        .push_fault_for_method("DELETE", "/api/v1/messages", Fault::BadRequest);

    for (id, refused) in [(kept, true), (MessageId(9_999_999), false)] {
        h.send(SyncCommand::Request(AccountRequest::DeleteMessage {
            message_id: id,
        }))?;
        let result = h
            .wait_for("DeleteMessageFinished", |s| match s {
                SyncSignal::Response(AccountResponse::DeleteMessageFinished {
                    message_id,
                    result,
                }) if *message_id == id => Some(result.clone()),
                _ => None,
            })
            .await?;
        if refused {
            assert!(
                matches!(
                    result,
                    Err(DeleteFailure::Refused {
                        sent_at: Some(_),
                        sender: Some(_),
                        channel: Some(_),
                    })
                ),
                "{result:?}"
            );
        } else {
            assert_eq!(result, Err(DeleteFailure::Gone));
        }
    }
    h.finish().await
}

#[tokio::test]
async fn a_refusal_that_cannot_be_looked_up_is_unexplained() -> TestResult {
    let h = Harness::connected().await?;
    let id = h.send_message("l1", "stays").await?;
    h.server
        .push_fault_for_method("DELETE", "/api/v1/messages", Fault::BadRequest);
    h.server
        .push_fault_for_method("GET", "/api/v1/messages/", Fault::Status(500));
    h.send(SyncCommand::Request(AccountRequest::DeleteMessage {
        message_id: id,
    }))?;
    let result = h
        .wait_for("DeleteMessageFinished", |s| match s {
            SyncSignal::Response(AccountResponse::DeleteMessageFinished { result, .. }) => {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    assert_eq!(result, Err(DeleteFailure::Unexplained));
    h.finish().await
}

#[tokio::test]
async fn reactions_toggle_with_live_events() -> TestResult {
    let h = Harness::connected().await?;
    let id = MessageId(h.server.post_as(
        FRIEND,
        "Mock Friend",
        CHANNEL,
        TOPIC,
        "<p>react to me</p>",
        &[],
    ));

    for (add, op) in [(true, "add"), (false, "remove")] {
        h.send(SyncCommand::Request(AccountRequest::ToggleReaction {
            message_id: id,
            add,
            request: thumbs_up(),
        }))?;
        let finished = h
            .rec
            .wait_until("ReactionFinished", |s| {
                let n = s
                    .iter()
                    .filter(|sig| {
                        matches!(sig, SyncSignal::Response(AccountResponse::ReactionFinished { message_id, .. }) if *message_id == id)
                    })
                    .count();
                let want = if add { 1 } else { 2 };
                (n >= want).then(|| {
                    s.iter()
                        .rev()
                        .find_map(|sig| match sig {
                            SyncSignal::Response(AccountResponse::ReactionFinished {
                                result,
                                ..
                            }) => Some(result.clone()),
                            _ => None,
                        })
                })
                .flatten()
            })
            .await?;
        assert_eq!(finished, Ok(()), "{op}");
        h.wait_for("reaction event", |s| match s {
            SyncSignal::Event(e) => match &e.event {
                ZulipEvent::Reaction {
                    op: o, message_id, ..
                } if o == op && *message_id == id.0 => Some(()),
                _ => None,
            },
            _ => None,
        })
        .await?;
    }
    h.finish().await
}

#[tokio::test]
async fn upload_returns_a_url_that_serves_the_same_bytes() -> TestResult {
    let h = Harness::connected().await?;
    let key = draft_key(TOPIC);
    let filename = "plan.txt".to_owned();
    let bytes: Vec<u8> = b"upload body\x00\xff\r\n--not-a-boundary\r\n".to_vec();

    h.send(SyncCommand::UploadFile {
        key: key.clone(),
        filename: filename.clone(),
        bytes: bytes.clone(),
    })?;
    let (got_name, result) = h
        .wait_for("FileUploaded", |s| match s {
            SyncSignal::FileUploaded {
                key: k,
                filename,
                result,
            } if *k == key => Some((filename.clone(), result.clone())),
            _ => None,
        })
        .await?;
    assert_eq!(got_name, filename);
    let url = result?;
    assert!(url.starts_with("/user_uploads/"), "{url}");

    h.send(SyncCommand::FetchMedia { url: url.clone() })?;
    let fetched = h
        .wait_for("MediaFetched", |s| match s {
            SyncSignal::MediaFetched { url: u, result } if *u == url => Some(result.clone()),
            _ => None,
        })
        .await?;
    assert_eq!(fetched?, bytes);
    h.finish().await
}

#[tokio::test]
async fn upload_errors_do_not_name_the_file() -> TestResult {
    let h = Harness::connected().await?;
    let filename = "quarterly-layoff-plan.pdf";
    for (n, status) in [400u16, 413].into_iter().enumerate() {
        h.server
            .push_fault_for("/api/v1/user_uploads", Fault::Status(status));
        let key = draft_key(&format!("upload-{n}"));
        h.send(SyncCommand::UploadFile {
            key: key.clone(),
            filename: filename.to_owned(),
            bytes: vec![7; 64],
        })?;
        let result = h
            .wait_for("failed FileUploaded", |s| match s {
                SyncSignal::FileUploaded { key: k, result, .. } if *k == key => {
                    Some(result.clone())
                }
                _ => None,
            })
            .await?;
        let err = result.err().ok_or("upload should fail")?;
        assert!(err.contains(&status.to_string()), "{err}");
        assert!(!err.contains("quarterly"), "{err}");
        assert!(!err.contains(".pdf"), "{err}");
    }
    h.finish().await
}

/// The result of the `n`th change of the profile picture, counted from 1.
async fn avatar_result(
    h: &Harness,
    n: usize,
) -> Result<Result<Option<String>, AvatarError>, Box<dyn Error>> {
    h.rec
        .wait_until("AvatarUpdated", |s| {
            s.iter()
                .filter_map(|sig| match sig {
                    SyncSignal::Response(AccountResponse::AvatarUpdated { result, .. }) => {
                        Some(result.clone())
                    }
                    _ => None,
                })
                .nth(n - 1)
        })
        .await
}

fn upload_avatar(bytes: &[u8]) -> SyncCommand {
    SyncCommand::UploadAvatar {
        filename: "avatar.png".to_owned(),
        bytes: bytes.to_vec(),
    }
}

#[tokio::test]
async fn a_profile_picture_change_reports_the_new_url() -> TestResult {
    let h = Harness::connected().await?;
    h.send(upload_avatar(b"\x89PNG\r\n\x1a\npixels"))?;
    let url = avatar_result(&h, 1)
        .await?
        .map_err(|err| format!("{err:?}"))?
        .ok_or("no URL")?;
    assert!(url.starts_with("/user_avatars/"), "{url}");
    let uploaded = h.server.uploaded_avatar().ok_or("nothing uploaded")?;
    assert_eq!(uploaded.0, "avatar.png");
    assert_eq!(uploaded.1, b"\x89PNG\r\n\x1a\npixels");

    h.send(SyncCommand::Request(AccountRequest::ResetAvatar))?;
    let url = avatar_result(&h, 2)
        .await?
        .map_err(|err| format!("{err:?}"))?
        .ok_or("no URL")?;
    assert!(zapi::is_gravatar_url(&url), "{url}");
    assert_eq!(h.server.uploaded_avatar(), None);
    h.finish().await
}

#[tokio::test]
async fn a_failed_profile_picture_change_says_why() -> TestResult {
    let h = Harness::connected().await?;
    h.server
        .push_fault_for("/api/v1/users/me/avatar", Fault::Status(500));
    h.send(upload_avatar(b"pixels"))?;
    let Err(AvatarError::Request(err)) = avatar_result(&h, 1).await? else {
        return Err("should fail with AvatarError::Request".into());
    };
    assert!(err.contains("500") && !err.contains("avatar"), "{err}");

    h.server.set_avatar_changes_disabled(true);
    h.send(SyncCommand::Request(AccountRequest::ResetAvatar))?;
    let Err(AvatarError::Request(err)) = avatar_result(&h, 2).await? else {
        return Err("should fail with AvatarError::Request".into());
    };
    assert!(err.contains("HTTP 400"), "{err}");
    h.finish().await
}

fn is_typing_start(signal: &SyncSignal) -> bool {
    match signal {
        SyncSignal::Event(e) => {
            matches!(&e.event, ZulipEvent::Typing { op, .. } if op == "start")
        }
        _ => false,
    }
}

#[tokio::test]
async fn typing_reaches_the_server_without_blocking_events_or_reporting_errors() -> TestResult {
    let h = Harness::connected().await?;
    let typing = |op| {
        SyncCommand::Request(AccountRequest::SetTyping {
            request: TypingRequest {
                op,
                to: MessageDestination::Channel {
                    channel_id: CHANNEL,
                    topic: TOPIC.to_owned(),
                },
            },
        })
    };

    // The server holds the typing request. A message posted meanwhile must still arrive,
    // before the typing request has been answered.
    let hold = Duration::from_millis(1500);
    h.server
        .push_fault_for("/api/v1/typing", Fault::Delay(hold));
    let sent_at = Instant::now();
    h.send(typing(TypingOp::Start))?;
    h.rec
        .wait_until("typing delay taken", |_| {
            (h.server.pending_faults() == 0).then_some(())
        })
        .await?;
    let during = h.server.post_as(
        FRIEND,
        "Mock Friend",
        CHANNEL,
        TOPIC,
        "<p>during typing</p>",
        &[],
    );
    let signals = h
        .rec
        .wait_until("message while typing is held", |s| {
            message_event_ids(s).contains(&during).then(|| s.to_vec())
        })
        .await?;
    assert!(
        sent_at.elapsed() < hold,
        "the message waited for the typing request"
    );
    assert!(
        !signals.iter().any(is_typing_start),
        "typing was answered before the message arrived"
    );

    // The mock echoes the user's own typing to its queues, so the event proves the held
    // request arrived and the long-poll kept running.
    h.wait_for("typing start event", |s| is_typing_start(s).then_some(()))
        .await?;

    // A failed typing request is logged only.
    h.server
        .push_fault_for("/api/v1/typing", Fault::Status(500));
    h.send(typing(TypingOp::Stop))?;
    h.rec
        .wait_until("typing fault consumed", |_| {
            (h.server.pending_faults() == 0).then_some(())
        })
        .await?;

    // Events still flow after both.
    let posted = h.server.post_as(
        FRIEND,
        "Mock Friend",
        CHANNEL,
        TOPIC,
        "<p>after typing</p>",
        &[],
    );
    h.rec
        .wait_until("message after typing", |s| {
            message_event_ids(s).contains(&posted).then_some(())
        })
        .await?;
    let typing_stops = h
        .rec
        .snapshot()
        .iter()
        .filter(|s| {
            matches!(s, SyncSignal::Event(e) if matches!(&e.event, ZulipEvent::Typing { op, .. } if op == "stop"))
        })
        .count();
    assert_eq!(
        typing_stops, 0,
        "the faulted stop never reached the handler"
    );
    // `finish` shuts down, drains the signals, then asserts that no `SyncSignal::Error` was
    // emitted.
    h.finish().await
}

#[tokio::test]
async fn queue_expiry_aborts_fetches_but_lets_a_send_finish() -> TestResult {
    let h = Harness::connected().await?;
    let delay = Duration::from_millis(1500);
    // Both `GET /messages` (history) and `POST /messages` (send) match this prefix.
    h.server
        .push_fault_for("/api/v1/messages", Fault::Delay(delay));
    h.server
        .push_fault_for("/api/v1/messages", Fault::Delay(delay));

    h.send(SyncCommand::Request(AccountRequest::FetchHistory {
        conversation: ConversationKey::channel_topic(ChannelId(CHANNEL), TOPIC),
        query: GetMessagesQuery::newest(vec![NarrowTerm::channel(CHANNEL)], 20),
    }))?;
    h.send(SyncCommand::Request(AccountRequest::SendMessage {
        request: channel_request("l1", "sent across an expiry"),
    }))?;
    // Both requests are now held by the server.
    h.rec
        .wait_until("both delays taken", |_| {
            (h.server.pending_faults() == 0).then_some(())
        })
        .await?;

    h.server.expire_all_queues();
    let expired_at = h
        .rec
        .wait_until("QueueExpired", |s| {
            s.iter()
                .position(|sig| matches!(sig, SyncSignal::QueueExpired))
        })
        .await?;

    let (finished_at, result) = h
        .rec
        .wait_until("SendFinished", |s| {
            s.iter().enumerate().find_map(|(i, sig)| match sig {
                SyncSignal::Response(AccountResponse::SendFinished { local_id, result })
                    if local_id == "l1" =>
                {
                    Some((i, result.clone()))
                }
                _ => None,
            })
        })
        .await?;
    assert!(
        finished_at > expired_at,
        "the send finished after the expiry"
    );
    let id = result.map_err(|failure| format!("{failure:?}"))?;

    // The history request was delayed as long as the send, so an unaborted fetch would have
    // reported by now. Give it extra time anyway.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let signals = h.rec.snapshot();
    let history = signals
        .iter()
        .filter(|s| {
            matches!(
                s,
                SyncSignal::Response(AccountResponse::HistoryLoaded { .. })
            )
        })
        .count();
    assert_eq!(history, 0, "the stale fetch reported: {signals:?}");

    // The re-registered queue receives the sent message.
    h.rec
        .wait_until("message on the new queue", |s| {
            message_event_ids(s).contains(&id.0).then_some(())
        })
        .await?;
    let registrations = h
        .rec
        .snapshot()
        .iter()
        .filter(|s| matches!(s, SyncSignal::Registered { .. }))
        .count();
    assert_eq!(registrations, 2);
    h.finish().await
}

#[test]
fn debug_omits_bodies_filenames_bytes_and_urls() {
    let body = "SECRETBODY text";
    let markdown = "**SECRETMARKDOWN**";
    let filename = "SECRETFILE.png";
    let file_bytes = b"SECRETBYTES".to_vec();
    let url = "/user_uploads/1/ab/SECRETURL.png";
    let key = draft_key(TOPIC);
    let secret_topic = ConversationKey::channel_topic(ChannelId(CHANNEL), "SECRETTOPIC");

    let commands = [
        SyncCommand::Request(AccountRequest::SendMessage {
            request: channel_request("l1", body),
        }),
        SyncCommand::Request(AccountRequest::EditMessage {
            message_id: MessageId(42),
            request: edit_content(markdown),
        }),
        SyncCommand::UploadFile {
            key: key.clone(),
            filename: filename.to_owned(),
            bytes: file_bytes.clone(),
        },
        SyncCommand::UploadAvatar {
            filename: filename.to_owned(),
            bytes: file_bytes.clone(),
        },
        SyncCommand::Request(AccountRequest::SendReply {
            conversation: secret_topic.clone(),
            request: SendMessageRequest {
                to: MessageDestination::Channel {
                    channel_id: CHANNEL,
                    topic: "SECRETTOPIC".to_owned(),
                },
                ..channel_request("", body)
            },
        }),
    ];
    let signals = [
        SyncSignal::Response(AccountResponse::RawMessageLoaded {
            message_id: MessageId(42),
            result: Ok(markdown.to_owned()),
        }),
        SyncSignal::FileUploaded {
            key: key.clone(),
            filename: filename.to_owned(),
            result: Ok(url.to_owned()),
        },
        SyncSignal::FileUploaded {
            key,
            filename: filename.to_owned(),
            result: Err("HTTP 413 (MOCK_FAULT)".to_owned()),
        },
        SyncSignal::Response(AccountResponse::AvatarUpdated {
            uploaded: true,
            result: Ok(Some("/user_avatars/2/SECRETURL.png".to_owned())),
        }),
        SyncSignal::Response(AccountResponse::ReplyFinished {
            conversation: secret_topic,
            result: Ok(MessageId(42)),
        }),
    ];
    let mut texts: Vec<String> = commands.iter().map(|c| format!("{c:?}")).collect();
    texts.extend(signals.iter().map(|s| format!("{s:?}")));
    let byte_list = format!("{:?}", file_bytes);
    for text in &texts {
        for secret in [
            "SECRETBODY",
            "SECRETTOPIC",
            "SECRETMARKDOWN",
            "SECRETFILE",
            "SECRETBYTES",
            "SECRETURL",
            "user_uploads",
            "user_avatars",
            byte_list.trim_matches(|c| c == '[' || c == ']'),
        ] {
            assert!(!text.contains(secret), "{secret} leaked in {text}");
        }
    }
    assert!(texts[0].contains("content_len"), "{}", texts[0]);
    assert!(texts[2].contains("filename_len"), "{}", texts[2]);
    assert!(texts[2].contains("bytes_len: 11"), "{}", texts[2]);
    assert!(texts[3].contains("bytes_len: 11"), "{}", texts[3]);
    assert!(texts[4].contains("content_len"), "{}", texts[4]);
    assert!(texts[5].contains("raw_content_len"), "{}", texts[5]);
    assert!(texts[6].contains("url_len"), "{}", texts[6]);
    assert!(texts[7].contains("HTTP 413"), "{}", texts[7]);
    assert!(texts[8].contains("has_avatar"), "{}", texts[8]);
    assert!(texts[9].contains("42"), "{}", texts[9]);
}

#[tokio::test]
async fn presence_and_status_changes_reach_the_server_or_say_why_not() -> TestResult {
    let h = Harness::connected().await?;
    let me = zmock::MockConfig::default().user_id;
    let status = UserStatus {
        text: "Commuting".to_owned(),
        emoji: Some(zmodel::StatusEmoji {
            name: "bus".to_owned(),
            code: "1f68c".to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
        }),
    };
    let set = |status: &UserStatus| {
        SyncCommand::Request(AccountRequest::SetStatus {
            status: status.clone(),
        })
    };
    h.send(set(&status))?;
    let answer = |wanted: UserStatus| {
        move |s: &SyncSignal| match s {
            SyncSignal::Response(AccountResponse::StatusUpdated { status, result })
                if *status == wanted =>
            {
                Some(result.clone())
            }
            _ => None,
        }
    };
    let result = h.wait_for("the status", answer(status.clone())).await?;
    assert_eq!(result, Ok(()));
    assert_eq!(UserStatus::from(h.server.user_status(me)), status);

    h.send(SyncCommand::Request(AccountRequest::SetPresenceEnabled {
        enabled: false,
    }))?;
    let result = h
        .wait_for("the setting", |s| match s {
            SyncSignal::Response(AccountResponse::PresenceEnabledUpdated { enabled, result }) => {
                Some((*enabled, result.clone()))
            }
            _ => None,
        })
        .await?;
    assert_eq!(result, (false, Ok(())));
    assert!(!h.server.user_presence_enabled());

    // The error has nothing of what was sent.
    let refused = UserStatus {
        text: "secret".repeat(20),
        emoji: None,
    };
    h.send(set(&refused))?;
    let result = h.wait_for("the refusal", answer(refused.clone())).await?;
    let Err(OwnUpdateError::Request(reason)) = result else {
        return Err(format!("{result:?}").into());
    };
    assert!(
        reason.contains("400") && !reason.contains("secret"),
        "{reason}"
    );

    h.send(set(&UserStatus::default()))?;
    let cleared = h.wait_for("the reset", answer(UserStatus::default()));
    assert_eq!(cleared.await?, Ok(()));
    assert!(UserStatus::from(h.server.user_status(me)).is_empty());
    h.finish().await
}
