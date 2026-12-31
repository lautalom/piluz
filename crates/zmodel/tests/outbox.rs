//! What happens to a submitted message until the server has it, whatever is lost on the way.

mod common;

use common::BaseClient;
use serde_json::{Value, json};
use zapi::{Anchor, SendMessageRequest};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ChannelId, ConnectionChanged, ConnectionState,
    ConversationKey, DraftKey, DraftText, Effect, MessageId, ModelInput, OutboxEntry, OutboxError,
    OutboxState, SendFailure, SendState, SentLookup, UiAction, next_outbox_retry,
};

const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");
const GENERAL: u64 = 3;
/// The last server without `Idempotency-Key`, and the first one with it.
const OLD: u64 = 528;
const NEW: u64 = 529;
/// Unix time when the app's clock is at 0.
const STARTED: i64 = 1_800_000_000;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn id() -> AccountId {
    common::test_account_id()
}

fn topic(name: &str) -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(GENERAL), name)
}

fn key(name: &str) -> DraftKey {
    DraftKey::Conversation(topic(name))
}

fn at(now_ms: u64) -> ModelInput {
    ModelInput::Tick {
        now_ms,
        unix_secs: STARTED + (now_ms / 1000) as i64,
    }
}

fn requests(fx: &[Effect]) -> Vec<&SendMessageRequest> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Request {
                request: AccountRequest::SendMessage { request },
                ..
            } => Some(request),
            _ => None,
        })
        .collect()
}

fn contents(fx: &[Effect]) -> Vec<&str> {
    requests(fx).iter().map(|r| r.content.as_str()).collect()
}

fn saved(fx: &[Effect]) -> Vec<&OutboxEntry> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SaveOutboxEntry { entry, .. } => Some(entry),
            _ => None,
        })
        .collect()
}

fn deleted(fx: &[Effect]) -> Vec<&str> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::DeleteOutboxEntry { local_id, .. } => Some(local_id.as_str()),
            _ => None,
        })
        .collect()
}

fn lookups(fx: &[Effect]) -> Vec<&SentLookup> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Request {
                request: AccountRequest::FindSent { lookup },
                ..
            } => Some(lookup),
            _ => None,
        })
        .collect()
}

fn lost() -> SendFailure {
    SendFailure::Unknown {
        error: "network error".to_owned(),
    }
}

fn unreachable() -> SendFailure {
    SendFailure::NotSent {
        error: "could not connect".to_owned(),
        retry_after_secs: None,
    }
}

fn refused() -> SendFailure {
    SendFailure::Refused {
        error: "HTTP 400 (BAD_REQUEST)".to_owned(),
    }
}

fn maybe_delivered(retryable: bool) -> OutboxState {
    OutboxState::Failed {
        error: OutboxError::MaybeDelivered,
        retryable,
    }
}

struct Client(BaseClient, u64);

impl Client {
    /// A connected client of a server at `level`, with the Topic "release" open and message 100 in
    /// it.
    fn new(level: u64) -> Result<Self, serde_json::Error> {
        let mut client = Self(BaseClient::new(id(), "https://chat.zune.test", 0), level);
        client.0.run(at(5_000));
        client.register()?;
        client.connection(ConnectionState::Connected);
        client.ui(UiAction::OpenConversation(topic("release")));
        client.history("release", &[100])?;
        Ok(client)
    }

    fn register(&mut self) -> Result<Vec<Effect>, serde_json::Error> {
        let mut raw: Value = serde_json::from_str(REGISTER)?;
        raw["zulip_feature_level"] = json!(self.1);
        Ok(self.0.register_value(id(), raw, false))
    }

    fn connection(&mut self, state: ConnectionState) -> Vec<Effect> {
        self.0.run(ModelInput::ConnectionChanged(ConnectionChanged {
            account: id(),
            state,
        }))
    }

    fn offline(&mut self) {
        self.connection(ConnectionState::Backoff {
            attempt: 1,
            retry_in_ms: 500,
        });
    }

    /// The queue expired: a new one is registered, and then the Account is connected.
    fn new_queue(&mut self) -> Result<Vec<Effect>, serde_json::Error> {
        self.connection(ConnectionState::Connecting);
        let mut fx = self.register()?;
        fx.extend(self.connection(ConnectionState::Connected));
        Ok(fx)
    }

