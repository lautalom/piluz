//! The first messages of a Channel's Topics: which are asked for, how many at once, and what
//! happens to them when messages change.

mod common;

use common::{BaseClient, test_account_id as id};
use serde_json::{Value, json};
use zapi::{Anchor, MessageDto};
use zmodel::{
    AccountRequest, AccountResponse, ActiveView, ChannelId, ConnectionChanged, ConnectionState,
    ConversationKey, Effect, MessageId, ModelInput, TopicStart, UiAction,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");
const GENERAL: ChannelId = ChannelId(3);

fn register(client: &mut BaseClient, planned: bool) -> TestResult {
    client.register_value(id(), serde_json::from_str(REGISTER)?, planned);
    connection(client, ConnectionState::Connected);
    Ok(())
}

fn connection(client: &mut BaseClient, state: ConnectionState) {
    client.run(ModelInput::ConnectionChanged(ConnectionChanged {
        account: id(),
        state,
    }));
}

/// A connected client with the view of `GENERAL` open.
fn in_general() -> Result<BaseClient, Box<dyn std::error::Error>> {
    let mut client = BaseClient::new(id(), "https://chat.zune.test", 0);
    register(&mut client, false)?;
    let fx = open(&mut client, ActiveView::Channel(GENERAL));
    assert!(asked(&fx).is_empty(), "only what is on screen is asked for");
    Ok(client)
}

fn open(client: &mut BaseClient, view: ActiveView) -> Vec<Effect> {
    client.run(ModelInput::Ui(UiAction::OpenView(view)))
}

fn show(client: &mut BaseClient, topics: &[&str]) -> Vec<String> {
    let fx = client.run(ModelInput::Ui(UiAction::LoadTopicStarts {
        channel_id: GENERAL,
        topics: topics.iter().map(|&t| t.to_owned()).collect(),
    }));
    asked(&fx)
}

/// The Topics whose first message was asked for, after checking the query.
fn asked(fx: &[Effect]) -> Vec<String> {
    let mut topics = Vec::new();
    for effect in fx {
        if let Effect::Request {
            request:
                AccountRequest::FetchTopicStart {
                    channel_id,
                    topic,
                    query,
                },
            ..
        } = effect
        {
            assert_eq!(*channel_id, GENERAL);
            assert_eq!(query.anchor, Anchor::Oldest);
            assert_eq!((query.num_before, query.num_after), (0, 1));
            assert_eq!(query.narrow.len(), 2, "the Channel and the Topic");
            topics.push(topic.clone());
        }
    }
    topics
}

fn message(message_id: u64, topic: &str) -> Value {
    json!({
        "id": message_id, "sender_id": 2, "sender_full_name": "Two", "type": "stream",
        "stream_id": GENERAL.0, "subject": topic, "display_recipient": "general",
        "content": format!("<p>message {message_id}</p>"), "timestamp": message_id, "flags": []
    })
}

fn answer(
    client: &mut BaseClient,
    topic: &str,
    ids: &[u64],
) -> Result<Vec<String>, serde_json::Error> {
    let messages: Vec<MessageDto> = ids
        .iter()
        .map(|&m| serde_json::from_value(message(m, topic)))
        .collect::<Result<_, _>>()?;
    let fx = client.run(ModelInput::Response {
        account: id(),
        response: AccountResponse::TopicStartLoaded {
            channel_id: GENERAL,
            topic: topic.to_owned(),
            messages,
        },
    });
    Ok(asked(&fx))
}

fn fail(client: &mut BaseClient, topic: &str) -> Vec<String> {
    let fx = client.run(ModelInput::Response {
        account: id(),
        response: AccountResponse::TopicStartFailed {
            channel_id: GENERAL,
            topic: topic.to_owned(),
            error: "no answer".to_owned(),
        },
    });
    asked(&fx)
}

/// The ID of the first message of `topic`, if one is here.
fn first(client: &BaseClient, topic: &str) -> Option<u64> {
    match client.acct().topic_starts.get(GENERAL, topic) {
        TopicStart::Message(m) => Some(m.id.0),
        _ => None,
    }
}

#[test]
fn four_topics_are_asked_for_at_once_and_scrolling_replaces_the_rest() -> TestResult {
    let mut client = in_general()?;
    let screen = ["a", "b", "c", "d", "e", "f"];
    assert_eq!(show(&mut client, &screen), ["a", "b", "c", "d"]);
    assert!(
        show(&mut client, &screen).is_empty(),
        "already on their way"
    );

    // "e" and "f" were scrolled past before their turn came.
    assert!(show(&mut client, &["x", "y"]).is_empty());
    assert_eq!(answer(&mut client, "a", &[10])?, ["x"]);
    assert_eq!(first(&client, "a"), Some(10));
    assert_eq!(
        first(&client, "A"),
        Some(10),
        "names that differ in case only"
    );
    assert_eq!(fail(&mut client, "b"), ["y"], "a failure frees its place");
    assert!(answer(&mut client, "c", &[])?.is_empty());

    let starts = &client.acct().topic_starts;
    assert_eq!(starts.get(GENERAL, "b"), TopicStart::Failed);
    assert_eq!(starts.get(GENERAL, "c"), TopicStart::Empty);
    assert_eq!(starts.get(GENERAL, "d"), TopicStart::Unknown);
    assert_eq!(starts.get(ChannelId(4), "a"), TopicStart::Unknown);
    assert!(show(&mut client, &["a", "b", "c"]).is_empty());

    client.run(ModelInput::Ui(UiAction::RetryFailedFetches));
    assert_eq!(show(&mut client, &["a", "b", "c"]), ["b"]);
    Ok(())
}

#[test]
fn nothing_is_asked_for_offline_or_in_another_view() -> TestResult {
    let mut client = in_general()?;
    connection(&mut client, ConnectionState::Offline);
    assert!(show(&mut client, &["a"]).is_empty());
    connection(&mut client, ConnectionState::Connected);
    open(&mut client, ActiveView::Channel(ChannelId(4)));
    assert!(show(&mut client, &["a"]).is_empty());
    open(&mut client, ActiveView::CombinedFeed);
    assert!(show(&mut client, &["a"]).is_empty());
    open(&mut client, ActiveView::Channel(GENERAL));
    assert_eq!(show(&mut client, &["a"]), ["a"]);
    Ok(())
}

#[test]
fn going_back_from_a_topic_asks_for_nothing_again() -> TestResult {
    let mut client = in_general()?;
    show(&mut client, &["a", "b"]);
    answer(&mut client, "a", &[10])?;
    client.run(ModelInput::Ui(UiAction::OpenConversation(
        ConversationKey::channel_topic(GENERAL, "a"),
    )));
    // An answer that comes while the Topic is read is kept.
    answer(&mut client, "b", &[20])?;
    open(&mut client, ActiveView::Channel(GENERAL));
    assert!(show(&mut client, &["a", "b"]).is_empty());
    assert_eq!(
        (first(&client, "a"), first(&client, "b")),
        (Some(10), Some(20))
    );

    // Another Channel takes their place.
    open(&mut client, ActiveView::Channel(ChannelId(4)));
    open(&mut client, ActiveView::Channel(GENERAL));
    assert_eq!(show(&mut client, &["a", "b"]), ["a", "b"]);
    Ok(())
}

#[test]
fn events_change_the_first_messages() -> TestResult {
    let mut client = in_general()?;
    show(&mut client, &["a", "b", "c"]);
    answer(&mut client, "a", &[10])?;
    answer(&mut client, "b", &[20])?;
    answer(&mut client, "c", &[])?;

    client.event(
        id(),
        json!({"type": "update_message_flags", "op": "add", "flag": "starred", "messages": [10], "all": false}),
    );
    let first_of_a = client.acct().open_message(MessageId(10));
    assert_eq!(
        first_of_a.map(|m| m.flags.as_slice()),
        Some(["starred".to_owned()].as_slice())
    );

    // A reply changes nothing, and the first message of an empty Topic does.
    client.event(
        id(),
        json!({"type": "message", "message": message(30, "a"), "flags": []}),
    );
    assert_eq!(first(&client, "a"), Some(10));
    client.event(
        id(),
        json!({"type": "message", "message": message(31, "c"), "flags": []}),
    );
    assert_eq!(show(&mut client, &["a", "b", "c"]), ["c"]);
    answer(&mut client, "c", &[31])?;

    // Without its first message, a Topic starts with another one.
    client.event(
        id(),
        json!({"type": "delete_message", "message_ids": [10], "message_type": "stream",
            "stream_id": GENERAL.0, "topic": "a"}),
    );
    assert_eq!(show(&mut client, &["a", "b", "c"]), ["a"]);
    answer(&mut client, "a", &[30])?;

    // An older message moved into "a" from "b": both start with another one now.
    client.event(
        id(),
        json!({"type": "update_message", "message_id": 20, "message_ids": [20], "flags": [],
            "stream_id": GENERAL.0, "orig_subject": "b", "subject": "a",
            "propagate_mode": "change_one", "user_id": 2, "edit_timestamp": 50,
            "rendering_only": false}),
    );
    assert_eq!(show(&mut client, &["a", "b", "c"]), ["a", "b"]);
    Ok(())
}

#[test]
fn a_message_deleted_while_it_was_on_its_way_is_asked_for_again() -> TestResult {
    let mut client = in_general()?;
    show(&mut client, &["a"]);
    client.event(
        id(),
        json!({"type": "delete_message", "message_ids": [10], "message_type": "stream",
            "stream_id": GENERAL.0, "topic": "a"}),
    );
    answer(&mut client, "a", &[10])?;
    assert_eq!(first(&client, "a"), None);
    assert_eq!(show(&mut client, &["a"]), ["a"]);
    Ok(())
}

#[test]
fn after_missed_events_the_old_messages_show_until_the_new_ones_come() -> TestResult {
    let mut client = in_general()?;
    show(&mut client, &["a", "b"]);
    answer(&mut client, "a", &[10])?;
    // Nothing was missed, but the request for "b" went with the old queue.
    register(&mut client, true)?;
    assert_eq!(show(&mut client, &["a", "b"]), ["b"]);
    answer(&mut client, "b", &[20])?;

    register(&mut client, false)?;
    assert_eq!(first(&client, "a"), Some(10));
    assert_eq!(show(&mut client, &["a", "b"]), ["a", "b"]);
    answer(&mut client, "a", &[11])?;
    assert_eq!(first(&client, "a"), Some(11));
    Ok(())
}
