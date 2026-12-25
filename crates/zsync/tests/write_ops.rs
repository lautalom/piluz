//! Write commands (`Send`, `FetchRawMessage`, `EditMessage`, `DeleteMessage`,
//! `ToggleReaction`, `UploadFile`, `SetTyping`) against `zmock`, the queue-expiry race that
//! must not abort an in-flight write, and `Debug` redaction of write commands and results.

use std::error::Error;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zapi::{
    GetMessagesQuery, MessageDestination, NarrowTerm, ReactionRequest, RegisterRequest,
    SendMessageRequest, TypingOp, TypingRequest, UpdateMessageRequest, ZulipClient, ZulipEvent,
};
use zmock::{FEATURE_LEVEL_13_5, Fault, MockConfig, MockServer};
use zmodel::{AccountId, ChannelId, ConversationKey, DraftKey, MessageId};
use zsync::{AccountSupervisor, ConnectionState, SyncCommand, SyncConfig, SyncSignal};

type TestResult = Result<(), Box<dyn Error>>;

const CHANNEL: u64 = 5;
const FRIEND: u64 = 11;
const TOPIC: &str = "writes";
/// Upper bound for any single wait.
const WAIT: Duration = Duration::from_secs(20);

fn account() -> AccountId {
    AccountId("acct-writes".to_owned())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drains the signal channel in the background so tests can inspect the full history.
struct Recorder {
    signals: Arc<Mutex<Vec<SyncSignal>>>,
    task: JoinHandle<()>,
}

impl Recorder {
    fn spawn(mut rx: mpsc::UnboundedReceiver<(AccountId, SyncSignal)>) -> Self {
        let signals = Arc::new(Mutex::new(Vec::new()));
        let sink = signals.clone();
        let task = tokio::spawn(async move {
            while let Some((acct, signal)) = rx.recv().await {
                assert_eq!(acct, account(), "signal tagged with another account");
                lock(&sink).push(signal);
            }
        });
        Self { signals, task }
    }

    fn snapshot(&self) -> Vec<SyncSignal> {
        lock(&self.signals).clone()
    }

    /// Polls the history until `pick` returns `Some`, failing after [`WAIT`].
    async fn wait_until<T>(
        &self,
        what: &str,
        mut pick: impl FnMut(&[SyncSignal]) -> Option<T>,
    ) -> Result<T, Box<dyn Error>> {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(found) = pick(&self.snapshot()) {
                return Ok(found);
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for {what}").into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

struct Harness {
    server: MockServer,
    sup: AccountSupervisor,
    rec: Recorder,
}

impl Harness {
    /// Starts a mock server and a supervisor, and waits until the queue is connected.
    async fn connected() -> Result<Self, Box<dyn Error>> {
        let server = MockServer::spawn(MockConfig::new(FEATURE_LEVEL_13_5)).await?;
        let client = ZulipClient::new(server.credentials())?;
        let (tx, rx) = mpsc::unbounded_channel();
        let sync = SyncConfig {
            min_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(200),
            ..SyncConfig::default()
        };
        let sup = AccountSupervisor::spawn(account(), client, RegisterRequest::default(), sync, tx);
        let rec = Recorder::spawn(rx);
        rec.wait_until("connected", |s| {
            s.iter()
                .any(|sig| matches!(sig, SyncSignal::ConnectionState(ConnectionState::Connected)))
                .then_some(())
        })
        .await?;
        Ok(Self { server, sup, rec })
    }

    fn send(&self, command: SyncCommand) -> TestResult {
        self.sup.send(command)?;
        Ok(())
    }

    /// Stops the supervisor, drains every signal, and asserts that none was an error.
    async fn finish(self) -> TestResult {
        let Self { server, sup, rec } = self;
        tokio::time::timeout(WAIT, sup.shutdown()).await?;
        tokio::time::timeout(WAIT, rec.task).await??;
        let errors: Vec<String> = lock(&rec.signals)
            .iter()
            .filter_map(|s| match s {
                SyncSignal::Error(e) => Some(e.clone()),
                _ => None,
            })
            .collect();
        assert!(errors.is_empty(), "unexpected sync errors: {errors:?}");
        server.shutdown().await;
        Ok(())
    }

    /// Sends a channel message through the supervisor and returns its ID.
    async fn send_message(
        &self,
        key: DraftKey,
        content: &str,
    ) -> Result<MessageId, Box<dyn Error>> {
        self.send(SyncCommand::Send {
            key: key.clone(),
            request: channel_request(content),
        })?;
        let result = self.wait_send(&key).await?;
        Ok(result?)
    }

    async fn wait_send(&self, key: &DraftKey) -> Result<Result<MessageId, String>, Box<dyn Error>> {
        self.rec
            .wait_until("SendFinished", |s| {
                s.iter().find_map(|sig| match sig {
                    SyncSignal::SendFinished { key: k, result } if k == key => Some(result.clone()),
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

fn channel_request(content: &str) -> SendMessageRequest {
    SendMessageRequest {
        to: MessageDestination::Channel {
            channel_id: CHANNEL,
            topic: TOPIC.to_owned(),
        },
        content: content.to_owned(),
        queue_id: None,
        local_id: None,
        read_by_sender: None,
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
    let key = draft_key(TOPIC);
    let id = h.send_message(key, "hello from the composer").await?;
    h.rec
        .wait_until("message event", |s| {
            message_event_ids(s).contains(&id.0).then_some(())
        })
        .await?;
    h.finish().await
}

#[tokio::test]
async fn send_reports_a_server_error() -> TestResult {
    let h = Harness::connected().await?;
    h.server
        .push_fault_for("/api/v1/messages", Fault::Status(500));
    let key = draft_key(TOPIC);
    h.send(SyncCommand::Send {
        key: key.clone(),
        request: channel_request("doomed body text"),
    })?;
    let result = h.wait_send(&key).await?;
    let err = result.err().ok_or("send should fail")?;
    assert!(err.contains("500"), "{err}");
    assert!(!err.contains("doomed body text"), "{err}");
    h.finish().await
}

#[tokio::test]
async fn raw_message_loads_markdown_and_reports_a_missing_message() -> TestResult {
    let h = Harness::connected().await?;
    let markdown = "**bold** and `code`";
    let id = h.send_message(draft_key(TOPIC), markdown).await?;

    h.send(SyncCommand::FetchRawMessage { message_id: id })?;
    let raw = h
        .wait_for("RawMessageLoaded", |s| match s {
            SyncSignal::RawMessageLoaded { message_id, result } if *message_id == id => {
                Some(result.clone())
            }
            _ => None,
        })
        .await?;
    assert_eq!(raw.as_deref(), Ok(markdown));

    let missing = MessageId(9_999_999);
    h.send(SyncCommand::FetchRawMessage {
        message_id: missing,
    })?;
    let raw = h
        .wait_for("RawMessageLoaded for a missing message", |s| match s {
            SyncSignal::RawMessageLoaded { message_id, result } if *message_id == missing => {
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
    let id = h.send_message(draft_key(TOPIC), "first draft").await?;

    h.send(SyncCommand::EditMessage {
        message_id: id,
        request: edit_content("second draft"),
    })?;
    let result = h
        .wait_for("EditMessageFinished", |s| match s {
            SyncSignal::EditMessageFinished { message_id, result } if *message_id == id => {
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
    h.send(SyncCommand::EditMessage {
        message_id: missing,
        request: edit_content("never stored text"),
    })?;
    let result = h
        .wait_for("failed EditMessageFinished", |s| match s {
            SyncSignal::EditMessageFinished { message_id, result } if *message_id == missing => {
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
    let id = h.send_message(draft_key(TOPIC), "short-lived").await?;

    h.send(SyncCommand::DeleteMessage { message_id: id })?;
    let result = h
        .wait_for("DeleteMessageFinished", |s| match s {
            SyncSignal::DeleteMessageFinished { message_id, result } if *message_id == id => {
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
        h.send(SyncCommand::ToggleReaction {
            message_id: id,
            add,
            request: thumbs_up(),
        })?;
        let finished = h
            .rec
            .wait_until("ReactionFinished", |s| {
                let n = s
                    .iter()
                    .filter(|sig| {
                        matches!(sig, SyncSignal::ReactionFinished { message_id, .. } if *message_id == id)
                    })
                    .count();
                let want = if add { 1 } else { 2 };
                (n >= want).then(|| {
                    s.iter()
                        .rev()
                        .find_map(|sig| match sig {
                            SyncSignal::ReactionFinished { result, .. } => Some(result.clone()),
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
    let typing = |op| SyncCommand::SetTyping {
        request: TypingRequest {
            op,
            to: MessageDestination::Channel {
                channel_id: CHANNEL,
                topic: TOPIC.to_owned(),
            },
        },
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

    let key = draft_key(TOPIC);
    h.send(SyncCommand::FetchHistory {
        conversation: ConversationKey::channel_topic(ChannelId(CHANNEL), TOPIC),
        query: GetMessagesQuery::newest(vec![NarrowTerm::channel(CHANNEL)], 20),
    })?;
    h.send(SyncCommand::Send {
        key: key.clone(),
        request: channel_request("sent across an expiry"),
    })?;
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
                SyncSignal::SendFinished { key: k, result } if *k == key => {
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
    let id = result?;

    // The history request was delayed as long as the send, so an unaborted fetch would have
    // reported by now. Give it extra time anyway.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let signals = h.rec.snapshot();
    let history = signals
        .iter()
        .filter(|s| matches!(s, SyncSignal::HistoryLoaded { .. }))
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

    let commands = [
        SyncCommand::Send {
            key: key.clone(),
            request: channel_request(body),
        },
        SyncCommand::EditMessage {
            message_id: MessageId(42),
            request: edit_content(markdown),
        },
        SyncCommand::UploadFile {
            key: key.clone(),
            filename: filename.to_owned(),
            bytes: file_bytes.clone(),
        },
    ];
    let signals = [
        SyncSignal::RawMessageLoaded {
            message_id: MessageId(42),
            result: Ok(markdown.to_owned()),
        },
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
    ];
    let mut texts: Vec<String> = commands.iter().map(|c| format!("{c:?}")).collect();
    texts.extend(signals.iter().map(|s| format!("{s:?}")));
    let byte_list = format!("{:?}", file_bytes);
    for text in &texts {
        for secret in [
            "SECRETBODY",
            "SECRETMARKDOWN",
            "SECRETFILE",
            "SECRETBYTES",
            "SECRETURL",
            "user_uploads",
            byte_list.trim_matches(|c| c == '[' || c == ']'),
        ] {
            assert!(!text.contains(secret), "{secret} leaked in {text}");
        }
    }
    assert!(texts[0].contains("content_len"), "{}", texts[0]);
    assert!(texts[2].contains("filename_len"), "{}", texts[2]);
    assert!(texts[2].contains("bytes_len: 11"), "{}", texts[2]);
    assert!(texts[3].contains("raw_content_len"), "{}", texts[3]);
    assert!(texts[4].contains("url_len"), "{}", texts[4]);
    assert!(texts[5].contains("HTTP 413"), "{}", texts[5]);
}