    fn ui(&mut self, action: UiAction) -> Vec<Effect> {
        self.0.run(ModelInput::Ui(action))
    }

    fn submit(&mut self, name: &str, text: &str) -> Vec<Effect> {
        self.ui(UiAction::EditDraft {
            key: key(name),
            text: DraftText(text.to_owned()),
        });
        self.ui(UiAction::SendDraft(key(name)))
    }

    fn finish(&mut self, local_id: &str, result: Result<u64, SendFailure>) -> Vec<Effect> {
        self.0.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::SendFinished {
                local_id: local_id.to_owned(),
                result: result.map(MessageId),
            },
        })
    }

    fn looked_up(&mut self, local_id: &str, result: Result<Option<u64>, &str>) -> Vec<Effect> {
        self.0.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::SentLookedUp {
                local_id: local_id.to_owned(),
                result: result
                    .map(|found| found.map(MessageId))
                    .map_err(str::to_owned),
            },
        })
    }

    fn event(&mut self, name: &str, message: u64, local_id: Option<&str>) -> Vec<Effect> {
        let mut event = json!({
            "type": "message", "flags": ["read"], "message": message_json(name, message)
        });
        if let Some(local) = local_id {
            event["local_message_id"] = json!(local);
        }
        self.0.event(id(), event)
    }

    fn history(&mut self, name: &str, ids: &[u64]) -> Result<Vec<Effect>, serde_json::Error> {
        let messages: Vec<Value> = ids.iter().map(|id| message_json(name, *id)).collect();
        Ok(self.0.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::HistoryLoaded {
                conversation: topic(name),
                messages: serde_json::from_value(json!(messages))?,
                before_id: None,
                found_oldest: false,
                found_newest: true,
            },
        }))
    }

    fn tick(&mut self, after_ms: u64) -> Vec<Effect> {
        let now_ms = self.0.app.now_ms + after_ms;
        self.0.run(at(now_ms))
    }

    fn outbox(&self) -> &[OutboxEntry] {
        &self.0.acct().outbox
    }

    fn states(&self) -> Vec<OutboxState> {
        self.outbox().iter().map(|e| e.state.clone()).collect()
    }

    fn local(&self, i: usize) -> String {
        self.outbox()[i].local_id.clone()
    }

    fn window(&self) -> Vec<u64> {
        self.0.acct().messages.iter().map(|m| m.id.0).collect()
    }

    fn draft(&self, name: &str) -> Option<&str> {
        self.0.acct().drafts.get(&key(name)).map(|d| d.0.as_str())
    }
}

fn message_json(name: &str, id: u64) -> Value {
    json!({
        "id": id, "sender_id": 9, "sender_full_name": "Me", "type": "stream",
        "stream_id": GENERAL, "subject": name, "display_recipient": "general",
        "content": "<p>hi</p>", "timestamp": 1, "flags": ["read"]
    })
}

#[test]
fn a_submitted_message_leaves_the_draft_and_is_saved_before_it_is_sent() -> TestResult {
    for level in [OLD, NEW] {
        let mut client = Client::new(level)?;
        let revision = client.0.acct().draft_revision;
        let fx = client.submit("release", "hello");
        let entry = client.outbox()[0].clone();
        assert!(
            matches!(&fx[..], [
                Effect::SaveOutboxEntry { entry: saved, .. },
                Effect::Request { request: AccountRequest::SendMessage { request }, .. },
                Effect::ClearDraft { .. },
                Effect::Request { request: AccountRequest::SetTyping { .. }, .. },
            ] if *saved == entry && request.local_id.as_ref() == Some(&entry.local_id)),
            "{fx:?}"
        );
        assert_eq!(entry.state, OutboxState::Sending { first: true });
        assert_eq!(entry.body, "hello");
        assert_eq!(entry.sent_at, Some(STARTED + 5));
        assert!(entry.after_id >= Some(MessageId(100)));
        assert_ne!(entry.local_id, entry.idempotency_key);
        // Older servers ignore the key, so sending it would promise too much.
        let sent_key = requests(&fx)[0].idempotency_key.clone();
        assert_eq!(sent_key, (level == NEW).then_some(entry.idempotency_key));
        assert_eq!(entry.keyed, level == NEW);

        assert_eq!(client.draft("release"), None);
        assert_eq!(client.0.acct().draft_revision, revision + 1);
        assert_eq!(
            client.0.acct().send_state,
            SendState::Sending {
                key: key("release"),
                body: "hello".to_owned(),
                to: topic("release"),
            }
        );
    }
    Ok(())
}

