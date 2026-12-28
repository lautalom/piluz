//! How the model recovers when the server refuses a write, a fetch fails, or an event overtakes
//! a page of messages.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use common::BaseClient;
use serde_json::{Value, json};
use zapi::{Anchor, MessageDestination, MessageDto};
use zmodel::{
    AccountId, ActiveView, ChannelId, ConnectionChanged, ConnectionState, ConversationKey,
    DraftKey, DraftText, Effect, HISTORY_PAGE, HistoryLoaded, MESSAGE_WINDOW_CAPACITY, MessageId,
    ModelInput, SendFinished, SendState, SidebarChange, UiAction, UserId, VisibilityPolicy,
    WidgetView,
};

const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");
/// The user of the fixture, who is subscribed to Channels 1 to 4.
const ME: u64 = 9;
const GENERAL: u64 = 3;

struct Client(BaseClient);

impl std::ops::Deref for Client {
    type Target = BaseClient;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Client {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Client {
    fn new() -> Self {
        let mut client = Self(BaseClient::new(id(), "https://chat.zune.test", 0));
        client.register(false, |_| {});
        client
    }

    /// A client with `conversation` open and its newest page, `ids`, loaded.
    fn with_open(conversation: &ConversationKey, ids: impl Iterator<Item = u64>) -> Self {
        let mut client = Self::new();
        client.open(conversation);
        client.newest(conversation, ids.map(message).collect());
        client
    }

    fn ui(&mut self, action: UiAction) -> Vec<Effect> {
        self.run(ModelInput::Ui(action))
    }

    fn event(&mut self, event: Value) -> Vec<Effect> {
        self.0.event(id(), event)
    }

    fn register(&mut self, planned: bool, edit: impl FnOnce(&mut Value)) -> Vec<Effect> {
        let mut raw: Value = serde_json::from_str(REGISTER).expect("fixture");
        edit(&mut raw);
        self.register_value(id(), raw, planned)
    }

    fn connection(&mut self, state: ConnectionState) -> Vec<Effect> {
        self.run(ModelInput::ConnectionChanged(ConnectionChanged {
            account: id(),
            state,
        }))
    }

    fn open(&mut self, conversation: &ConversationKey) -> Vec<Effect> {
        self.ui(UiAction::OpenConversation(conversation.clone()))
    }

    fn newest(&mut self, conversation: &ConversationKey, page: Vec<MessageDto>) -> Vec<Effect> {
        self.run(ModelInput::HistoryLoaded(HistoryLoaded {
            account: id(),
            conversation: conversation.clone(),
            messages: page,
            before_id: None,
            found_oldest: false,
            found_newest: true,
        }))
    }

    /// The newest page when it holds the whole Conversation.
    fn whole(&mut self, conversation: &ConversationKey, ids: impl Iterator<Item = u64>) {
        self.run(ModelInput::HistoryLoaded(HistoryLoaded {
            account: id(),
            conversation: conversation.clone(),
            messages: ids.map(message).collect(),
            before_id: None,
            found_oldest: true,
            found_newest: true,
        }));
    }

    fn found_oldest(&self) -> bool {
        self.acct().messages.found_oldest()
    }

    fn older(
        &mut self,
        conversation: &ConversationKey,
        before: u64,
        page: Vec<MessageDto>,
        found_oldest: bool,
    ) -> Vec<Effect> {
        self.run(ModelInput::HistoryLoaded(HistoryLoaded {
            account: id(),
            conversation: conversation.clone(),
            messages: page,
            before_id: Some(MessageId(before)),
            found_oldest,
            found_newest: false,
        }))
    }

    fn load_older(&mut self, conversation: &ConversationKey, before: u64) -> Vec<Effect> {
        self.ui(UiAction::LoadOlderMessages {
            conversation: conversation.clone(),
            before_id: MessageId(before),
        })
    }

    /// Answers the last feed fetch.
    fn feed(&mut self, view: ActiveView, messages: Vec<MessageDto>) -> Vec<Effect> {
        let generation = self.acct().feed_generation;
        self.run(ModelInput::FeedLoaded {
            account: id(),
            view,
            generation,
            messages,
            found_oldest: true,
            found_newest: true,
        })
    }

    fn history_failed(&mut self, conversation: &ConversationKey, before: Option<u64>) {
        let fx = self.run(ModelInput::HistoryFailed {
            account: id(),
            conversation: conversation.clone(),
            before_id: before.map(MessageId),
            error: "Timed out".to_owned(),
        });
        assert!(fx.is_empty());
    }

    fn reconnect(&mut self) -> Vec<Effect> {
        self.connection(ConnectionState::Offline);
        self.connection(ConnectionState::Connected)
    }

    fn cached(&mut self, conversation: &ConversationKey, ids: impl Iterator<Item = u64>) {
        self.cached_page(conversation, ids, false);
    }

    fn cached_page(
        &mut self,
        conversation: &ConversationKey,
        ids: impl Iterator<Item = u64>,
        found_oldest: bool,
    ) {
        let view = |id| zmodel::MessageView::from_dto(&message(id), "https://chat.zune.test");
        self.run(ModelInput::CachedMessagesLoaded(
            zmodel::CachedMessagesLoaded {
                account: id(),
                conversation: conversation.clone(),
                messages: ids.map(|id| view(id).unwrap()).collect(),
                found_oldest,
            },
        ));
    }

    fn type_draft(&mut self, key: &DraftKey, text: &str) -> Vec<Effect> {
        self.ui(UiAction::EditDraft {
            key: key.clone(),
            text: DraftText(text.to_owned()),
        })
    }

    fn draft(&self, key: &DraftKey) -> Option<&str> {
        self.acct().drafts.get(key).map(|d| d.0.as_str())
    }

    fn sent(&mut self, key: &DraftKey, result: Result<u64, &str>) -> Vec<Effect> {
        self.run(ModelInput::SendFinished(SendFinished {
            account: id(),
            key: key.clone(),
            result: result.map(MessageId).map_err(str::to_owned),
        }))
    }

    /// Answers the [`Effect::MarkFlags`] among `effects`.
    fn flags_result(&mut self, effects: &[Effect], result: Result<(), &str>) {
        let (ids, flag, op) = effects
            .iter()
            .find_map(|e| match e {
                Effect::MarkFlags {
                    message_ids,
                    op,
                    flag,
                    ..
                } => Some((message_ids.clone(), flag.clone(), *op)),
                Effect::MarkFlagsForNarrow {
                    message_ids,
                    request,
                    ..
                } => Some((message_ids.clone(), request.flag.clone(), request.op)),
                _ => None,
            })
            .expect("a flag write");
        self.run(ModelInput::FlagsUpdated {
            account: id(),
            ids,
            flag,
            op,
            result: result.map_err(str::to_owned),
        });
    }

    fn window(&self) -> Vec<u64> {
        self.acct().messages.iter().map(|m| m.id.0).collect()
    }
}

fn id() -> AccountId {
    AccountId("acct-1".to_owned())
}

fn topic(name: &str) -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(GENERAL), name)
}

fn draft_key(name: &str) -> DraftKey {
    DraftKey::Conversation(topic(name))
}

/// A read message in the Topic "release" of Channel 3.
fn message(id: u64) -> MessageDto {
    serde_json::from_value(message_json(id)).expect("message")
}

fn message_json(id: u64) -> Value {
    json!({
        "id": id, "sender_id": 8, "sender_full_name": "Alice Example", "type": "stream",
        "stream_id": GENERAL, "subject": "release", "display_recipient": "general",
        "content": "<p>original</p>", "timestamp": 1, "flags": ["read"]
    })
}

fn message_event(id: u64, flags: &[&str]) -> Value {
    json!({"type": "message", "flags": flags, "message": message_json(id)})
}

fn moved(ids: &[u64], from: &str, to: &str) -> Value {
    json!({
        "type": "update_message", "message_id": ids[0], "message_ids": ids,
        "stream_id": GENERAL, "orig_subject": from, "subject": to
    })
}

fn ids(list: &[u64]) -> Vec<MessageId> {
    list.iter().copied().map(MessageId).collect()
}

/// The anchor of each history fetch.
fn history_fetches(effects: &[Effect]) -> Vec<Anchor> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchHistory { query, .. } => Some(query.anchor),
            _ => None,
        })
        .collect()
}

fn topic_fetches(effects: &[Effect]) -> Vec<u64> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchChannelTopics { channel_id, .. } => Some(channel_id.0),
            _ => None,
        })
        .collect()
}

fn feed_generations(effects: &[Effect]) -> Vec<u64> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchFeed { generation, .. } => Some(*generation),
            _ => None,
        })
        .collect()
}

fn sidebar_changes(effects: &[Effect]) -> Vec<&SidebarChange> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PersistSidebarChange { change, .. } => Some(change),
            _ => None,
        })
        .collect()
}

// Server restarts

#[test]
fn a_restart_event_leaves_the_account_connected_and_writes_allowed() {
    let mut client = Client::new();
    client.event(json!({"type": "restart", "server_generation": 1, "immediate": true}));
    assert_eq!(client.acct().connection, ConnectionState::Connected);

    let key = draft_key("release");
    client.type_draft(&key, "hello");
    let fx = client.ui(UiAction::SendDraft(key));
    assert!(fx.iter().any(|e| matches!(e, Effect::SendMessage { .. })));
    let fx = client.ui(UiAction::ToggleStar(MessageId(8)));
    assert!(fx.iter().any(|e| matches!(e, Effect::MarkFlags { .. })));
    assert_eq!(client.acct().write_error, None);
}

// Sending

fn sending(text: &str) -> (Client, DraftKey) {
    let key = draft_key("release");
    let mut client = Client::with_open(&topic("release"), 100..101);
    client.type_draft(&key, text);
    client.ui(UiAction::SendDraft(key.clone()));
    assert_eq!(
        client.acct().send_state,
        SendState::Sending {
            key: key.clone(),
            body: text.to_owned(),
            to: topic("release"),
        }
    );
    (client, key)
}

#[test]
fn an_unchanged_draft_is_cleared_once_sent() {
    let (mut client, key) = sending("hello");
    let revision = client.acct().draft_revision;
    let fx = client.sent(&key, Ok(200));
    assert!(matches!(&fx[..], [Effect::ClearDraft { key: k, .. }] if *k == key));
    assert_eq!(client.draft(&key), None);
    assert_eq!(client.acct().send_state, SendState::Idle);
    assert_eq!(client.acct().draft_revision, revision + 1);
}

#[test]
fn text_typed_while_sending_stays_in_the_draft() {
    for (typed, kept) in [
        ("hello\nnext thought", "next thought"),
        ("hello next", "next"),
        ("hello\tnext", "\tnext"),
        // One line break joined the texts; the second one is the user's.
        ("hello\n\nnext", "\nnext"),
    ] {
        let (mut client, key) = sending("hello");
        client.type_draft(&key, typed);
        let revision = client.acct().draft_revision;
        let fx = client.sent(&key, Ok(200));
        assert_eq!(client.draft(&key), Some(kept));
        assert_eq!(client.acct().send_state, SendState::Idle);
        assert_eq!(client.acct().draft_revision, revision + 1);
        assert!(
            matches!(&fx[..], [Effect::PersistDraft { text, .. }] if text.0 == kept),
            "the rest is saved"
        );
    }
}

#[test]
fn a_draft_that_goes_on_from_the_sent_text_is_kept_whole() {
    for (sent, typed) in [
        ("hello", "hello, and more"),
        ("hi", "hiking tomorrow?"),
        ("no", "not yet"),
        ("e", "e\u{301}clair"),
        ("\u{1f44d}", "\u{1f44d}\u{1f3fd} great"),
    ] {
        let (mut client, key) = sending(sent);
        client.type_draft(&key, typed);
        let revision = client.acct().draft_revision;
        assert!(client.sent(&key, Ok(200)).is_empty());
        assert_eq!(client.draft(&key), Some(typed));
        assert_eq!(client.acct().draft_revision, revision);
        assert_eq!(client.acct().send_state, SendState::Idle);
    }
}

