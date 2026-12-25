//! How the model recovers when the server refuses a write, a fetch fails, or an event overtakes
//! a page of messages.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::{Value, json};
use zapi::{Anchor, MessageDestination, MessageDto, RegisterResponse, ZulipEventEnvelope};
use zmodel::{
    AccountId, AccountState, ActiveView, AppState, ChannelId, ConnectionChanged, ConnectionState,
    ConversationKey, DraftKey, DraftText, Effect, HISTORY_PAGE, HistoryLoaded,
    MESSAGE_WINDOW_CAPACITY, MessageId, ModelInput, QueueReset, SendFinished, SendState,
    SidebarChange, UiAction, UserId, VisibilityPolicy, WidgetView, reduce,
};

const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");
/// The user of the fixture, who is subscribed to Channels 1 to 4.
const ME: u64 = 9;
const GENERAL: u64 = 3;

struct Client {
    app: AppState,
    next_event: i64,
}

impl Client {
    fn new() -> Self {
        let mut client = Self {
            app: AppState {
                accounts: vec![AccountState::new(id(), "https://chat.zune.test")],
                active_account: Some(id()),
                now_ms: 0,
            },
            next_event: 0,
        };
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

    fn acct(&self) -> &AccountState {
        &self.app.accounts[0]
    }

    fn run(&mut self, input: ModelInput) -> Vec<Effect> {
        reduce(&mut self.app, input)
    }

    fn ui(&mut self, action: UiAction) -> Vec<Effect> {
        self.run(ModelInput::Ui(action))
    }

    fn event(&mut self, mut event: Value) -> Vec<Effect> {
        self.next_event += 1;
        event["id"] = json!(self.next_event);
        let envelope: ZulipEventEnvelope = serde_json::from_value(event).expect("event");
        self.run(ModelInput::Server(id(), envelope))
    }

    fn register(&mut self, planned: bool, edit: impl FnOnce(&mut Value)) -> Vec<Effect> {
        let mut raw: Value = serde_json::from_str(REGISTER).expect("fixture");
        edit(&mut raw);
        let register: RegisterResponse = serde_json::from_value(raw).expect("register");
        self.run(ModelInput::QueueReset(QueueReset {
            account: id(),
            register: Box::new(register),
            planned_replacement: planned,
        }))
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
            body: text.to_owned()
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
        ("hello, and more", ", and more"),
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

// Failed fetches

#[test]
fn a_failed_history_page_is_fetched_again_on_reconnect() {
    let conv = topic("release");
    let mut client = Client::new();
    client.open(&conv);
    let failure = |error: &str| ModelInput::HistoryFailed {
        account: id(),
        conversation: topic("release"),
        error: error.to_owned(),
    };
    assert!(client.run(failure("Timed out")).is_empty());
    assert_eq!(client.acct().history_error.as_deref(), Some("Timed out"));

    assert!(
        client.connection(ConnectionState::Connected).is_empty(),
        "already connected"
    );
    client.connection(ConnectionState::Offline);
    let fx = client.connection(ConnectionState::Connected);
    assert_eq!(history_fetches(&fx), [Anchor::Newest]);
    assert_eq!(client.acct().history_error, None);
    client.newest(&conv, vec![message(100)]);

    // An older page is asked for again with the same anchor, and only once.
    client.load_older(&conv, 100);
    client.run(failure("Timed out"));
    client.connection(ConnectionState::Offline);
    let fx = client.connection(ConnectionState::Connected);
    assert_eq!(history_fetches(&fx), [Anchor::Message(100)]);
    client.older(&conv, 100, vec![message(90)], false);
    client.connection(ConnectionState::Offline);
    let fx = client.connection(ConnectionState::Connected);
    assert!(history_fetches(&fx).is_empty());
    assert_eq!(client.window(), [90, 100]);

    // A failure for a Conversation that is no longer open shows nothing.
    client.open(&topic("greetings"));
    client.run(failure("Timed out"));
    assert_eq!(client.acct().history_error, None);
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
    let cached = [70, 80, 82, 84, 90]
        .map(|id| zmodel::MessageView::from_dto(&message(id), "https://chat.zune.test").unwrap());
    client.run(ModelInput::CachedMessagesLoaded(
        zmodel::CachedMessagesLoaded {
            account: id(),
            conversation: conv.clone(),
            messages: cached.to_vec(),
        },
    ));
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
    assert_eq!(
        client.window()[..4],
        [70, 80, 90, 100],
        "70 is below the page's range"
    );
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
    client.event(message_event(100, &[]));
    assert_eq!(client.acct().unread.channel_unread_count(general), 1);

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