#[test]
fn the_message_replaces_its_entry_whichever_answer_comes_first() -> TestResult {
    for named in [true, false] {
        // The event, then the response.
        let mut client = Client::new(OLD)?;
        client.submit("release", "hello");
        let local = client.local(0);
        let fx = client.event("release", 200, named.then_some(local.as_str()));
        assert_eq!(client.window(), [100, 200]);
        // An event of another queue does not name the entry. The response does.
        assert_eq!(client.outbox().is_empty(), named);
        assert_eq!(deleted(&fx).len(), usize::from(named));
        client.finish(&local, Ok(200));
        assert!(client.outbox().is_empty());
        assert_eq!(client.window(), [100, 200]);
        assert_eq!(client.0.acct().send_state, SendState::Idle);

        // The response, then the event.
        let mut client = Client::new(OLD)?;
        client.submit("release", "hello");
        let local = client.local(0);
        let fx = client.finish(&local, Ok(200));
        assert_eq!(deleted(&fx), [&local]);
        assert_eq!(client.states(), [OutboxState::Sent(MessageId(200))]);
        assert_eq!(client.window(), [100]);
        assert_eq!(client.0.acct().send_state, SendState::Idle);
        client.event("release", 200, named.then_some(local.as_str()));
        assert!(client.outbox().is_empty());
        assert_eq!(client.window(), [100, 200]);
    }

    // The response, then a page of history with the message.
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    let local = client.local(0);
    client.finish(&local, Ok(200));
    client.new_queue()?;
    assert!(
        client.outbox().is_empty(),
        "the event is lost with its queue"
    );
    client.history("release", &[100, 200])?;
    assert_eq!(client.window(), [100, 200]);

    // A Conversation that is not open has nothing to stand in for.
    client.submit("greetings", "hi");
    let local = client.local(0);
    client.finish(&local, Ok(201));
    assert!(client.outbox().is_empty());
    Ok(())
}

#[test]
fn messages_queued_offline_are_sent_in_order_one_at_a_time() -> TestResult {
    for level in [OLD, NEW] {
        let mut client = Client::new(level)?;
        client.offline();
        for (i, (name, text)) in [
            ("release", "one"),
            ("greetings", "two"),
            ("release", "three"),
        ]
        .into_iter()
        .enumerate()
        {
            let fx = client.submit(name, text);
            assert!(requests(&fx).is_empty());
            assert_eq!(saved(&fx), [&client.outbox()[i]]);
            assert_eq!(client.draft(name), None);
        }
        assert_eq!(client.states(), vec![OutboxState::Queued; 3]);
        assert!(client.outbox().iter().all(|e| e.sent_at.is_none()));
        assert_eq!(client.0.acct().send_state, SendState::Idle);
        assert!(requests(&client.tick(3_600_000)).is_empty());

        let mut fx = client.connection(ConnectionState::Connected);
        for (i, text) in ["one", "two", "three"].into_iter().enumerate() {
            assert_eq!(contents(&fx), [text], "level {level}");
            assert!(client.0.acct().send_state.is_sending());
            let sending = client.0.acct().outbox.iter().find(|e| e.body == text);
            let local = sending.map(|e| e.local_id.clone()).unwrap_or_default();
            fx = client.finish(&local, Ok(200 + i as u64));
        }
        assert!(requests(&fx).is_empty());
        assert_eq!(client.0.acct().send_state, SendState::Idle);
    }
    Ok(())
}