#[test]
fn a_failed_send_puts_the_text_back_into_an_emptied_draft() {
    for blank in ["", " \n"] {
        let (mut client, key) = sending("hello");
        client.type_draft(&key, blank);
        let revision = client.acct().draft_revision;
        let fx = client.sent(&key, Err("Rate limited"));
        assert!(
            matches!(&fx[..], [Effect::PersistDraft { key: k, text, .. }] if *k == key && text.0 == "hello")
        );
        assert_eq!(client.draft(&key), Some("hello"));
        assert_eq!(client.acct().draft_revision, revision + 1);

        let fx = client.ui(UiAction::RetrySend(key.clone()));
        assert!(matches!(
            &fx[..],
            [Effect::SendMessage { request, .. }] if request.content == "hello"
        ));
    }

    // Text typed since is not overwritten.
    for typed in ["hello", "another message"] {
        let (mut client, key) = sending("hello");
        client.type_draft(&key, typed);
        let revision = client.acct().draft_revision;
        assert!(client.sent(&key, Err("Rate limited")).is_empty());
        assert_eq!(client.draft(&key), Some(typed));
        assert_eq!(client.acct().draft_revision, revision);
    }
}

#[test]
fn emptying_a_draft_dismisses_its_failed_send() {
    let (mut client, key) = sending("hello");
    client.sent(&key, Err("Rate limited"));
    client.type_draft(&draft_key("greetings"), "");
    assert_eq!(client.acct().send_state.key(), Some(&key), "another Draft");
    client.type_draft(&key, "");
    assert_eq!(client.acct().send_state, SendState::Idle);
}

#[test]
fn the_result_of_another_draft_does_not_end_a_running_send() {
    let (mut client, key) = sending("hello");
    let running = client.acct().send_state.clone();
    for result in [Ok(200), Err("Rate limited")] {
        assert!(client.sent(&draft_key("greetings"), result).is_empty());
        assert_eq!(client.acct().send_state, running);
    }
    client.sent(&key, Ok(201));
    assert_eq!(client.acct().send_state, SendState::Idle);
    assert_eq!(client.draft(&key), None);
}

#[test]
fn a_message_sent_from_a_detached_window_is_shown() {
    let conv = topic("release");
    let key = draft_key("release");
    let send = |client: &mut Client, key: &DraftKey| {
        client.type_draft(key, "hello");
        client.ui(UiAction::SendDraft(key.clone()));
    };
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 10);

    // Neither a refused send nor one in another Conversation moves the window.
    send(&mut client, &key);
    let fx = client.sent(&key, Err("Rate limited"));
    assert!(history_fetches(&fx).is_empty());
    send(&mut client, &draft_key("greetings"));
    let fx = client.sent(&draft_key("greetings"), Ok(1050));
    assert!(history_fetches(&fx).is_empty());
    assert!(client.acct().detached_from_live);

    send(&mut client, &key);
    let fx = client.sent(&key, Ok(1051));
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    assert!(!client.acct().detached_from_live);
    assert_eq!(client.draft(&key), None);
    client.event(message_event(1051, &["read"]));
    assert_eq!(client.window(), [1051], "shown before the page arrives");
    client.newest(&conv, (1002..1052).map(message).collect());
    assert_eq!(client.window(), (1002..1052).collect::<Vec<u64>>());

    // An attached window has the message already.
    send(&mut client, &key);
    let fx = client.sent(&key, Ok(1052));
    assert!(history_fetches(&fx).is_empty());
}

#[test]
fn an_upload_that_finishes_while_sending_stays_in_the_draft() {
    let (mut client, key) = sending("see the file");
    client.run(ModelInput::FileUploaded {
        account: id(),
        key: key.clone(),
        filename: "notes.txt".to_owned(),
        result: Ok("/user_uploads/2/ab/notes.txt".to_owned()),
    });
    client.sent(&key, Ok(200));
    assert_eq!(
        client.draft(&key),
        Some("[notes.txt](/user_uploads/2/ab/notes.txt)")
    );
}

#[test]
fn a_draft_replaced_while_sending_is_not_touched() {
    let (mut client, key) = sending("hello");
    client.type_draft(&key, "another message");
    let revision = client.acct().draft_revision;
    let fx = client.sent(&key, Ok(200));
    assert!(fx.is_empty());
    assert_eq!(client.draft(&key), Some("another message"));
    assert_eq!(client.acct().draft_revision, revision);
    assert_eq!(client.acct().send_state, SendState::Idle);
}

#[test]
fn a_send_that_fails_after_switching_is_retried_from_its_own_draft() {
    let (mut client, key) = sending("for release");
    let other = draft_key("greetings");
    client.open(&topic("greetings"));
    client.type_draft(&other, "for greetings");
    assert!(
        client.acct().send_state.is_sending(),
        "kept while switching"
    );

    client.sent(&key, Err("Rate limited"));
    let failed = SendState::Failed {
        key: key.clone(),
        error: "Rate limited".to_owned(),
    };
    assert_eq!(client.acct().send_state, failed);
    assert_eq!(client.acct().send_state.key(), Some(&key));
    assert_eq!(
        *client.acct().send_state.for_composer(Some(&other)),
        SendState::Idle,
        "the open composer shows no error of another Draft"
    );
    client.open(&topic("release"));
    assert_eq!(*client.acct().send_state.for_composer(Some(&key)), failed);
    client.open(&topic("greetings"));

    // Even when the action names the composer that is open.
    let fx = client.ui(UiAction::RetrySend(other.clone()));
    let request = fx
        .iter()
        .find_map(|e| match e {
            Effect::SendMessage {
                key: k, request, ..
            } if *k == key => Some(request),
            _ => None,
        })
        .expect("the failed Draft is sent");
    assert_eq!(request.content, "for release");
    assert_eq!(
        request.to,
        MessageDestination::Channel {
            channel_id: GENERAL,
            topic: "release".to_owned()
        }
    );
    client.sent(&key, Ok(200));
    assert_eq!(client.draft(&key), None);
    assert_eq!(client.draft(&other), Some("for greetings"));
}

// Opening a new Topic

fn new_topic_key() -> DraftKey {
    DraftKey::NewTopic {
        channel_id: ChannelId(GENERAL),
    }
}

/// Types `text` for a new Topic called `name` and sends it.
fn send_new_topic(client: &mut Client, name: &str, text: &str) -> Vec<Effect> {
    client.ui(UiAction::SetNewTopicName {
        channel_id: ChannelId(GENERAL),
        topic: name.to_owned(),
    });
    client.type_draft(&new_topic_key(), text);
    client.ui(UiAction::SendDraft(new_topic_key()))
}

/// The Topic each message of `effects` is sent to.
fn sent_to(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::SendMessage { request, .. } => match &request.to {
                MessageDestination::Channel { topic, .. } => Some(topic.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// A Client with the Topic "release" open, and the message of a new Topic on its way.
fn starting(name: &str) -> Client {
    let mut client = Client::with_open(&topic("release"), 100..101);
    let fx = send_new_topic(&mut client, name, "first post");
    assert_eq!(sent_to(&fx), [name]);
    client
}

fn message_in(id: u64, topic: &str) -> Value {
    let mut message = message_json(id);
    message["subject"] = json!(topic);
    message
}

fn event_in(id: u64, topic: &str) -> Value {
    json!({"type": "message", "flags": ["read"], "message": message_in(id, topic)})
}

fn page_of(id: u64, topic: &str) -> Vec<MessageDto> {
    serde_json::from_value(json!([message_in(id, topic)])).unwrap_or_default()
}

fn listed(client: &Client) -> Vec<(&str, u64)> {
    let topics = client.acct().topics.get(&ChannelId(GENERAL));
    topics
        .into_iter()
        .flatten()
        .map(|t| (t.name.as_str(), t.max_message_id.0))
        .collect()
}

fn assert_open(client: &Client, name: &str) {
    let conv = topic(name);
    assert_eq!(client.acct().active_conversation.as_ref(), Some(&conv));
    assert_eq!(
        client.acct().active_view,
        Some(ActiveView::Conversation(conv))
    );
}

#[test]
fn a_new_topic_opens_when_its_event_comes_before_the_send_result() {
    let mut client = starting("launch");
    client.event(event_in(200, "launch"));
    assert_open(&client, "release");
    assert_eq!(client.window(), [100]);

    let fx = client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "launch");
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    assert_eq!(listed(&client), [("launch", 200), ("release", 100)]);
    assert_eq!(client.acct().send_state, SendState::Idle);
    assert_eq!(client.draft(&new_topic_key()), None);
    assert!(client.acct().new_topic_names.is_empty());

    client.newest(&topic("launch"), page_of(200, "launch"));
    assert_eq!(client.window(), [200]);
    assert_eq!(listed(&client), [("launch", 200), ("release", 100)]);
}

#[test]
fn a_new_topic_opens_when_the_send_result_comes_before_its_event() {
    // The page can have been built with or without the message.
    for page in [page_of(200, "launch"), Vec::new()] {
        let mut client = starting("launch");
        let fx = client.sent(&new_topic_key(), Ok(200));
        assert_open(&client, "launch");
        assert_eq!(history_fetches(&fx), [Anchor::Newest]);
        assert_eq!(listed(&client), [("launch", 200), ("release", 100)]);
        let summary = client.acct().topics[&ChannelId(GENERAL)][0].clone();
        assert_eq!(
            sidebar_changes(&fx),
            [&SidebarChange::UpsertTopicMeta(ChannelId(GENERAL), summary)]
        );

        client.event(event_in(200, "launch"));
        assert_eq!(client.window(), [200], "shown before the page arrives");
        client.newest(&topic("launch"), page);
        assert_eq!(client.window(), [200]);
        assert_eq!(listed(&client), [("launch", 200), ("release", 100)]);
    }

    // The page before the event.
    let mut client = starting("launch");
    client.sent(&new_topic_key(), Ok(200));
    client.newest(&topic("launch"), page_of(200, "launch"));
    client.event(event_in(200, "launch"));
    assert_eq!(client.window(), [200]);
}

#[test]
fn a_refused_new_topic_leaves_the_view_and_can_be_retried() {
    let mut client = starting("launch");
    client.type_draft(&new_topic_key(), "");
    let fx = client.sent(&new_topic_key(), Err("Rate limited"));
    assert!(history_fetches(&fx).is_empty());
    assert_open(&client, "release");
    assert_eq!(client.window(), [100]);
    assert_eq!(listed(&client), [("release", 100)]);
    assert_eq!(client.draft(&new_topic_key()), Some("first post"));
    assert_eq!(client.acct().new_topics_opened, 0);

    let fx = client.ui(UiAction::RetrySend(new_topic_key()));
    assert_eq!(sent_to(&fx), ["launch"]);
    client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "launch");
    assert_eq!(client.acct().new_topics_opened, 1);
}

#[test]
fn a_new_topic_that_exists_in_another_case_opens_the_existing_one() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    client.event(event_in(150, "Año Nuevo"));
    client.event(event_in(151, "other"));
    let fx = send_new_topic(&mut client, " AÑO nuevo ", "first post");
    assert_eq!(sent_to(&fx), ["Año Nuevo"], "the message joins the Topic");
    client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "Año Nuevo");
    let topics = [("Año Nuevo", 200), ("other", 151), ("release", 100)];
    assert_eq!(listed(&client), topics);
    client.event(event_in(200, "Año Nuevo"));
    assert_eq!(client.window(), [200]);
    assert_eq!(listed(&client), topics);

    // The Topic list came while the message was on its way.
    let mut client = starting("LAUNCH");
    client.event(event_in(150, "launch"));
    client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "launch");
    assert_eq!(listed(&client), [("launch", 200), ("release", 100)]);

    // An exact match goes before a newer one in another case.
    let mut client = Client::with_open(&topic("release"), 100..101);
    client.event(event_in(150, "launch"));
    client.event(event_in(151, "Launch"));
    let fx = send_new_topic(&mut client, "launch", "first post");
    assert_eq!(sent_to(&fx), ["launch"]);
}

#[test]
fn a_new_topic_opens_under_the_name_its_event_gave_it() {
    let mut client = starting("a name that the server cuts short");
    client.event(event_in(200, "a name that..."));
    client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "a name that...");
    assert_eq!(listed(&client), [("a name that...", 200), ("release", 100)]);
}

#[test]
fn a_message_without_a_topic_name_opens_the_unnamed_topic() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    assert!(client.acct().feature_level >= 334);
    client.type_draft(&new_topic_key(), "first post");
    let fx = client.ui(UiAction::SendDraft(new_topic_key()));
    assert_eq!(sent_to(&fx), [""]);
    client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "");
    assert_eq!(listed(&client), [("", 200), ("release", 100)]);
    client.event(event_in(200, ""));
    assert_eq!(client.window(), [200]);
}

#[test]
fn a_new_topic_named_like_the_open_one_counts_as_opened() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    send_new_topic(&mut client, "Release", "first post");
    client.event(event_in(200, "release"));
    assert_eq!(client.window(), [100, 200]);
    let fx = client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "release");
    assert_eq!(client.acct().new_topics_opened, 1);
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    client.newest(&topic("release"), vec![message(100), message(200)]);
    assert_eq!(client.window(), [100, 200]);
}