#[test]
fn a_message_the_server_never_saw_waits_and_is_sent_again() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    let local = client.local(0);
    let fx = client.finish(&local, Err(unreachable()));
    assert!(requests(&fx).is_empty() && lookups(&fx).is_empty());
    assert_eq!(client.states(), [OutboxState::Queued]);
    assert_eq!(saved(&fx)[0].sent_at, None);

    // Later attempts wait longer.
    for wait in [2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000] {
        let due = client.0.app.now_ms + wait;
        assert_eq!(next_outbox_retry(client.0.acct()), Some(due));
        assert!(requests(&client.tick(wait - 1)).is_empty());
        assert_eq!(contents(&client.tick(1)), ["hello"]);
        client.finish(&local, Err(unreachable()));
        assert_eq!(client.outbox()[0].sent_at, None);
    }
    // A new connection does not.
    client.offline();
    assert_eq!(next_outbox_retry(client.0.acct()), None);
    let fx = client.connection(ConnectionState::Connected);
    assert_eq!(contents(&fx), ["hello"]);

    // Nor does the server's own limit.
    client.finish(
        &local,
        Err(SendFailure::NotSent {
            error: "rate limited".to_owned(),
            retry_after_secs: Some(90),
        }),
    );
    let due = client.0.app.now_ms + 90_000;
    assert_eq!(next_outbox_retry(client.0.acct()), Some(due));
    Ok(())
}

#[test]
fn a_lost_answer_repeats_the_request_with_the_same_key_from_529_on() -> TestResult {
    // The queue expired while the message was on its way.
    let mut client = Client::new(NEW)?;
    let fx = client.submit("release", "hello");
    let key = requests(&fx)[0].idempotency_key.clone();
    assert!(key.is_some());
    let local = client.local(0);
    client.connection(ConnectionState::Connecting);
    let fx = client.finish(&local, Err(lost()));
    assert!(requests(&fx).is_empty() && lookups(&fx).is_empty());
    let fx = client.new_queue()?;
    assert_eq!(requests(&fx)[0].idempotency_key, key);
    assert_eq!(requests(&fx)[0].local_id, Some(local.clone()));
    assert_eq!(client.states(), [OutboxState::Sending { first: false }]);
    client.history("release", &[100, 200])?;
    client.finish(&local, Ok(200));
    assert!(client.outbox().is_empty());
    assert_eq!(client.window(), [100, 200]);

    // Only the request was lost, and the connection holds.
    let fx = client.submit("release", "again");
    let key = requests(&fx)[0].idempotency_key.clone();
    let local = client.local(0);
    client.finish(&local, Err(lost()));
    for wait in [2_000, 4_000, 8_000, 16_000, 32_000] {
        let fx = client.tick(wait);
        assert_eq!(requests(&fx)[0].idempotency_key, key);
        // That this one did not leave says nothing about the first.
        let failure = if wait == 4_000 { unreachable() } else { lost() };
        client.finish(&local, Err(failure));
        assert!(client.outbox()[0].sent_at.is_some());
    }
    assert_eq!(client.states(), [maybe_delivered(true)]);
    let fx = client.ui(UiAction::RetryOutboxEntry(local.clone()));
    assert_eq!(
        requests(&fx)[0].idempotency_key,
        key,
        "still the same request"
    );

    // The server forgets a key after a day.
    client.finish(&local, Err(lost()));
    client.offline();
    client.tick(24 * 3_600_000);
    let fx = client.connection(ConnectionState::Connected);
    assert!(requests(&fx).is_empty());
    assert_eq!(lookups(&fx).len(), 1);
    client.looked_up(&local, Ok(None));
    assert_eq!(client.states(), [maybe_delivered(false)]);
    let fx = client.ui(UiAction::RetryOutboxEntry(local));
    assert_ne!(requests(&fx)[0].idempotency_key, key);
    Ok(())
}