#[test]
fn text_typed_while_a_new_topic_is_sent_stays_in_the_new_topic_draft() {
    let mut client = starting("launch");
    client.type_draft(&new_topic_key(), "first post\nnext thought");
    client.sent(&new_topic_key(), Ok(200));
    assert_open(&client, "launch");
    assert_eq!(client.draft(&new_topic_key()), Some("next thought"));
    assert_eq!(
        client.acct().new_topic_names.get(&ChannelId(GENERAL)),
        Some(&"launch".to_owned())
    );
}

// Failed fetches

#[test]
fn a_failed_history_page_is_fetched_again_on_reconnect() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.history_failed(&conv, None);
    assert_eq!(client.acct().history_error.as_deref(), Some("Timed out"));

    assert!(
        client.connection(ConnectionState::Connected).is_empty(),
        "already connected"
    );
    let fx = client.reconnect();
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    assert_eq!(client.acct().history_error, None);
    client.newest(&conv, vec![message(100)]);

    // An older page is asked for again with the same anchor, and only once.
    client.load_older(&conv, 100);
    client.history_failed(&conv, Some(100));
    let fx = client.reconnect();
    assert_eq!(history_fetches(&fx), [Anchor::Message(100)]);
    client.older(&conv, 100, vec![message(90)], false);
    assert!(history_fetches(&client.reconnect()).is_empty());
    assert_eq!(client.window(), [90, 100]);
    // Neither the failed fetch nor its repetition is still on its way.
    assert!(history_fetches(&client.register(true, |_| {})).is_empty());

    // A failure for a Conversation that is no longer open shows nothing.
    client.open(&topic("greetings"));
    client.history_failed(&conv, None);
    assert_eq!(client.acct().history_error, None);
}

#[test]
fn a_failed_newest_page_is_not_forgotten_when_an_older_page_arrives() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.cached(&conv, 100..110);
    client.load_older(&conv, 100);
    client.history_failed(&conv, None);
    // The older page is still in flight, with the events to replay over it.
    client.event(json!({"type": "delete_message", "message_ids": [95]}));
    client.older(&conv, 100, (90..100).map(message).collect(), false);
    assert!(!client.window().contains(&95));
    assert!(client.acct().messages.is_awaiting_resync());
    assert_eq!(client.acct().history_error.as_deref(), Some("Timed out"));

    assert_eq!(history_fetches(&client.reconnect()), [Anchor::Newest]);
    client.newest(&conv, (100..120).map(message).collect());
    assert_eq!(client.acct().history_error, None);
    assert!(!client.acct().messages.is_awaiting_resync());
}

#[test]
fn every_page_lost_in_an_outage_is_fetched_again() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.cached(&conv, 100..110);
    client.load_older(&conv, 100);
    client.history_failed(&conv, None);
    client.history_failed(&conv, Some(100));
    client.history_failed(&conv, Some(100));
    let fx = client.reconnect();
    assert_eq!(history_fetches(&fx), [Anchor::Newest, Anchor::Message(100)]);
}

#[test]
fn a_page_that_failed_is_not_fetched_after_leaving_its_conversation() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.load_older(&conv, 100);
    client.history_failed(&conv, Some(100));
    client.open(&topic("greetings"));
    assert!(history_fetches(&client.reconnect()).is_empty());
}

#[test]
fn failed_fetches_are_retried_on_request_while_connected() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.load_older(&conv, 100);
    client.history_failed(&conv, Some(100));
    client.run(ModelInput::TopicsFailed {
        account: id(),
        channel_id: ChannelId(2),
        error: "Rate limited".to_owned(),
    });
    client.connection(ConnectionState::Offline);
    assert!(client.ui(UiAction::RetryFailedFetches).is_empty());
    assert!(client.acct().history_error.is_some(), "kept for later");

    client.app.accounts[0].connection = ConnectionState::Connected;
    let fx = client.ui(UiAction::RetryFailedFetches);
    assert_eq!(history_fetches(&fx), [Anchor::Message(100)]);
    assert_eq!(topic_fetches(&fx), [2]);
    assert_eq!(client.acct().history_error, None);
    assert!(client.acct().topics_errors.is_empty());
    assert!(client.ui(UiAction::RetryFailedFetches).is_empty(), "once");

    client.ui(UiAction::OpenView(ActiveView::Mentions));
    let generation = client.acct().feed_generation;
    client.run(ModelInput::FeedFailed {
        account: id(),
        view: ActiveView::Mentions,
        generation,
        error: "Rate limited".to_owned(),
    });
    let fx = client.ui(UiAction::RetryFailedFetches);
    assert_eq!(feed_generations(&fx), [generation + 1]);
}

#[test]
fn an_offline_search_runs_on_the_server_after_reconnecting() {
    let query = "hello".to_owned();
    let view = ActiveView::Search {
        query: query.clone(),
    };
    let searched_offline = || {
        let mut client = Client::new();
        client.connection(ConnectionState::Offline);
        let fx = client.ui(UiAction::Search(query.clone()));
        assert!(matches!(&fx[..], [Effect::SearchLocal { .. }]));
        client.run(ModelInput::LocalSearchLoaded {
            account: id(),
            query: query.clone(),
            messages: Vec::new(),
        });
        assert!(client.acct().search_is_local);
        client
    };
    let mut client = searched_offline();
    let fx = client.connection(ConnectionState::Connected);
    assert!(matches!(&fx[..], [Effect::FetchFeed { view: v, .. }] if *v == view));
    client.feed(view, vec![message(100)]);
    assert!(!client.acct().search_is_local);
    assert_eq!(client.acct().feed_messages.len(), 1);
    assert!(feed_generations(&client.reconnect()).is_empty());

    // A registration connects the Account as well.
    let mut client = searched_offline();
    assert_eq!(feed_generations(&client.register(true, |_| {})).len(), 1);
}

#[test]
fn a_failed_feed_stops_loading_and_is_fetched_again_on_reconnect() {
    let mut client = Client::new();
    client.ui(UiAction::OpenView(ActiveView::CombinedFeed));
    let generation = client.acct().feed_generation;
    let failure = |generation| ModelInput::FeedFailed {
        account: id(),
        view: ActiveView::CombinedFeed,
        generation,
        error: "Timed out".to_owned(),
    };
    client.run(failure(generation - 1));
    assert!(client.acct().feed_loading, "an older request failed");
    client.run(failure(generation));
    assert!(!client.acct().feed_loading);
    assert_eq!(client.acct().feed_error.as_deref(), Some("Timed out"));

    client.connection(ConnectionState::Offline);
    let fx = client.connection(ConnectionState::Connected);
    assert_eq!(feed_generations(&fx), [generation + 1]);
    assert!(client.acct().feed_loading);
    assert_eq!(client.acct().feed_error, None);
    client.feed(ActiveView::CombinedFeed, vec![message(100)]);
    assert_eq!(client.acct().feed_messages.len(), 1);
}

#[test]
fn failed_topic_lists_are_fetched_again_on_reconnect() {
    let mut client = Client::new();
    for channel in [2, 3] {
        client.run(ModelInput::TopicsFailed {
            account: id(),
            channel_id: ChannelId(channel),
            error: "Rate limited".to_owned(),
        });
    }
    assert_eq!(client.acct().topics_errors.len(), 2);
    client.connection(ConnectionState::Offline);
    let fx = client.connection(ConnectionState::Connected);
    assert_eq!(topic_fetches(&fx), [2, 3]);
    assert!(client.acct().topics_errors.is_empty());
}

#[test]
fn debug_output_of_the_failures_names_no_topic_or_query() {
    let inputs = [
        ModelInput::HistoryFailed {
            account: id(),
            conversation: topic("swordfish"),
            before_id: Some(MessageId(7)),
            error: "Timed out".to_owned(),
        },
        ModelInput::FeedFailed {
            account: id(),
            view: ActiveView::Search {
                query: "swordfish".to_owned(),
            },
            generation: 1,
            error: "Timed out".to_owned(),
        },
        ModelInput::TopicsFailed {
            account: id(),
            channel_id: ChannelId(2),
            error: "Timed out".to_owned(),
        },
        ModelInput::TopicVisibilityUpdated {
            account: id(),
            channel_id: ChannelId(2),
            topic: "swordfish".to_owned(),
            previous_policy: VisibilityPolicy::None,
            result: Err("Timed out".to_owned()),
        },
    ];
    for input in inputs {
        let text = format!("{input:?}");
        assert!(!text.contains("swordfish"), "{text}");
        assert!(text.contains("Timed out"), "{text}");
    }
    let state = SendState::Sending {
        key: DraftKey::NewTopic {
            channel_id: ChannelId(2),
        },
        body: "swordfish".to_owned(),
        to: topic("swordfish"),
    };
    assert!(!format!("{state:?}").contains("swordfish"));
}

// Refused writes

#[test]
fn messages_seen_while_offline_stay_unread() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.event(message_event(101, &[]));
    let unread = client.app.total_unread();
    for state in [
        ConnectionState::Offline,
        ConnectionState::Connecting,
        ConnectionState::Backoff {
            attempt: 1,
            retry_in_ms: 10,
        },
    ] {
        client.connection(state);
        assert!(
            client
                .ui(UiAction::MarkMessagesRead(ids(&[101])))
                .is_empty()
        );
        assert_eq!(client.app.total_unread(), unread);
    }
    client.connection(ConnectionState::Connected);
    let fx = client.ui(UiAction::MarkMessagesRead(ids(&[101])));
    assert!(fx.iter().any(|e| matches!(e, Effect::MarkFlags { .. })));
    assert_eq!(client.app.total_unread(), unread - 1);
}

#[test]
fn a_refused_read_restores_counts_mentions_and_the_open_message() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.event(message_event(101, &["mentioned"]));
    client.event(message_event(102, &["topic_wildcard_mentioned"]));
    client.event(message_event(103, &[]));
    let before = client.acct().clone();

    for action in [
        UiAction::MarkMessagesRead(ids(&[101, 102, 103])),
        UiAction::MarkConversationRead(conv.clone()),
        UiAction::MarkChannelRead(ChannelId(GENERAL)),
    ] {
        let fx = client.ui(action);
        assert_eq!(
            client.acct().unread.channel_unread_ids(ChannelId(3)).len(),
            {
                // The fixture has two unread messages in another Topic of the Channel.
                let whole_channel = matches!(&fx[0], Effect::MarkFlagsForNarrow { .. });
                if whole_channel { 0 } else { 2 }
            }
        );
        assert!(client.acct().messages.iter().all(|m| m.has_flag("read")));

        client.flags_result(&fx, Err("Offline"));
        assert_eq!(client.acct().unread, before.unread);
        assert_eq!(client.acct().messages, before.messages);
        assert_eq!(client.acct().write_error.as_deref(), Some("Offline"));
    }
}

#[test]
fn a_read_confirmed_by_the_server_is_not_rolled_back() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.event(message_event(101, &[]));
    client.event(message_event(102, &[]));
    let unread = client.app.total_unread();
    let fx = client.ui(UiAction::MarkMessagesRead(ids(&[101, 102])));
    // Another client marked one of them read, then this client's request failed.
    client.event(json!({
        "type": "update_message_flags", "op": "add", "flag": "read", "messages": [101], "all": false
    }));
    client.flags_result(&fx, Err("Timed out"));
    assert!(!client.acct().unread.is_unread(MessageId(101)));
    assert!(client.acct().unread.is_unread(MessageId(102)));
    assert_eq!(client.app.total_unread(), unread - 1);

    let fx = client.ui(UiAction::MarkMessagesRead(ids(&[102])));
    client.flags_result(&fx, Ok(()));
    client.flags_result(&fx, Err("A late duplicate"));
    assert!(!client.acct().unread.is_unread(MessageId(102)));
}

#[test]
fn a_refused_star_is_undone() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    let starred = |client: &Client| {
        let flag = client
            .acct()
            .messages
            .get(MessageId(100))
            .unwrap()
            .has_flag("starred");
        assert_eq!(flag, client.acct().starred_ids.contains(&MessageId(100)));
        flag
    };
    let star = client.ui(UiAction::ToggleStar(MessageId(100)));
    assert!(starred(&client));
    client.flags_result(&star, Err("Offline"));
    assert!(!starred(&client));

    let star = client.ui(UiAction::ToggleStar(MessageId(100)));
    client.flags_result(&star, Ok(()));
    let unstar = client.ui(UiAction::ToggleStar(MessageId(100)));
    assert!(!starred(&client));
    client.flags_result(&unstar, Err("Offline"));
    assert!(starred(&client));

    // An event that arrives before the refusal is newer than the local change.
    let unstar = client.ui(UiAction::ToggleStar(MessageId(100)));
    client.event(json!({
        "type": "update_message_flags", "op": "remove", "flag": "starred", "messages": [100],
        "all": false
    }));
    client.flags_result(&unstar, Err("Timed out"));
    assert!(!starred(&client));
}