#[test]
fn a_lost_answer_is_never_repeated_on_its_own_before_529() -> TestResult {
    // The queue expired while the message was on its way, and the message had been sent.
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    client.submit("release", "next");
    let local = client.local(0);
    client.connection(ConnectionState::Connecting);
    let fx = client.finish(&local, Err(lost()));
    assert!(requests(&fx).is_empty() && lookups(&fx).is_empty());
    assert_eq!(
        client.states(),
        [OutboxState::Unconfirmed, OutboxState::Queued]
    );
    let fx = client.new_queue()?;
    assert!(requests(&fx).is_empty(), "the next one keeps its place");
    let lookup = lookups(&fx)[0].clone();
    assert_eq!(lookup.content, "hello");
    let after = lookup.after_id.map(|id| Anchor::Message(id.0));
    assert_eq!(Some(lookup.query.anchor), after);
    assert!(!lookup.query.apply_markdown);
    assert_eq!(lookup.query.narrow.len(), 3);
    let fx = client.looked_up(&local, Ok(Some(200)));
    assert_eq!(deleted(&fx), [&local]);
    assert_eq!(contents(&fx), ["next"]);
    client.history("release", &[100, 200])?;
    assert_eq!(client.window(), [100, 200]);
    assert_eq!(client.outbox().len(), 1);

    // It is not there: the user decides, and the next message goes on.
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    client.submit("release", "next");
    let local = client.local(0);
    let fx = client.finish(&local, Err(lost()));
    assert_eq!(lookups(&fx).len(), 1, "connected, so it is asked at once");
    let fx = client.looked_up(&local, Ok(None));
    assert_eq!(contents(&fx), ["next"]);
    assert_eq!(client.states()[0], maybe_delivered(false));
    assert_eq!(saved(&fx)[0].state, maybe_delivered(false));
    client.offline();
    let fx = client.connection(ConnectionState::Connected);
    assert!(requests(&fx).is_empty() && lookups(&fx).is_empty());

    // The message comes after all.
    client.event("release", 201, Some(&local));
    assert_eq!(client.outbox().len(), 1);
    assert_eq!(client.window(), [100, 201]);
    Ok(())
}

#[test]
fn a_lookup_that_fails_is_repeated_and_the_request_is_not() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    client.submit("release", "next");
    let local = client.local(0);
    client.finish(&local, Err(lost()));
    client.offline();
    client.looked_up(&local, Err("network error"));
    assert_eq!(client.states()[0], OutboxState::Unconfirmed);
    assert_eq!(
        lookups(&client.connection(ConnectionState::Connected)).len(),
        1
    );

    let fx = client.looked_up(&local, Err("HTTP 500"));
    assert!(requests(&fx).is_empty() && lookups(&fx).is_empty());
    assert!(saved(&fx).is_empty());
    assert_eq!(client.states(), [OutboxState::Queued, OutboxState::Queued]);
    let due = client.0.app.now_ms + 2_000;
    assert_eq!(next_outbox_retry(client.0.acct()), Some(due));
    assert!(client.outbox()[0].can_cancel());
    let fx = client.tick(1_999);
    assert!(requests(&fx).is_empty() && lookups(&fx).is_empty());
    let fx = client.tick(1);
    assert_eq!(lookups(&fx).len(), 1);
    assert!(requests(&fx).is_empty(), "the next one keeps its place");

    let fx = client.looked_up(&local, Ok(Some(200)));
    assert_eq!(deleted(&fx), [&local]);
    assert_eq!(contents(&fx), ["next"]);
    Ok(())
}

#[test]
fn a_lookup_that_fails_six_times_in_a_row_leaves_the_decision_to_the_user() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    client.submit("release", "next");
    let local = client.local(0);
    let fx = client.finish(&local, Err(lost()));
    assert_eq!(lookups(&fx).len(), 1);
    for wait in [2_000, 4_000, 8_000, 16_000, 32_000] {
        client.looked_up(&local, Err("HTTP 500"));
        assert_eq!(client.states()[0], OutboxState::Queued);
        assert!(lookups(&client.tick(wait - 1)).is_empty());
        let fx = client.tick(1);
        assert_eq!(lookups(&fx).len(), 1);
        assert!(requests(&fx).is_empty());
    }
    let fx = client.looked_up(&local, Err("HTTP 500"));
    assert_eq!(client.states()[0], maybe_delivered(false));
    assert_eq!(saved(&fx)[0].state, maybe_delivered(false));
    assert_eq!(contents(&fx), ["next"]);

    let fx = client.tick(3_600_000);
    assert!(lookups(&fx).is_empty(), "the user decides from here on");
    Ok(())
}