#[test]
fn a_refused_visibility_change_restores_the_previous_policy() {
    let mut client = Client::new();
    let channel = ChannelId(4);
    let policy = |client: &Client| client.acct().unread.topic_policy(channel, "rich-content");
    assert_eq!(policy(&client), VisibilityPolicy::Followed);
    let mute = |client: &mut Client| {
        let fx = client.ui(UiAction::SetTopicVisibility {
            channel_id: channel,
            topic: "rich-content".to_owned(),
            policy: VisibilityPolicy::Muted,
        });
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::UpdateUserTopic {
                policy: VisibilityPolicy::Muted,
                previous_policy: VisibilityPolicy::Followed,
                ..
            }
        )));
    };
    let refused = || ModelInput::TopicVisibilityUpdated {
        account: id(),
        channel_id: channel,
        topic: "rich-content".to_owned(),
        previous_policy: VisibilityPolicy::Followed,
        result: Err("Refused".to_owned()),
    };
    let unread = client.app.total_unread();
    mute(&mut client);
    assert_eq!(policy(&client), VisibilityPolicy::Muted);
    let fx = client.run(refused());
    assert_eq!(policy(&client), VisibilityPolicy::Followed);
    assert_eq!(client.app.total_unread(), unread);
    assert!(fx.iter().any(|e| matches!(e, Effect::SetTrayBadge { .. })));
    assert_eq!(client.acct().write_error.as_deref(), Some("Refused"));

    // The event says the change was made, whatever the request returned.
    mute(&mut client);
    client.event(json!({
        "type": "user_topic", "stream_id": 4, "topic_name": "Rich-Content",
        "last_updated": 1, "visibility_policy": 1
    }));
    client.run(refused());
    assert_eq!(policy(&client), VisibilityPolicy::Muted);
}

#[test]
fn a_new_registration_outranks_a_late_refusal() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    let star = client.ui(UiAction::ToggleStar(MessageId(100)));
    client.ui(UiAction::SetTopicVisibility {
        channel_id: ChannelId(4),
        topic: "rich-content".to_owned(),
        policy: VisibilityPolicy::Muted,
    });
    // The server did both before it answered with an error.
    client.register(true, |raw| {
        raw["starred_messages"] = json!([100]);
        for t in raw["user_topics"].as_array_mut().unwrap() {
            if t["topic_name"] == "rich-content" {
                t["visibility_policy"] = json!(1);
            }
        }
    });
    client.flags_result(&star, Err("Timed out"));
    client.run(ModelInput::TopicVisibilityUpdated {
        account: id(),
        channel_id: ChannelId(4),
        topic: "rich-content".to_owned(),
        previous_policy: VisibilityPolicy::Followed,
        result: Err("Timed out".to_owned()),
    });
    assert!(client.acct().starred_ids.contains(&MessageId(100)));
    assert_eq!(
        client
            .acct()
            .unread
            .topic_policy(ChannelId(4), "rich-content"),
        VisibilityPolicy::Muted
    );
}

#[test]
fn a_refused_read_does_not_bring_back_a_mention_that_was_edited_out() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    let (mentions, count) = {
        let unread = &client.acct().unread;
        (unread.mention_ids(), unread.mention_count())
    };
    client.event(message_event(101, &["mentioned"]));
    client.event(message_event(102, &["topic_wildcard_mentioned"]));
    client.event(message_event(103, &[]));
    client.event(message_event(104, &[]));
    let fx = client.ui(UiAction::MarkMessagesRead(ids(&[101, 102, 103, 104])));
    for (message, flags) in [
        (101, json!([])),
        (102, json!([])),
        (103, json!(["mentioned"])),
        (104, json!(["stream_wildcard_mentioned"])),
    ] {
        client.event(json!({
            "type": "update_message", "message_id": message, "message_ids": [message],
            "stream_id": GENERAL, "rendered_content": "<p>edited</p>", "flags": flags
        }));
    }
    client.flags_result(&fx, Err("Refused"));
    let unread = &client.acct().unread;
    assert!((101..105).all(|id| unread.is_unread(MessageId(id))));
    assert_eq!(
        unread.mention_ids(),
        [mentions, ids(&[103])].concat(),
        "an edit can add a mention as well"
    );
    assert_eq!(unread.mention_count(), count + 2);
}

#[test]
fn a_refused_read_follows_its_message_to_another_topic() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    client.event(message_event(101, &[]));
    let fx = client.ui(UiAction::MarkMessagesRead(ids(&[101])));
    client.event(moved(&[101], "release", "design"));
    client.flags_result(&fx, Err("Refused"));
    let unread = &client.acct().unread;
    assert_eq!(unread.unread_ids(&topic("design")), ids(&[101]));
    assert!(unread.unread_ids(&topic("release")).is_empty());
}

#[test]
fn a_refused_read_in_a_channel_the_user_left_restores_nothing() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    client.event(message_event(101, &[]));
    let fx = client.ui(UiAction::MarkMessagesRead(ids(&[101])));
    client.event(json!({
        "type": "subscription", "op": "remove",
        "subscriptions": [{"stream_id": GENERAL, "name": "general"}]
    }));
    let unread = client.app.total_unread();
    client.flags_result(&fx, Err("Refused"));
    assert!(!client.acct().unread.is_unread(MessageId(101)));
    assert_eq!(client.app.total_unread(), unread);
}

#[test]
fn a_reaction_is_taken_back_from_a_feed_view() {
    let mut client = Client::new();
    client.ui(UiAction::OpenView(ActiveView::CombinedFeed));
    let mut dto = message_json(100);
    dto["reactions"] = json!([{
        "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji",
        "user_id": ME
    }]);
    client.feed(
        ActiveView::CombinedFeed,
        vec![serde_json::from_value(dto).unwrap()],
    );
    assert!(client.acct().messages.is_empty());
    for (code, adds) in [("1f389", false), ("1f44d", true)] {
        let fx = client.ui(UiAction::ToggleReaction {
            message_id: MessageId(100),
            emoji_name: "emoji".to_owned(),
            emoji_code: code.to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
        });
        assert!(matches!(&fx[..], [Effect::ToggleReaction { add, .. }] if *add == adds));
    }
}

// Paging back

#[test]
fn an_older_page_removes_the_cached_messages_it_lacks() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..110);
    // Cached rows, of which the server has deleted 82 and 84.
    client.cached(&conv, [70, 80, 82, 84, 90].into_iter());
    client.load_older(&conv, 100);
    // Moved into the Conversation after the server built the page.
    client.event(moved(&[85], "greetings", "release"));
    let fx = client.older(&conv, 100, [80, 90].map(message).to_vec(), false);
    let (reconcile, persist) = (&fx[0], &fx[1]);
    assert_eq!(
        *reconcile,
        Effect::ReconcileConversationRange {
            account: id(),
            conversation: conv.clone(),
            kept_ids: ids(&[80, 90]),
            min_id: Some(MessageId(80)),
            before_id: MessageId(100),
            found_oldest: false,
            live_ids: ids(&[85]),
        }
    );
    assert!(matches!(persist, Effect::PersistMessages { messages, .. } if messages.len() == 2));
    // Nothing says whether messages are missing between 70 and 80. The next page brings 70 back.
    assert_eq!(client.window()[..3], [80, 90, 100]);
    let oldest = client.window()[0];
    let fx = client.load_older(&conv, oldest);
    assert_eq!(history_fetches(&fx), [Anchor::Message(80)]);
    client.older(&conv, 80, [60, 70, 75].map(message).to_vec(), false);
    assert_eq!(client.window()[..6], [60, 70, 75, 80, 90, 100]);
}

#[test]
fn a_page_that_reaches_the_first_message_leaves_no_row_below_it() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..110);
    client.cached(&conv, [70, 90].into_iter());
    client.load_older(&conv, 100);
    client.older(&conv, 100, [80, 90].map(message).to_vec(), true);
    assert_eq!(client.window()[..3], [80, 90, 100], "70 was deleted");
}

#[test]
fn an_older_page_that_reaches_the_first_message_leaves_no_lower_bound() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    let range = |fx: &[Effect]| {
        fx.iter().find_map(|e| match e {
            Effect::ReconcileConversationRange {
                kept_ids,
                min_id,
                found_oldest,
                ..
            } => Some((kept_ids.clone(), *min_id, *found_oldest)),
            _ => None,
        })
    };
    client.load_older(&conv, 100);
    let fx = client.older(&conv, 100, vec![message(90)], true);
    assert_eq!(range(&fx), Some((ids(&[90]), None, true)));

    // Empty pages: proof that nothing is left only with `found_oldest`.
    client.load_older(&conv, 90);
    let fx = client.older(&conv, 90, Vec::new(), true);
    assert_eq!(range(&fx), Some((Vec::new(), None, true)));
    client.load_older(&conv, 90);
    assert!(client.older(&conv, 90, Vec::new(), false).is_empty());
    assert_eq!(client.window(), [90, 100]);
}

#[test]
fn a_message_deleted_while_an_older_page_was_on_its_way_stays_deleted() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.load_older(&conv, 100);
    client.event(json!({"type": "delete_message", "message_ids": [80, 85]}));
    let fx = client.older(&conv, 100, [80, 85, 90].map(message).to_vec(), false);
    assert_eq!(client.window(), [90, 100]);
    // The range still starts where the server's page did.
    assert!(matches!(
        &fx[0],
        Effect::ReconcileConversationRange { kept_ids, min_id: Some(MessageId(80)), .. }
            if *kept_ids == ids(&[90])
    ));
    assert!(matches!(&fx[1], Effect::PersistMessages { messages, .. } if messages.len() == 1));
}

/// Pages back from message 1000, `pages` pages of [`HISTORY_PAGE`] each.
fn page_back(client: &mut Client, conv: &ConversationKey, pages: u64) {
    let size = u64::from(HISTORY_PAGE);
    for page in 0..pages {
        let oldest = client.window()[0];
        assert_eq!(oldest, 1000 - page * size, "the window start advances");
        let fx = client.load_older(conv, oldest);
        assert_eq!(history_fetches(&fx), [Anchor::Message(oldest)]);
        client.older(
            conv,
            oldest,
            (oldest - size..oldest).map(message).collect(),
            false,
        );
    }
}

#[test]
fn paging_back_past_the_window_capacity_keeps_going() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 7);
    assert_eq!(client.window().len(), MESSAGE_WINDOW_CAPACITY);
    assert!(!client.acct().detached_from_live, "exactly full");

    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 10);
    assert_eq!(client.window(), (500..900).collect::<Vec<u64>>());
    assert!(client.acct().detached_from_live);

    // New messages are saved and counted but not put next to messages 200 IDs older.
    let unread = client.app.total_unread();
    let fx = client.event(message_event(1050, &[]));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::PersistMessages { .. }))
    );
    assert_eq!(client.app.total_unread(), unread + 1);
    assert_eq!(client.window().last(), Some(&899));

    let fx = client.ui(UiAction::JumpToLatest);
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    assert!(!client.acct().detached_from_live);
    client.event(message_event(1051, &["read"]));
    client.newest(&conv, (1001..1051).map(message).collect());
    assert_eq!(client.window(), (1001..1052).collect::<Vec<u64>>());
}

#[test]
fn reopening_or_a_newest_page_that_meets_the_window_ends_the_detachment() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 10);
    client.newest(&conv, (1000..1050).map(message).collect());
    assert!(client.acct().detached_from_live, "100 messages are missing");
    assert_eq!(client.window().last(), Some(&899));
    client.newest(&conv, (880..930).map(message).collect());
    assert!(!client.acct().detached_from_live);
    assert_eq!(client.window().last(), Some(&929));

    page_back_once_more(&mut client, &conv);
    assert!(client.acct().detached_from_live);
    client.open(&conv);
    assert!(!client.acct().detached_from_live);

    // A new queue replaces the window with the newest page as well.
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 10);
    client.register(false, |_| {});
    assert!(!client.acct().detached_from_live);
    client.newest(&conv, (1000..1050).map(message).collect());
    assert_eq!(client.window(), (1000..1050).collect::<Vec<u64>>());
}

/// A window of messages 600 to 999, detached from the live edge at 1049.
fn detached(conv: &ConversationKey) -> Client {
    let mut client = Client::with_open(conv, 1000..1050);
    page_back(&mut client, conv, 8);
    assert_eq!(client.window(), (600..1000).collect::<Vec<u64>>());
    assert!(client.acct().detached_from_live);
    client
}

#[test]
fn a_message_that_overtakes_the_page_ending_a_detachment_is_not_lost() {
    let conv = topic("release");
    let mut client = detached(&conv);
    let fx = client.event(moved(&[1020], "greetings", "release"));
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    // The server builds the page, up to 1049, before it accepts 1050.
    client.event(message_event(1050, &["read"]));
    let fx = client.newest(&conv, (999..1050).map(message).collect());
    assert_eq!(history_fetches(&fx), [Anchor::Newest], "1050 is missing");
    assert!(client.acct().detached_from_live);
    client.event(message_event(1051, &["read"]));
    assert!(!client.window().contains(&1051), "not next to a hole");

    let fx = client.newest(&conv, (1002..1052).map(message).collect());
    assert!(history_fetches(&fx).is_empty());
    assert!(!client.acct().detached_from_live);
    client.event(message_event(1052, &["read"]));
    assert_eq!(client.window(), (653..1053).collect::<Vec<u64>>());

    // A message that the page has, or that is gone again, does not keep the window detached.
    let mut client = detached(&conv);
    client.event(moved(&[1020], "greetings", "release"));
    client.event(message_event(1050, &["read"]));
    client.event(message_event(1051, &["read"]));
    client.event(json!({"type": "delete_message", "message_ids": [1051]}));
    let fx = client.newest(&conv, (999..1051).map(message).collect());
    assert!(history_fetches(&fx).is_empty());
    assert!(!client.acct().detached_from_live);
}

#[test]
fn a_detached_window_that_loses_every_message_returns_to_the_newest() {
    let conv = topic("release");
    let all: Vec<u64> = (600..1000).collect();
    type Empty<'a> = &'a dyn Fn(&mut Client) -> Vec<Effect>;
    let empty_it: [Empty; 3] = [
        &|client| client.event(json!({"type": "delete_message", "message_ids": all})),
        &|client| client.event(moved(&all, "release", "greetings")),
        // The server has nothing left before message 1000.
        &|client| {
            client.load_older(&conv, 1000);
            client.older(&conv, 1000, Vec::new(), true)
        },
    ];
    for (i, empty) in empty_it.into_iter().enumerate() {
        let mut client = detached(&conv);
        let fx = empty(&mut client);
        assert!(client.window().is_empty(), "case {i}");
        assert!(!client.acct().detached_from_live, "case {i}");
        assert_eq!(history_fetches(&fx), [Anchor::Newest], "case {i}");
        client.event(message_event(1050, &["read"]));
        assert_eq!(client.window(), [1050], "case {i}");
        client.newest(&conv, (1000..1051).map(message).collect());
        assert_eq!(client.window(), (1000..1051).collect::<Vec<u64>>());
    }

    // One message left keeps the window where the user is reading.
    let mut client = detached(&conv);
    let fx = client.event(json!({"type": "delete_message", "message_ids": all[1..]}));
    assert!(history_fetches(&fx).is_empty());
    assert!(client.acct().detached_from_live);
}

#[test]
fn an_older_page_is_added_only_next_to_the_window() {
    let conv = topic("release");
    let older = || (90..100).map(message).collect::<Vec<_>>();
    // The message it was asked to end before is gone. The window says nothing about what is
    // between 99 and 101, so the page is asked for again, up to 101.
    let mut client = Client::with_open(&conv, 100..110);
    client.load_older(&conv, 100);
    client.event(json!({"type": "delete_message", "message_ids": [100]}));
    let fx = client.older(&conv, 100, older(), false);
    assert_eq!(client.window(), (101..110).collect::<Vec<u64>>());
    assert_eq!(history_fetches(&fx), [Anchor::Message(101)]);
    let fx = client.older(&conv, 101, older(), false);
    assert!(history_fetches(&fx).is_empty());
    assert_eq!(
        client.window(),
        [(90..100), (101..110)].map(Vec::from_iter).concat()
    );

    // The window was filled anew, hundreds of messages later.
    let mut client = Client::with_open(&conv, 100..110);
    client.load_older(&conv, 100);
    client.ui(UiAction::JumpToLatest);
    client.newest(&conv, (1000..1050).map(message).collect());
    let fx = client.older(&conv, 100, older(), false);
    assert_eq!(client.window(), (1000..1050).collect::<Vec<u64>>());
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::PersistMessages { messages, .. } if messages.len() == 10)),
        "saved all the same"
    );
}

#[test]
fn an_older_page_whose_anchor_was_deleted_stays_out_of_a_window_filled_anew() {
    let conv = topic("release");
    let page = || (90..100).map(message).collect::<Vec<_>>();
    let mut client = Client::with_open(&conv, 100..110);
    client.load_older(&conv, 100);
    client.event(json!({"type": "delete_message", "message_ids": [100]}));
    client.ui(UiAction::JumpToLatest);
    client.newest(&conv, (1000..1050).map(message).collect());
    let fx = client.older(&conv, 100, page(), false);
    assert_eq!(client.window(), (1000..1050).collect::<Vec<u64>>());
    assert!(
        history_fetches(&fx).is_empty(),
        "nobody waits for older messages after jumping to the latest"
    );

    // A full window that lost its oldest messages to new ones is not next to the page either.
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 7);
    assert_eq!(client.window(), (650..1050).collect::<Vec<u64>>());
    client.load_older(&conv, 650);
    client.event(json!({"type": "delete_message", "message_ids": [650]}));
    for id in 1050..1055 {
        client.event(message_event(id, &["read"]));
    }
    let fx = client.older(&conv, 650, (600..650).map(message).collect(), false);
    assert_eq!(client.window(), (655..1055).collect::<Vec<u64>>());
    assert_eq!(history_fetches(&fx), [Anchor::Message(655)]);
}

/// The failed page, retried by [`UiAction::RetryFailedFetches`] or by a new queue that keeps the
/// window.
fn retries() -> [fn(&mut Client) -> Vec<Effect>; 2] {
    [
        |client| client.ui(UiAction::RetryFailedFetches),
        |client| client.register(true, |_| {}),
    ]
}

#[test]
fn retrying_an_older_page_whose_anchor_was_deleted_adds_messages() {
    let conv = topic("release");
    for retry in retries() {
        let mut client = Client::with_open(&conv, 100..110);
        client.load_older(&conv, 100);
        client.history_failed(&conv, Some(100));
        client.event(json!({"type": "delete_message", "message_ids": [100]}));
        let fx = retry(&mut client);
        assert_eq!(history_fetches(&fx), [Anchor::Message(101)]);
        let fx = client.older(&conv, 101, (90..100).map(message).collect(), false);
        assert!(history_fetches(&fx).is_empty());
        assert_eq!(
            client.window()[..11],
            [Vec::from_iter(90..100), vec![101]].concat()
        );
        assert_eq!(client.acct().history_error, None);
    }
}

#[test]
fn retrying_from_a_deleted_anchor_above_cached_rows_leaves_no_hole() {
    let conv = topic("release");
    for retry in retries() {
        let mut client = Client::with_open(&conv, 100..110);
        client.load_older(&conv, 100);
        client.cached(&conv, 1..6);
        client.history_failed(&conv, Some(100));
        client.event(json!({"type": "delete_message", "message_ids": [100]}));
        // The page before 1 would leave 6 to 99 out for good.
        let fx = retry(&mut client);
        assert_eq!(history_fetches(&fx), [Anchor::Message(100)]);
        client.older(&conv, 100, (50..100).map(message).collect(), false);
        assert_eq!(
            client.window()[..51],
            [Vec::from_iter(50..100), vec![101]].concat()
        );
    }
}

#[test]
fn pages_that_fail_with_a_lost_anchor_are_retried_as_one() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..110);
    for id in [100, 101] {
        client.load_older(&conv, id);
        client.history_failed(&conv, Some(id));
        client.event(json!({"type": "delete_message", "message_ids": [id]}));
    }
    let fx = client.ui(UiAction::RetryFailedFetches);
    assert_eq!(history_fetches(&fx), [Anchor::Message(102)]);
}

#[test]
fn an_older_page_overtaken_by_live_messages_is_followed_by_one_more() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 7);
    assert_eq!(client.window().len(), MESSAGE_WINDOW_CAPACITY);
    let mut next = 1050;
    // Each new message pushes the oldest one out of the full window.
    let mut live = |client: &mut Client| {
        client.event(message_event(next, &["read"]));
        next += 1;
    };
    let page = |before: u64| (before - 50..before).map(message).collect::<Vec<_>>();

    client.load_older(&conv, 650);
    live(&mut client);
    let fx = client.older(&conv, 650, page(650), false);
    assert_eq!(client.window()[0], 651);
    assert_eq!(history_fetches(&fx), [Anchor::Message(651)]);
    // It is overtaken as well. A third fetch could be too, and so on.
    live(&mut client);
    let fx = client.older(&conv, 651, page(651), false);
    assert_eq!(client.window()[0], 652);
    assert!(history_fetches(&fx).is_empty(), "one per press");

    // The next press gets its own.
    client.load_older(&conv, 652);
    live(&mut client);
    let fx = client.older(&conv, 652, page(652), false);
    assert_eq!(history_fetches(&fx), [Anchor::Message(653)]);
    client.older(&conv, 653, page(653), false);
    assert_eq!(client.window()[0], 603);

    // A page nobody waits for any more is not followed.
    client.load_older(&conv, 603);
    client.open(&conv);
    client.newest(&conv, (1003..1053).map(message).collect());
    let fx = client.older(&conv, 603, page(603), false);
    assert!(history_fetches(&fx).is_empty());
    assert_eq!(client.window()[0], 1003);
}

#[test]
fn cached_rows_detach_a_full_window_and_do_not_join_a_detached_one() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 7);
    assert!(!client.acct().detached_from_live, "exactly full");
    client.cached(&conv, 640..650);
    assert!(client.acct().detached_from_live);
    assert_eq!(client.window(), (640..1040).collect::<Vec<u64>>());

    // Rows on both sides of the gap at 1040.
    client.cached(&conv, 1030..1050);
    assert_eq!(client.window(), (640..1040).collect::<Vec<u64>>());
}

fn page_back_once_more(client: &mut Client, conv: &ConversationKey) {
    let oldest = client.window()[0];
    client.load_older(conv, oldest);
    let page = (oldest - 50..oldest).map(message).collect();
    client.older(conv, oldest, page, false);
}

// Events that overtake a page

/// Runs `event` while the newest page, an older page, and a feed page holding message 50 are on
/// their way, and checks the message, in each view, once the page has arrived. `page` is what
/// the server knew before the event.
fn overtakes(page: &Value, event: &Value, check: impl Fn(Option<&zmodel::MessageView>)) {
    let conv = topic("release");
    let dto = || vec![serde_json::from_value::<MessageDto>(page.clone()).unwrap()];
    let saved = |fx: &[Effect]| -> Vec<MessageDto> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::PersistMessages { messages, .. }
                | Effect::ReconcileCachedMessages { messages, .. } => Some(messages.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    };
    let check_saved = |fx: &[Effect]| {
        let view = saved(fx)
            .iter()
            .find(|m| m.id == 50)
            .and_then(|m| zmodel::MessageView::from_dto(m, "https://chat.zune.test"));
        check(view.as_ref());
    };

    let mut client = Client::new();
    client.open(&conv);
    client.event(event.clone());
    let fx = client.newest(&conv, dto());
    check(client.acct().messages.get(MessageId(50)));
    check_saved(&fx);

    let mut client = Client::with_open(&conv, 100..101);
    client.load_older(&conv, 100);
    client.event(event.clone());
    let fx = client.older(&conv, 100, dto(), false);
    check(client.acct().messages.get(MessageId(50)));
    check_saved(&fx);

    let mut client = Client::new();
    client.ui(UiAction::OpenView(ActiveView::CombinedFeed));
    client.event(event.clone());
    let fx = client.feed(ActiveView::CombinedFeed, dto());
    check(
        client
            .acct()
            .feed_messages
            .iter()
            .find(|m| m.id == MessageId(50)),
    );
    check_saved(&fx);
}