#[test]
fn a_new_connection_starts_the_count_of_failed_lookups_again() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    let local = client.local(0);
    client.finish(&local, Err(lost()));
    for wait in [2_000, 4_000, 8_000, 16_000, 32_000] {
        client.looked_up(&local, Err("HTTP 500"));
        client.tick(wait);
    }
    client.offline();
    let fx = client.connection(ConnectionState::Connected);
    assert_eq!(lookups(&fx).len(), 1);
    client.looked_up(&local, Err("HTTP 500"));
    assert_eq!(client.states(), [OutboxState::Queued]);
    Ok(())
}

#[test]
fn a_server_upgrade_does_not_make_an_old_request_safe_to_repeat() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "hello");
    let local = client.local(0);
    client.connection(ConnectionState::Connecting);
    client.finish(&local, Err(lost()));
    client.1 = NEW;
    let fx = client.new_queue()?;
    assert!(requests(&fx).is_empty());
    assert_eq!(lookups(&fx).len(), 1);
    Ok(())
}

#[test]
fn a_refused_message_waits_for_the_user_and_gets_a_new_key() -> TestResult {
    let mut client = Client::new(NEW)?;
    let fx = client.submit("release", "hello");
    let key = requests(&fx)[0].idempotency_key.clone();
    client.submit("release", "next");
    let local = client.local(0);
    let fx = client.finish(&local, Err(refused()));
    assert_eq!(contents(&fx), ["next"]);
    assert!(matches!(
        &client.states()[0],
        OutboxState::Failed { error: OutboxError::Refused(error), retryable: false }
            if error == "HTTP 400 (BAD_REQUEST)"
    ));
    client.offline();
    assert!(requests(&client.connection(ConnectionState::Connected)).is_empty());
    assert!(requests(&client.tick(3_600_000)).is_empty());

    let next = client.local(1);
    client.finish(&next, Ok(200));
    let fx = client.ui(UiAction::RetryOutboxEntry(local));
    assert_eq!(contents(&fx), ["hello"]);
    // The server can answer the old key with the old refusal.
    assert_ne!(requests(&fx)[0].idempotency_key, key);
    Ok(())
}

#[test]
fn cancel_returns_the_text_to_the_draft() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "on its way");
    let sending = client.local(0);
    assert!(
        client
            .ui(UiAction::CancelOutboxEntry(sending.clone()))
            .is_empty()
    );
    assert_eq!(client.outbox().len(), 1);

    client.offline();
    client.submit("release", "one");
    client.submit("release", "two");
    let (one, two) = (client.local(1), client.local(2));
    let revision = client.0.acct().draft_revision;
    let fx = client.ui(UiAction::CancelOutboxEntry(two.clone()));
    assert_eq!(client.draft("release"), Some("two"));
    assert_eq!(client.0.acct().draft_revision, revision + 1);
    assert!(
        matches!(&fx[..], [Effect::PersistDraft { text, .. }, Effect::DeleteOutboxEntry { local_id, .. }]
            if text.0 == "two" && *local_id == two)
    );
    client.ui(UiAction::CancelOutboxEntry(one));
    assert_eq!(client.draft("release"), Some("one\n\ntwo"));

    client.finish(&sending, Err(refused()));
    client.ui(UiAction::CancelOutboxEntry(sending.clone()));
    assert!(client.outbox().is_empty());
    // A late answer finds nothing.
    client.finish(&sending, Ok(200));
    assert!(client.outbox().is_empty());
    Ok(())
}