#[test]
fn an_edit_overtakes_a_page() {
    let event = json!({
        "type": "update_message", "message_id": 50, "message_ids": [50], "stream_id": GENERAL,
        "rendered_content": "<p>edited</p>", "edit_timestamp": 77, "flags": ["read"]
    });
    overtakes(&message_json(50), &event, |m| {
        let m = m.unwrap();
        assert_eq!(m.body.plain_text(), "edited");
        assert_eq!(m.last_edit_timestamp, Some(77));
    });
}

#[test]
fn a_reaction_overtakes_a_page() {
    let event = |op: &str| {
        json!({
            "type": "reaction", "op": op, "message_id": 50, "user_id": 8, "emoji_name": "tada",
            "emoji_code": "1f389", "reaction_type": "unicode_emoji"
        })
    };
    let mut reacted = message_json(50);
    reacted["reactions"] = json!([{
        "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji", "user_id": 8
    }]);
    // With the event already in the page, replaying it changes nothing.
    for page in [message_json(50), reacted.clone()] {
        overtakes(&page, &event("add"), |m| {
            let m = m.unwrap();
            assert_eq!(m.reactions.len(), 1);
            assert_eq!(m.reactions[0].user_ids, [UserId(8)]);
        });
        overtakes(&page, &event("remove"), |m| {
            assert!(m.unwrap().reactions.is_empty());
        });
    }
}

#[test]
fn a_submessage_overtakes_a_page() {
    let mut poll = message_json(50);
    poll["submessages"] = json!([{
        "id": 1, "message_id": 50, "sender_id": 8, "msg_type": "widget",
        "content": r#"{"widget_type":"poll","extra_data":{"question":"Q","options":["A"]}}"#
    }]);
    let vote = json!({
        "type": "submessage", "message_id": 50, "sender_id": 8, "submessage_id": 2,
        "msg_type": "widget", "content": r#"{"type":"vote","key":"canned,0","vote":1}"#
    });
    overtakes(&poll, &vote, |m| {
        let m = m.unwrap();
        assert_eq!(m.submessages.len(), 2);
        let Some(WidgetView::Poll(poll)) = &m.widget else {
            panic!("no poll");
        };
        assert_eq!(poll.options[0].voter_ids, [UserId(8)]);
    });
}

#[test]
fn a_flag_change_overtakes_a_page() {
    let event = |op: &str, flag: &str, all: bool| {
        let messages: &[u64] = if all { &[] } else { &[50] };
        json!({
            "type": "update_message_flags", "op": op, "flag": flag, "messages": messages,
            "all": all
        })
    };
    let mut unread = message_json(50);
    unread["flags"] = json!([]);
    for all in [false, true] {
        overtakes(&unread, &event("add", "read", all), |m| {
            assert!(m.unwrap().has_flag("read"));
        });
    }
    overtakes(&unread, &event("add", "starred", false), |m| {
        assert!(m.unwrap().has_flag("starred"));
    });
    let mut starred = message_json(50);
    starred["flags"] = json!(["read", "starred"]);
    overtakes(&starred, &event("remove", "starred", false), |m| {
        assert_eq!(m.unwrap().flags, ["read"]);
    });
}

#[test]
fn a_deletion_overtakes_a_page() {
    let event = json!({"type": "delete_message", "message_ids": [50]});
    overtakes(&message_json(50), &event, |m| assert!(m.is_none()));
}

#[test]
fn a_message_moved_away_and_back_is_kept_by_the_page() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..103);
    client.register(false, |_| {});
    client.event(moved(&[101], "release", "greetings"));
    client.event(moved(&[101], "greetings", "release"));
    client.newest(&conv, (100..103).map(message).collect());
    assert_eq!(client.window(), [100, 101, 102]);
}

#[test]
fn a_page_given_up_leaves_the_events_of_another_page() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 1000..1050);
    client.event(moved(&[1020], "greetings", "release"));
    let react = |client: &mut Client, op: &str| {
        client.event(json!({
            "type": "reaction", "op": op, "message_id": 1040, "user_id": 8,
            "emoji_name": "tada", "emoji_code": "1f389", "reaction_type": "unicode_emoji"
        }));
    };
    react(&mut client, "add");
    client.load_older(&conv, 1000);
    client.event(json!({"type": "delete_message", "message_ids": [980]}));
    // 2,001 changes since the newest page was requested, one more than are kept.
    for i in 0..1_999 {
        react(&mut client, if i % 2 == 0 { "remove" } else { "add" });
    }
    client.newest(&conv, (1000..1050).map(message).collect());
    client.older(&conv, 1000, (950..1000).map(message).collect(), false);
    let expected: Vec<u64> = (950..1050).filter(|id| *id != 980).collect();
    assert_eq!(client.window(), expected);
}

#[test]
fn a_late_page_from_an_earlier_visit_keeps_newer_cached_messages() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.open(&topic("greetings"));
    client.event(message_event(101, &["read"]));
    client.event(message_event(102, &["read"]));
    client.event(json!({"type": "delete_message", "message_ids": [102]}));
    client.open(&conv);
    client.event(message_event(103, &["read"]));
    // The first page reaches 100. The server built it before 101.
    let fx = client.newest(&conv, (90..101).map(message).collect());
    assert!(matches!(
        &fx[..],
        [
            Effect::ReconcileCachedMessages { keep_live_ids, .. },
            Effect::SetConversationFoundOldest { .. }
        ] if *keep_live_ids == ids(&[101, 103])
    ));

    // Messages that the page has are not listed twice.
    let fx = client.newest(&conv, (90..104).map(message).collect());
    assert!(matches!(
        &fx[..],
        [
            Effect::PersistMessages { .. },
            Effect::SetConversationFoundOldest { .. }
        ]
    ));
    client.register(false, |_| {});
    client.event(message_event(104, &["read"]));
    let fx = client.newest(&conv, (90..105).map(message).collect());
    assert!(matches!(
        &fx[..],
        [
            Effect::ReconcileCachedMessages { keep_live_ids, .. },
            Effect::SetConversationFoundOldest { .. }
        ] if keep_live_ids.is_empty()
    ));
}

#[test]
fn a_move_to_an_unknown_channel_does_not_name_it_after_the_old_one() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.load_older(&conv, 100);
    client.event(json!({
        "type": "update_message", "message_id": 90, "message_ids": [90], "stream_id": GENERAL,
        "new_stream_id": 777, "orig_subject": "release"
    }));
    let fx = client.older(&conv, 100, vec![message(90)], false);
    assert!(!client.acct().channels.contains_key(&ChannelId(777)));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::PersistMessages { messages, .. } if messages[0].stream_id == Some(777)
    )));
}

#[test]
fn events_received_before_a_fetch_are_not_replayed_over_it() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..101);
    client.event(json!({
        "type": "update_message_flags", "op": "add", "flag": "starred", "messages": [50],
        "all": false
    }));
    client.load_older(&conv, 100);
    client.older(&conv, 100, vec![message(50)], false);
    let view = client.acct().messages.get(MessageId(50)).unwrap();
    assert!(!view.has_flag("starred"), "the page is newer");
}

// Registration

#[test]
fn a_new_queue_fetches_what_is_open_before_the_topic_lists() {
    let position = |fx: &[Effect], wanted: fn(&Effect) -> bool| {
        fx.iter().position(wanted).expect("the effect")
    };
    let first_topics =
        |fx: &[Effect]| position(fx, |e| matches!(e, Effect::FetchChannelTopics { .. }));

    let mut client = Client::with_open(&topic("release"), 100..101);
    let fx = client.register(false, |_| {});
    let history = position(&fx, |e| matches!(e, Effect::FetchHistory { .. }));
    assert!(history < first_topics(&fx));
    assert_eq!(topic_fetches(&fx), [1, 2, 3, 4]);

    client.ui(UiAction::OpenView(ActiveView::Mentions));
    let fx = client.register(false, |_| {});
    let feed = position(&fx, |e| matches!(e, Effect::FetchFeed { .. }));
    assert!(feed < first_topics(&fx));
}

#[test]
fn a_planned_replacement_keeps_the_feed_and_the_open_messages() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 1000..1050);
    page_back(&mut client, &conv, 10);
    let window = client.window();
    let fx = client.register(true, |_| {});
    assert!(history_fetches(&fx).is_empty());
    assert_eq!(client.window(), window);
    assert!(client.acct().detached_from_live);

    // The supervisor dropped this page with the old queue.
    client.load_older(&conv, 500);
    let fx = client.register(true, |_| {});
    assert_eq!(history_fetches(&fx), [Anchor::Message(500)]);

    client.ui(UiAction::OpenView(ActiveView::CombinedFeed));
    client.feed(ActiveView::CombinedFeed, vec![message(100)]);
    let fx = client.register(true, |_| {});
    assert!(feed_generations(&fx).is_empty());
    assert_eq!(client.acct().feed_messages.len(), 1);
    assert!(!client.acct().feed_loading);

    let fx = client.register(false, |_| {});
    assert_eq!(feed_generations(&fx).len(), 1, "after an expiry");
    assert!(client.acct().feed_messages.is_empty());
    let fx = client.register(true, |_| {});
    assert_eq!(feed_generations(&fx).len(), 1, "the page was on its way");
}

#[test]
fn a_planned_replacement_fetches_only_the_topic_lists_it_lacks() {
    let mut client = Client::new();
    let loaded = |client: &mut Client, channel| {
        client.run(ModelInput::TopicsLoaded(zmodel::TopicsLoaded {
            account: id(),
            channel_id: ChannelId(channel),
            topics: Vec::new(),
        }));
    };
    assert_eq!(
        topic_fetches(&client.register(true, |_| {})),
        [1, 2, 3, 4],
        "still on their way"
    );
    for channel in 1..=4 {
        loaded(&mut client, channel);
    }
    assert!(topic_fetches(&client.register(true, |_| {})).is_empty());

    client.run(ModelInput::TopicsFailed {
        account: id(),
        channel_id: ChannelId(2),
        error: "Rate limited".to_owned(),
    });
    assert_eq!(topic_fetches(&client.register(true, |_| {})), [2]);
    loaded(&mut client, 2);
    // The deletion refreshes a list that the supervisor then drops with the old queue.
    client.event(json!({
        "type": "delete_message", "message_ids": [100], "stream_id": GENERAL
    }));
    assert_eq!(topic_fetches(&client.register(true, |_| {})), [GENERAL]);
    loaded(&mut client, GENERAL);

    assert_eq!(topic_fetches(&client.register(false, |_| {})), [1, 2, 3, 4]);
}

#[test]
fn a_feed_page_of_an_earlier_fetch_is_dropped() {
    let mut client = Client::new();
    client.ui(UiAction::OpenView(ActiveView::CombinedFeed));
    let stale = client.acct().feed_generation;
    client.ui(UiAction::OpenView(ActiveView::Mentions));
    client.ui(UiAction::OpenView(ActiveView::CombinedFeed));
    assert_eq!(client.acct().feed_generation, stale + 2);
    let fx = client.run(ModelInput::FeedLoaded {
        account: id(),
        view: ActiveView::CombinedFeed,
        generation: stale,
        messages: vec![message(10)],
        found_oldest: true,
        found_newest: true,
    });
    assert!(fx.is_empty());
    assert!(client.acct().feed_loading);
    client.feed(ActiveView::CombinedFeed, vec![message(20)]);
    assert_eq!(client.acct().feed_messages[0].id, MessageId(20));
}

// Channels and users

#[test]
fn archived_channels_are_hidden_until_they_are_unarchived() {
    let mut client = Client::new();
    let archive = |raw: &mut Value| {
        for sub in raw["subscriptions"].as_array_mut().unwrap() {
            if sub["stream_id"] == 3 {
                sub["is_archived"] = json!(true);
            }
        }
    };
    let fx = client.register(false, archive);
    assert_eq!(topic_fetches(&fx), [1, 2, 4]);
    let general = ChannelId(GENERAL);
    assert!(!client.acct().channels[&general].subscribed);
    assert_eq!(client.acct().archived_channels.get(&general), Some(&true));
    assert_eq!(client.acct().unread.channel_unread_count(general), 0);

    let archived = |value: bool| {
        json!({
            "type": "stream", "op": "update", "stream_id": GENERAL, "name": "general",
            "property": "is_archived", "value": value
        })
    };
    let fx = client.event(archived(false));
    assert!(client.acct().channels[&general].subscribed);
    assert_eq!(topic_fetches(&fx), [GENERAL]);
    assert!(matches!(
        sidebar_changes(&fx)[..],
        [SidebarChange::UpsertChannel(c)] if c.id == general && c.subscribed
    ));
    assert_eq!(
        client.acct().unread.channel_unread_count(general),
        2,
        "the unread messages of the registration"
    );
    client.event(message_event(100, &[]));
    assert_eq!(client.acct().unread.channel_unread_count(general), 3);

    let fx = client.event(archived(true));
    assert!(!client.acct().channels[&general].subscribed);
    assert!(!client.acct().topics.contains_key(&general));
    assert_eq!(client.acct().unread.channel_unread_count(general), 0);
    assert!(matches!(
        sidebar_changes(&fx)[..],
        [SidebarChange::UpsertChannel(c)] if !c.subscribed
    ));
    assert!(client.event(archived(true)).is_empty(), "no change");
}

fn archive(value: bool) -> Value {
    json!({
        "type": "stream", "op": "update", "stream_id": GENERAL, "name": "general",
        "property": "is_archived", "value": value
    })
}

/// Every count that a Channel's unread messages add to.
fn counts(client: &Client) -> (usize, usize, usize, usize, Vec<MessageId>, usize) {
    let unread = &client.acct().unread;
    (
        client.app.total_unread(),
        unread.channel_unread_count(ChannelId(GENERAL)),
        unread.topic_unread_count(ChannelId(GENERAL), "release"),
        unread.mention_count(),
        unread.mention_ids(),
        unread.inbox_entries().len(),
    )
}

#[test]
fn unread_messages_come_back_when_a_channel_is_unarchived() {
    let mut client = Client::with_open(&topic("greetings"), 90..91);
    let outside = {
        let unread = &client.acct().unread;
        let total = client.app.total_unread();
        total - unread.channel_unread_count(ChannelId(GENERAL))
    };
    client.event(message_event(100, &["mentioned"]));
    client.event(message_event(101, &["topic_wildcard_mentioned"]));
    let before = counts(&client);
    let fx = client.event(archive(true));
    let archived = counts(&client);
    assert_eq!((archived.0, archived.1, archived.2), (outside, 0, 0));
    assert_eq!(archived.3, before.3 - 2);
    assert!(!archived.4.contains(&MessageId(100)));
    assert!(archived.5 < before.5);
    let unread = &client.acct().unread;
    assert!(!unread.topic_has_mention(ChannelId(GENERAL), "release"));
    assert!(unread.channel_unread_ids(ChannelId(GENERAL)).is_empty());
    assert!(fx.contains(&Effect::SetTrayBadge {
        count: u32::try_from(outside).unwrap()
    }));

    client.event(archive(false));
    assert_eq!(counts(&client), before);

    // The same when the registration already lists the Channel as archived.
    client.register(false, |raw| {
        for sub in raw["subscriptions"].as_array_mut().unwrap() {
            if sub["stream_id"] == GENERAL {
                sub["is_archived"] = json!(true);
            }
        }
    });
    assert_eq!(counts(&client).0, outside);
    client.event(archive(false));
    assert!(client.app.total_unread() > outside);
}

#[test]
fn live_events_in_an_archived_channel_do_not_count_until_it_is_unarchived() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    client.event(message_event(101, &[]));
    let before = counts(&client);
    client.event(archive(true));
    let archived = counts(&client);
    let badge = |fx: &[Effect]| fx.iter().any(|e| matches!(e, Effect::SetTrayBadge { .. }));

    let fx = client.event(message_event(102, &["mentioned"]));
    assert!(!badge(&fx));
    assert_eq!(counts(&client), archived);
    let fx = client.event(json!({
        "type": "update_message_flags", "op": "remove", "flag": "read", "messages": [100],
        "all": false, "message_details": {
            "100": {"type": "stream", "stream_id": GENERAL, "topic": "release", "mentioned": true}
        }
    }));
    assert!(!badge(&fx));
    assert_eq!(counts(&client), archived);
    // Read on another device while archived.
    client.event(json!({
        "type": "update_message_flags", "op": "add", "flag": "read", "messages": [101],
        "all": false
    }));
    assert_eq!(counts(&client), archived);

    client.event(archive(false));
    let after = counts(&client);
    assert_eq!((after.0, after.1), (before.0 + 1, before.1 + 1));
    assert_eq!(after.3, before.3 + 2);
    assert_eq!(
        client.acct().unread.unread_ids(&topic("release")),
        ids(&[100, 102])
    );

    // A move into it hides the message, and a move out of it shows the message again.
    client.event(archive(true));
    let mut elsewhere = message_event(105, &[]);
    elsewhere["message"]["stream_id"] = json!(2);
    client.event(elsewhere);
    assert_eq!(client.app.total_unread(), archived.0 + 1);
    let move_to = |from: u64, to: u64| {
        json!({
            "type": "update_message", "message_id": 105, "message_ids": [105],
            "stream_id": from, "new_stream_id": to, "orig_subject": "release"
        })
    };
    client.event(move_to(2, GENERAL));
    assert_eq!(client.app.total_unread(), archived.0);
    client.event(move_to(GENERAL, 2));
    assert_eq!(client.app.total_unread(), archived.0 + 1);
    client.event(move_to(2, GENERAL));
    client.event(archive(false));
    assert_eq!(client.app.total_unread(), after.0 + 1);

    // A deleted Channel leaves nothing behind that would hide a later one.
    client.event(archive(true));
    client.event(json!({"type": "stream", "op": "delete", "stream_ids": [GENERAL]}));
    assert_eq!(client.app.total_unread(), archived.0);
    client.event(json!({
        "type": "subscription", "op": "add",
        "subscriptions": [{"stream_id": GENERAL, "name": "general"}]
    }));
    client.event(message_event(110, &[]));
    assert_eq!(client.app.total_unread(), archived.0 + 1);
}

#[test]
fn stream_events_create_rename_and_delete_channels() {
    let mut client = Client::new();
    let fx = client.event(json!({
        "type": "stream", "op": "create",
        "streams": [{"stream_id": 50, "name": "design"}, {"stream_id": 51, "name": "ops"}]
    }));
    assert_eq!(sidebar_changes(&fx).len(), 2);
    assert!(!client.acct().channels[&ChannelId(50)].subscribed);

    let fx = client.event(json!({
        "type": "stream", "op": "update", "stream_id": 3, "name": "general",
        "property": "name", "value": "lobby"
    }));
    assert_eq!(client.acct().channels[&ChannelId(3)].name, "lobby");
    assert!(client.acct().channels[&ChannelId(3)].subscribed);
    assert!(matches!(
        sidebar_changes(&fx)[..],
        [SidebarChange::UpsertChannel(c)] if c.name == "lobby"
    ));

    let unread = client.app.total_unread();
    let fx = client.event(json!({
        "type": "stream", "op": "delete", "stream_ids": [3, 50, 999]
    }));
    assert!(!client.acct().channels.contains_key(&ChannelId(3)));
    assert_eq!(client.app.total_unread(), unread - 2);
    assert_eq!(
        sidebar_changes(&fx),
        [
            &SidebarChange::RemoveChannel(ChannelId(3)),
            &SidebarChange::RemoveChannel(ChannelId(50)),
        ]
    );
}

#[test]
fn realm_user_events_add_rename_and_remove_users() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    let fx = client.event(json!({
        "type": "realm_user", "op": "add",
        "person": {"user_id": 70, "full_name": "Carol Example", "is_bot": false}
    }));
    assert!(client.acct().users[&UserId(70)].is_active);
    assert!(matches!(
        sidebar_changes(&fx)[..],
        [SidebarChange::UpsertUser(u)] if u.full_name == "Carol Example"
    ));

    let fx = client.event(json!({
        "type": "realm_user", "op": "update",
        "person": {"user_id": 8, "full_name": "Alice Renamed"}
    }));
    assert_eq!(client.acct().users[&UserId(8)].full_name, "Alice Renamed");
    let shown = client.acct().messages.get(MessageId(100)).unwrap();
    assert_eq!(shown.sender_name, "Alice Renamed");
    assert_eq!(sidebar_changes(&fx).len(), 1);
    let fx = client.event(json!({
        "type": "realm_user", "op": "update", "person": {"user_id": 8, "is_active": false}
    }));
    assert!(!client.acct().users[&UserId(8)].is_active);
    assert_eq!(sidebar_changes(&fx).len(), 1);
    let fx = client.event(json!({
        "type": "realm_user", "op": "update", "person": {"user_id": 8, "timezone": "UTC"}
    }));
    assert!(fx.is_empty(), "nothing Piluz shows changed");

    let removal = json!({"type": "realm_user", "op": "remove", "person": {"user_id": 70}});
    let fx = client.event(removal.clone());
    assert_eq!(
        sidebar_changes(&fx),
        [&SidebarChange::RemoveUser(UserId(70))]
    );
    assert!(client.event(removal).is_empty());
}

#[test]
fn an_edit_that_drops_the_mention_clears_it_and_missing_flags_change_nothing() {
    let mut client = Client::with_open(&topic("release"), 100..101);
    let before = client.acct().unread.mention_count();
    client.event(message_event(101, &["mentioned"]));
    assert_eq!(client.acct().unread.mention_count(), before + 1);
    let edit = |flags: Option<Value>| {
        let mut event = json!({
            "type": "update_message", "message_id": 101, "message_ids": [101],
            "stream_id": GENERAL, "rendered_content": "<p>edited</p>", "edit_timestamp": 5
        });
        if let Some(flags) = flags {
            event["flags"] = flags;
        }
        event
    };
    client.event(edit(None));
    assert_eq!(client.acct().unread.mention_count(), before + 1);
    let mentioned = |client: &Client| {
        let view = client.acct().messages.get(MessageId(101)).unwrap();
        view.has_flag("mentioned")
    };
    assert!(mentioned(&client));

    client.event(edit(Some(json!([]))));
    assert_eq!(client.acct().unread.mention_count(), before);
    assert!(!mentioned(&client));
    assert!(client.acct().unread.is_unread(MessageId(101)));
}

#[test]
fn the_first_message_ends_paging_back() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.cached(&conv, 100..110);
    assert!(!client.found_oldest(), "the cache may lack older messages");
    client.newest(&conv, (100..110).map(message).collect());
    assert!(!client.found_oldest());
    assert_eq!(
        history_fetches(&client.load_older(&conv, 100)),
        [Anchor::Message(100)]
    );
    client.older(&conv, 100, (50..100).map(message).collect(), false);
    assert!(!client.found_oldest());
    client.load_older(&conv, 50);
    client.older(&conv, 50, (40..50).map(message).collect(), true);
    assert!(client.found_oldest());
    assert!(client.load_older(&conv, 40).is_empty(), "nothing to load");

    // A page with nothing in it can say so too.
    let mut client = Client::with_open(&conv, 100..110);
    client.load_older(&conv, 100);
    client.older(&conv, 100, Vec::new(), true);
    assert!(client.found_oldest());

    // Leaving starts over.
    client.open(&topic("greetings"));
    assert!(!client.found_oldest());
    client.open(&conv);
    client.whole(&conv, 100..103);
    assert!(client.found_oldest());
    assert!(client.load_older(&conv, 100).is_empty());

    // A new event queue leaves the window as it is until the newest page replaces it.
    client.register(false, |_| {});
    assert!(client.acct().messages.is_awaiting_resync());
    assert!(client.found_oldest());
    client.whole(&conv, 100..104);
    assert!(!client.acct().messages.is_awaiting_resync());
    assert!(client.found_oldest());
    client.register(false, |_| {});
    assert!(client.found_oldest());
    client.newest(&conv, vec![message(102)]);
    assert!(!client.found_oldest());
    assert_eq!(
        history_fetches(&client.load_older(&conv, 102)),
        [Anchor::Message(102)]
    );
}

#[test]
fn a_window_that_drops_its_first_message_can_load_it_again() {
    let conv = topic("release");
    let full = MESSAGE_WINDOW_CAPACITY as u64;
    let mut client = Client::new();
    client.open(&conv);
    client.whole(&conv, 1..full + 1);
    assert!(client.found_oldest());
    client.event(message_event(full + 1, &["read"]));
    assert_eq!(client.window().first(), Some(&2));
    assert!(!client.found_oldest());
    assert_eq!(
        history_fetches(&client.load_older(&conv, 2)),
        [Anchor::Message(2)]
    );

    // The page itself does not fit.
    let mut client = Client::new();
    client.open(&conv);
    client.whole(&conv, 1..full + 2);
    assert_eq!(client.window().first(), Some(&2));
    assert!(!client.found_oldest());
}