#[test]
fn a_restart_knows_what_may_have_been_sent() -> TestResult {
    for level in [OLD, NEW] {
        let mut client = Client::new(level)?;
        let sent = client.submit("release", "on its way");
        let refused_entry = client.submit("release", "refused");
        client.submit("greetings", "waiting");
        let mut entries = client.outbox().to_vec();
        entries[1].state = OutboxState::Failed {
            error: OutboxError::Refused("HTTP 400".to_owned()),
            retryable: false,
        };
        assert!(requests(&refused_entry).is_empty());

        // A new process, which paints from the cache before it connects.
        let mut client = Client(BaseClient::new(id(), "https://chat.zune.test", 0), level);
        client.0.run(at(60_000));
        client.ui(UiAction::OpenConversation(topic("release")));
        let fx = client.0.run(ModelInput::OutboxLoaded {
            account: id(),
            entries: entries.clone(),
        });
        assert!(fx.is_empty());
        assert_eq!(
            client.states(),
            [
                OutboxState::Unconfirmed,
                entries[1].state.clone(),
                OutboxState::Queued
            ]
        );
        assert_eq!(client.0.acct().send_state, SendState::Idle);

        let fx = client.new_queue()?;
        let local = client.local(0);
        if level == NEW {
            assert_eq!(
                requests(&fx)[0].idempotency_key,
                requests(&sent)[0].idempotency_key
            );
            assert_eq!(contents(&fx), ["on its way"]);
            assert_eq!(contents(&client.finish(&local, Ok(200))), ["waiting"]);
        } else {
            assert!(requests(&fx).is_empty());
            assert_eq!(lookups(&fx)[0].content, "on its way");
            assert_eq!(contents(&client.looked_up(&local, Ok(None))), ["waiting"]);
            assert_eq!(client.states()[0], maybe_delivered(false));
        }
        // A new entry goes to the end.
        client.submit("release", "newest");
        let last = client.outbox().last().map(|e| (e.seq, e.body.clone()));
        assert_eq!(last, Some((4, "newest".to_owned())));
    }
    Ok(())
}

#[test]
fn a_lookup_matches_newer_messages_with_the_same_text() {
    let mut lookup = SentLookup {
        local_id: "l".to_owned(),
        query: zapi::GetMessagesQuery::newest(Vec::new(), 1),
        content: "hello \n".to_owned(),
        after_id: Some(MessageId(100)),
        sent_at: 1_000,
    };
    // The same text sent before does not count, and the clock says nothing.
    assert!(!lookup.matches(MessageId(100), 2_000, "hello"));
    assert!(lookup.matches(MessageId(101), 0, "hello"));
    assert!(!lookup.matches(MessageId(101), 2_000, "hello!"));
    lookup.after_id = None;
    assert!(lookup.matches(MessageId(1), 940, "hello"));
    assert!(!lookup.matches(MessageId(1), 939, "hello"));
}

#[test]
fn debug_shows_neither_text_topic_nor_key() -> TestResult {
    let mut client = Client::new(NEW)?;
    let mut fx = client.submit("swordfish topic", "swordfish text");
    let entry = client.outbox()[0].clone();
    client.1 = OLD;
    client.connection(ConnectionState::Connecting);
    client.finish(&entry.local_id, Err(lost()));
    fx.extend(client.new_queue()?);
    assert_eq!(lookups(&fx).len(), 1);
    fx.retain(|e| {
        matches!(
            e,
            Effect::SaveOutboxEntry { .. }
                | Effect::Request {
                    request: AccountRequest::SendMessage { .. } | AccountRequest::FindSent { .. },
                    ..
                }
        )
    });
    let input = ModelInput::OutboxLoaded {
        account: id(),
        entries: vec![entry.clone()],
    };
    let shown = format!("{entry:?} {fx:?} {input:?} {:?}", client.outbox());
    assert!(!shown.contains("swordfish"), "{shown}");
    assert!(!shown.contains(&entry.idempotency_key), "{shown}");
    assert!(shown.contains("has_idempotency_key: true"), "{shown}");
    Ok(())
}

#[test]
fn retrying_an_earlier_entry_waits_for_the_one_in_flight() -> TestResult {
    let mut client = Client::new(OLD)?;
    client.submit("release", "first");
    client.submit("release", "second");
    let first = client.local(0);
    let second = client.local(1);
    let fx = client.finish(&first, Err(refused()));
    assert_eq!(contents(&fx), ["second"]);
    assert!(matches!(
        client.states()[1],
        OutboxState::Sending { first: true }
    ));

    let fx = client.ui(UiAction::RetryOutboxEntry(first.clone()));
    assert!(requests(&fx).is_empty());
    assert_eq!(client.states()[0], OutboxState::Queued);

    let fx = client.finish(&second, Ok(200));
    assert_eq!(contents(&fx), ["first"]);
    assert!(matches!(
        client.states()[0],
        OutboxState::Sending { first: true }
    ));

    // Also when the later entry is unconfirmed.
    client.finish(&first, Err(refused()));
    client.0.acct_mut().outbox[1].state = OutboxState::Unconfirmed;
    let fx = client.ui(UiAction::RetryOutboxEntry(first));
    assert!(requests(&fx).is_empty());
    Ok(())
}