#[test]
fn another_newest_page_says_whether_it_starts_at_the_first_message() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..110);
    client.whole(&conv, 90..110);
    assert!(client.found_oldest());

    // This one starts later than the window, which still has the first message.
    client.newest(&conv, (105..112).map(message).collect());
    assert!(client.found_oldest());

    // This one starts at the same message and there is one before it now.
    client.newest(&conv, (90..112).map(message).collect());
    assert!(!client.found_oldest());

    // Pushed out by the page it came with.
    let mut client = Client::with_open(&conv, 100..110);
    client.whole(&conv, 100..101 + MESSAGE_WINDOW_CAPACITY as u64);
    assert!(!client.found_oldest());
}

#[test]
fn a_message_moved_in_while_the_first_page_loads_can_be_loaded() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 200..250);
    client.load_older(&conv, 200);
    let fx = client.event(moved(&[50], "greetings", "release"));
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    // The server built this page before the move, and the next one after it.
    client.older(&conv, 200, (150..200).map(message).collect(), true);
    assert!(!client.found_oldest());
    client.newest(&conv, (200..250).map(message).collect());
    assert_eq!(client.window(), (150..250).collect::<Vec<_>>());
    assert!(!client.found_oldest());
    assert_eq!(
        history_fetches(&client.load_older(&conv, 150)),
        [Anchor::Message(150)]
    );
}

#[test]
fn a_late_duplicate_page_that_drops_the_first_message_can_load_it_again() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 200..250);
    let page = || (150..200).map(message).collect::<Vec<_>>();
    // A double click. The second answer comes after the page before it.
    client.load_older(&conv, 200);
    client.load_older(&conv, 200);
    client.older(&conv, 200, page(), false);
    client.load_older(&conv, 150);
    client.older(&conv, 150, (100..150).map(message).collect(), true);
    assert!(client.found_oldest());
    client.older(&conv, 200, page(), false);
    assert_eq!(client.window(), (150..250).collect::<Vec<_>>());
    assert!(!client.found_oldest());
    assert_eq!(
        history_fetches(&client.load_older(&conv, 150)),
        [Anchor::Message(150)]
    );
}

#[test]
fn a_message_moved_in_during_a_resync_can_be_loaded() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.event(moved(&[50], "greetings", "release"));
    // Built before the move: the whole Conversation, 50 messages at that time.
    client.whole(&conv, 100..150);
    client.event(message_event(150, &["read"]));
    // Built after it: the newest 50 messages of 52.
    client.newest(&conv, (101..151).map(message).collect());
    assert_eq!(client.window(), (100..151).collect::<Vec<_>>());
    assert!(!client.found_oldest());
}

#[test]
fn messages_moved_in_below_the_window_can_be_loaded() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.whole(&conv, 100..110);
    client.event(moved(&[120], "greetings", "release"));
    assert!(client.found_oldest(), "newer than the first message");
    client.event(moved(&[50], "greetings", "release"));
    assert!(!client.found_oldest());
    assert_eq!(
        history_fetches(&client.load_older(&conv, 100)),
        [Anchor::Message(100)]
    );
}

#[test]
fn a_cached_page_can_start_at_the_first_message() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    client.cached_page(&conv, 100..103, true);
    assert!(client.found_oldest(), "before the server answers");
    assert!(client.load_older(&conv, 100).is_empty());

    // Without rows it says nothing, and neither does a page of another Conversation.
    let mut client = Client::new();
    client.open(&conv);
    client.cached_page(&conv, 0..0, true);
    assert!(!client.found_oldest());
    client.cached_page(&topic("greetings"), 50..53, true);
    assert!(!client.found_oldest());

    // The page before the window can say so too, and one that does not know takes nothing back.
    client.cached(&conv, 100..103);
    client.cached_page(&conv, 90..100, true);
    assert!(client.found_oldest());
    client.cached(&conv, 90..103);
    assert!(client.found_oldest());

    // The window starts earlier than the page.
    let mut client = Client::with_open(&conv, 100..110);
    client.cached_page(&conv, 105..112, true);
    assert!(!client.found_oldest());

    // The first message does not fit in the window.
    let mut client = Client::new();
    client.open(&conv);
    client.cached_page(&conv, 1..MESSAGE_WINDOW_CAPACITY as u64 + 2, true);
    assert_eq!(client.window().first(), Some(&2));
    assert!(!client.found_oldest());
}

/// The Conversation and the first message of each [`Effect::SetConversationFoundOldest`], which has
/// to come after the page is stored.
fn saved_found_oldest(fx: &[Effect]) -> Vec<(ConversationKey, Option<u64>)> {
    let stores = |e: &Effect| {
        matches!(
            e,
            Effect::PersistMessages { .. }
                | Effect::ReconcileCachedMessages { .. }
                | Effect::ReconcileConversationRange { .. }
        )
    };
    let saves = |e: &Effect| matches!(e, Effect::SetConversationFoundOldest { .. });
    if let Some(at) = fx.iter().position(saves) {
        assert!(!fx[at..].iter().any(stores), "{fx:?}");
    }
    fx.iter()
        .filter_map(|e| match e {
            Effect::SetConversationFoundOldest {
                account,
                conversation,
                oldest_message_id,
            } => {
                assert_eq!(account, &id());
                Some((conversation.clone(), oldest_message_id.map(|id| id.0)))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn what_a_page_says_about_the_first_message_is_saved() {
    let conv = topic("release");
    let page = |ids: std::ops::Range<u64>| ids.map(message).collect::<Vec<_>>();
    let whole = |client: &mut Client, conv: &ConversationKey, ids| {
        client.run(ModelInput::HistoryLoaded(HistoryLoaded {
            account: id(),
            conversation: conv.clone(),
            messages: page(ids),
            before_id: None,
            found_oldest: true,
            found_newest: true,
        }))
    };
    let mut client = Client::new();
    client.open(&conv);
    // The page the window waits for.
    let fx = client.newest(&conv, page(100..110));
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), None)]);
    // Another newest page, after the window has one.
    let fx = client.newest(&conv, page(100..110));
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), None)]);
    // Older pages. One that stops short of the first message changes nothing.
    let fx = client.older(&conv, 100, page(90..100), false);
    assert_eq!(saved_found_oldest(&fx), []);
    let fx = client.older(&conv, 90, page(80..90), true);
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), Some(80))]);
    // Nothing is older than the anchor of an empty page.
    let fx = client.older(&conv, 80, Vec::new(), true);
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), Some(80))]);

    // The whole Conversation in one page, again after a new event queue, and off screen.
    client.register(false, |_| {});
    let fx = whole(&mut client, &conv, 100..103);
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), Some(100))]);
    client.register(false, |_| {});
    let fx = client.newest(&conv, page(100..110));
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), None)]);
    client.open(&topic("greetings"));
    let fx = whole(&mut client, &conv, 100..103);
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), Some(100))]);
    // An empty Conversation has no first message.
    let fx = whole(&mut client, &conv, 0..0);
    assert_eq!(saved_found_oldest(&fx), [(conv, None)]);
}

#[test]
fn a_new_message_does_not_make_the_first_one_unknown() {
    let conv = topic("release");
    for page in [0..0, 90..100] {
        let mut client = Client::with_open(&conv, 100..150);
        client.load_older(&conv, 100);
        client.event(message_event(205, &["read"]));
        let first = if page.is_empty() { 100 } else { 90 };
        let fx = client.older(&conv, 100, page.map(message).collect(), true);
        assert_eq!(saved_found_oldest(&fx), [(conv.clone(), Some(first))]);
        assert!(client.found_oldest());
    }

    // One moved in from another Topic can be older than the anchor.
    let mut client = Client::with_open(&conv, 100..150);
    client.load_older(&conv, 100);
    client.event(moved(&[50], "greetings", "release"));
    let fx = client.older(&conv, 100, Vec::new(), true);
    assert_eq!(saved_found_oldest(&fx), [(conv, None)]);
}

#[test]
fn the_first_message_saved_is_one_that_the_page_still_has() {
    let conv = topic("release");
    for event in [
        json!({"type": "delete_message", "message_ids": [90]}),
        moved(&[90], "release", "greetings"),
    ] {
        let mut client = Client::with_open(&conv, 100..150);
        client.load_older(&conv, 100);
        client.event(event);
        let fx = client.older(&conv, 100, (90..100).map(message).collect(), true);
        assert_eq!(saved_found_oldest(&fx), [(conv.clone(), Some(91))]);
    }
}

#[test]
fn a_page_built_before_an_older_message_moved_in_is_not_saved_as_the_first() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 200..250);
    client.load_older(&conv, 200);
    client.event(moved(&[50], "greetings", "release"));
    let page = (150..200).map(message).collect();
    let fx = client.older(&conv, 200, page, true);
    assert_eq!(saved_found_oldest(&fx), [(conv, None)]);
}

#[test]
fn resync_clears_found_oldest_when_an_older_message_moved_in() {
    let conv = topic("release");
    let mut client = Client::with_open(&conv, 100..110);
    client.register(false, |_| {});
    assert!(client.acct().messages.is_awaiting_resync());
    client.event(moved(&[50], "greetings", "release"));
    let fx = client.run(ModelInput::HistoryLoaded(HistoryLoaded {
        account: id(),
        conversation: conv.clone(),
        messages: (100..110).map(message).collect(),
        before_id: None,
        found_oldest: true,
        found_newest: true,
    }));
    assert!(
        !client.found_oldest(),
        "found_oldest stayed true after resync"
    );
    assert_eq!(saved_found_oldest(&fx), [(conv.clone(), None)]);
    let older_fx = client.ui(UiAction::LoadOlderMessages {
        conversation: conv.clone(),
        before_id: MessageId(100),
    });
    assert!(
        older_fx.iter().any(|e| matches!(
            e,
            Effect::FetchHistory {
                query,
                ..
            } if query.anchor == Anchor::Message(100)
        )),
        "LoadOlderMessages emitted no fetch: {older_fx:?}"
    );
}

#[test]
fn failed_read_does_not_restore_after_delete_mark_all_queue_reset_or_unsubscribed_move() {
    let conv = topic("release");
    // 1. DeleteMessage
    let mut client = Client::with_open(&conv, 10..11);
    client.event(message_event(10, &[]));
    client.ui(UiAction::MarkMessagesRead(vec![MessageId(10)]));
    client.event(json!({"type": "delete_message", "message_ids": [10]}));
    client.run(ModelInput::FlagsUpdated {
        account: id(),
        ids: vec![MessageId(10)],
        flag: "read".to_owned(),
        op: zapi::FlagOp::Add,
        result: Err("500".to_owned()),
    });
    assert!(!client.acct().unread.is_unread(MessageId(10)));

    // 2. mark all read
    let mut client = Client::with_open(&conv, 10..11);
    client.event(message_event(10, &[]));
    client.ui(UiAction::MarkMessagesRead(vec![MessageId(10)]));
    client.event(json!({
        "type": "update_message_flags", "op": "add", "flag": "read",
        "all": true, "messages": []
    }));
    client.run(ModelInput::FlagsUpdated {
        account: id(),
        ids: vec![MessageId(10)],
        flag: "read".to_owned(),
        op: zapi::FlagOp::Add,
        result: Err("500".to_owned()),
    });
    assert!(!client.acct().unread.is_unread(MessageId(10)));

    // 3. QueueReset omitting the message
    let mut client = Client::with_open(&conv, 10..11);
    client.event(message_event(10, &[]));
    client.ui(UiAction::MarkMessagesRead(vec![MessageId(10)]));
    client.register(false, |raw| {
        raw["unread_msgs"]["streams"] = json!([]);
        raw["unread_msgs"]["pms"] = json!([]);
        raw["unread_msgs"]["huddles"] = json!([]);
    });
    client.run(ModelInput::FlagsUpdated {
        account: id(),
        ids: vec![MessageId(10)],
        flag: "read".to_owned(),
        op: zapi::FlagOp::Add,
        result: Err("500".to_owned()),
    });
    assert!(!client.acct().unread.is_unread(MessageId(10)));

    // 4. Move to unsubscribed channel
    let mut client = Client::with_open(&conv, 10..11);
    client.event(message_event(10, &[]));
    client.ui(UiAction::MarkMessagesRead(vec![MessageId(10)]));
    client.event(json!({
        "type": "update_message", "message_id": 10, "message_ids": [10],
        "stream_id": GENERAL, "new_stream_id": 999,
        "orig_subject": "release", "subject": "elsewhere"
    }));
    client.run(ModelInput::FlagsUpdated {
        account: id(),
        ids: vec![MessageId(10)],
        flag: "read".to_owned(),
        op: zapi::FlagOp::Add,
        result: Err("500".to_owned()),
    });
    assert!(!client.acct().unread.is_unread(MessageId(10)));
}