#[test]
fn two_identical_dms_before_529_do_not_match_each_other() -> TestResult {
    let mut client = Client::new(OLD)?;
    let dm = ConversationKey::direct_message([zmodel::UserId(9), zmodel::UserId(10)]);
    let dm_key = DraftKey::Conversation(dm.clone());
    client.ui(UiAction::OpenConversation(dm.clone()));
    for _ in 0..2 {
        client.ui(UiAction::EditDraft {
            key: dm_key.clone(),
            text: DraftText("ping".to_owned()),
        });
        client.ui(UiAction::SendDraft(dm_key.clone()));
    }
    let (first, second) = (client.local(0), client.local(1));
    // First DM gets its HTTP response before its message event arrives.
    let fx = client.finish(&first, Ok(500));
    assert_eq!(contents(&fx), ["ping"]);
    assert_eq!(client.outbox()[1].after_id, Some(MessageId(500)));

    // Second DM is lost; lookup must search strictly after message 500.
    let fx = client.finish(&second, Err(lost()));
    let lookup = &lookups(&fx)[0];
    assert_eq!(lookup.after_id, Some(MessageId(500)));
    assert!(!lookup.matches(MessageId(500), STARTED + 1, "ping"));
    Ok(())
}

#[test]
fn an_upload_that_ends_after_its_new_topic_opened_lands_in_that_topic() -> TestResult {
    let mut client = Client::new(NEW)?;
    let new_key = DraftKey::NewTopic {
        channel_id: ChannelId(GENERAL),
    };
    let uploaded = |key: &DraftKey, name: &str| ModelInput::FileUploaded {
        account: id(),
        key: key.clone(),
        filename: name.to_owned(),
        result: Ok(format!("/user_uploads/1/{name}")),
    };
    let started = |key: &DraftKey| ModelInput::UploadStarted {
        account: id(),
        key: key.clone(),
    };
    client.ui(UiAction::SetNewTopicName {
        channel_id: ChannelId(GENERAL),
        topic: "launch".to_owned(),
    });
    client.ui(UiAction::EditDraft {
        key: new_key.clone(),
        text: DraftText("first post".to_owned()),
    });
    client.0.run(started(&new_key));
    client.ui(UiAction::SendDraft(new_key.clone()));
    client.0.run(uploaded(&new_key, "a.png"));
    let drafts = &client.0.acct().drafts;
    assert_eq!(drafts.get(&new_key), None);
    let link = DraftText("[a.png](/user_uploads/1/a.png)".to_owned());
    assert_eq!(drafts.get(&key("launch")), Some(&link));

    client.0.run(started(&new_key));
    client.0.run(uploaded(&new_key, "b.png"));
    let link = DraftText("[b.png](/user_uploads/1/b.png)".to_owned());
    assert_eq!(client.0.acct().drafts.get(&new_key), Some(&link));
    Ok(())
}

#[test]
fn a_new_topic_switches_to_the_server_spelling_when_the_answer_comes_first() -> TestResult {
    let mut client = Client::new(NEW)?;
    let new_key = DraftKey::NewTopic {
        channel_id: ChannelId(GENERAL),
    };
    client.ui(UiAction::SetNewTopicName {
        channel_id: ChannelId(GENERAL),
        topic: "launch".to_owned(),
    });
    client.ui(UiAction::EditDraft {
        key: new_key.clone(),
        text: DraftText("first post".to_owned()),
    });
    client.ui(UiAction::SendDraft(new_key));
    let local = client.local(0);
    assert_eq!(client.0.acct().active_conversation, Some(topic("launch")));

    client.finish(&local, Ok(700));
    // Event arrives with the server's different casing.
    client.event("Launch", 700, Some(&local));
    assert_eq!(client.0.acct().active_conversation, Some(topic("Launch")));
    assert_eq!(client.window(), [700]);
    assert!(client.outbox().is_empty());
    let names: Vec<_> = client.0.acct().topics[&ChannelId(GENERAL)]
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(names, ["Launch", "release"]);
    Ok(())
}
