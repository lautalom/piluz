//! The Organization's icon, what the model knows about Channels, and subscribing to, leaving, and
//! muting them.

#![allow(clippy::expect_used)]

mod common;

use common::BaseClient;
use serde_json::{Value, json};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ChannelId, ChannelSummary, ConnectionState, Effect,
    ModelInput, SidebarChange, UiAction, WriteError, custom_realm_icon,
};

/// Subscribed.
const GENERAL: ChannelId = ChannelId(5);
/// Visible, and never subscribed to.
const DESIGN: ChannelId = ChannelId(6);
/// Subscribed and archived.
const ARCHIVED: ChannelId = ChannelId(7);
const UNKNOWN: ChannelId = ChannelId(404);
const ICON: &str = "/user_avatars/2/realm/icon.png?version=3";
const GRAVATAR: &str = "https://secure.gravatar.com/avatar/ab?d=identicon";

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
        let mut client = Self(BaseClient::new(id(), "https://chat.zune.test", 5_000));
        client.register(json!({}));
        client
    }

    fn channel(&self, id: ChannelId) -> &ChannelSummary {
        &self.acct().channels[&id]
    }

    /// Whether `id` is muted, which the sidebar and the unread counts have to agree on.
    fn muted(&self, id: ChannelId) -> bool {
        let muted = self.channel(id).muted;
        assert_eq!(self.acct().unread.is_channel_muted(id), muted);
        muted
    }

    /// Registers a queue in place of the current one, with the fields of `extra` added.
    fn register(&mut self, extra: Value) {
        let mut raw = json!({
            "queue_id": "q", "last_event_id": -1, "zulip_feature_level": 400,
            "subscriptions": [
                {"stream_id": 5, "name": "general", "description": "Anything goes"},
                {"stream_id": 7, "name": "old", "is_archived": true},
            ],
            "never_subscribed": [
                {"stream_id": 6, "name": "design", "description": "Pixels", "invite_only": true},
            ],
        });
        if let (Some(raw), Value::Object(extra)) = (raw.as_object_mut(), extra) {
            raw.extend(extra);
        }
        self.register_value(id(), raw, false);
    }

    fn event(&mut self, event: Value) -> Vec<Effect> {
        self.0.event(id(), event)
    }

    fn subscription_update(&mut self, property: &str, value: Value) -> Vec<Effect> {
        self.event(json!({
            "type": "subscription", "op": "update", "stream_id": 5,
            "property": property, "value": value
        }))
    }

    fn stream_update(&mut self, property: &str, value: Value) -> Vec<Effect> {
        self.event(json!({
            "type": "stream", "op": "update", "stream_id": 5, "name": "general",
            "property": property, "value": value
        }))
    }

    fn act(&mut self, action: UiAction) -> Vec<Effect> {
        self.run(ModelInput::Ui(action))
    }

    fn set_muted(&mut self, channel_id: ChannelId, muted: bool) -> Vec<Effect> {
        self.act(UiAction::SetChannelMuted { channel_id, muted })
    }

    fn mute_finished(&mut self, previous_muted: bool, result: Result<(), String>) -> Vec<Effect> {
        self.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::ChannelMuteUpdated {
                channel_id: GENERAL,
                previous_muted,
                result,
            },
        })
    }

    fn color(&self, channel_id: ChannelId) -> Option<&str> {
        self.channel(channel_id).color.as_deref()
    }

    fn set_color(&mut self, channel_id: ChannelId, color: &str) -> Vec<Effect> {
        self.act(UiAction::SetChannelColor {
            channel_id,
            color: color.to_owned(),
        })
    }

    fn color_finished(
        &mut self,
        previous_color: Option<&str>,
        result: Result<(), String>,
    ) -> Vec<Effect> {
        self.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::ChannelColorUpdated {
                channel_id: GENERAL,
                previous_color: previous_color.map(str::to_owned),
                result,
            },
        })
    }
}

fn id() -> AccountId {
    AccountId("acct-1".to_owned())
}

fn refused() -> Result<(), String> {
    Err("Refused".to_owned())
}

/// The muted value of `general` that these effects save in the cache.
fn saved(effects: &[Effect]) -> Vec<bool> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PersistSidebarChange {
                change: SidebarChange::UpsertChannel(c),
                ..
            } if c.id == GENERAL => Some(c.muted),
            _ => None,
        })
        .collect()
}

// Organization icon

#[test]
fn only_an_uploaded_icon_is_kept() {
    for (url, source, kept) in [
        (Some(ICON), Some("U"), true),
        (Some(GRAVATAR), Some("U"), true),
        (Some(ICON), Some("G"), false),
        (Some(ICON), Some("D"), false),
        (Some(ICON), None, true),
        (Some(ICON), Some(""), true),
        (Some("https://cdn.zune.test/icon.png"), None, true),
        (Some(GRAVATAR), None, false),
        (Some("https://gravatar.com/avatar/ab"), Some(""), false),
        (Some("  "), Some("U"), false),
        (None, Some("U"), false),
        (None, None, false),
    ] {
        let icon = custom_realm_icon(url, source);
        assert_eq!(icon.is_some(), kept, "{url:?} {source:?}");
        assert_eq!(icon.as_deref(), url.filter(|_| kept));
    }
    let padded = custom_realm_icon(Some(" /icon.png\n"), Some("U"));
    assert_eq!(padded.as_deref(), Some("/icon.png"));
}

#[test]
fn the_icon_comes_from_register_and_follows_realm_events() {
    let mut client = Client::new();
    assert_eq!(client.acct().resolved_realm_icon_url(), None);
    client.register(json!({"realm_icon_url": ICON, "realm_icon_source": "U"}));
    assert_eq!(client.acct().realm_icon_url.as_deref(), Some(ICON));
    assert_eq!(
        client.acct().resolved_realm_icon_url().as_deref(),
        Some("https://chat.zune.test/user_avatars/2/realm/icon.png?version=3")
    );
    let debug = format!("{:?}", client.acct());
    assert!(debug.contains("has_realm_icon: true"), "{debug}");
    assert!(!debug.contains("icon.png"), "{debug}");

    // A register that says nothing about the icon keeps it, and one that names Gravatar does not.
    client.register(json!({}));
    assert_eq!(client.acct().realm_icon_url.as_deref(), Some(ICON));
    client.register(json!({"realm_icon_url": GRAVATAR, "realm_icon_source": "G"}));
    assert_eq!(client.acct().realm_icon_url, None);

    let icon_event = |url: &str, source: &str| {
        json!({
            "type": "realm", "op": "update_dict", "property": "icon",
            "data": {"icon_url": url, "icon_source": source}
        })
    };
    client.event(icon_event("/new.png", "U"));
    assert_eq!(client.acct().realm_icon_url.as_deref(), Some("/new.png"));
    client.event(json!({
        "type": "realm", "op": "update", "property": "name", "value": "Zune"
    }));
    assert_eq!(client.acct().realm_icon_url.as_deref(), Some("/new.png"));
    client.event(icon_event(GRAVATAR, "G"));
    assert_eq!(client.acct().realm_icon_url, None);

    // Refused like every other URL that is not https.
    client.event(icon_event("http://cdn.zune.test/icon.png", "U"));
    assert_eq!(client.acct().resolved_realm_icon_url(), None);
}

// Channel details

#[test]
fn channels_keep_their_description_and_privacy_through_other_changes() {
    let details = |client: &Client, id: ChannelId| {
        let channel = client.channel(id);
        (channel.description.clone(), channel.invite_only)
    };
    let mut client = Client::new();
    assert_eq!(
        details(&client, DESIGN),
        ("Pixels".to_owned(), true),
        "never subscribed"
    );
    let general = ("Anything goes".to_owned(), false);
    assert_eq!(details(&client, GENERAL), general);

    client.set_muted(GENERAL, true);
    client.subscription_update("pin_to_top", json!(true));
    client.subscription_update("color", json!("#fff"));
    client.stream_update("name", json!("lobby"));
    client.stream_update("is_archived", json!(true));
    client.stream_update("is_archived", json!(false));
    client.event(json!({
        "type": "subscription", "op": "remove",
        "subscriptions": [{"stream_id": 5, "name": "lobby"}]
    }));
    assert_eq!(client.channel(GENERAL).name, "lobby");
    assert_eq!(details(&client, GENERAL), general);

    let fx = client.stream_update("description", json!("Off topic"));
    assert!(fx.is_empty(), "the cache holds no descriptions: {fx:?}");
    client.stream_update("invite_only", json!(true));
    assert_eq!(details(&client, GENERAL), ("Off topic".to_owned(), true));

    let channel = json!({"stream_id": 5, "name": "lobby", "description": "Back"});
    client.event(json!({"type": "stream", "op": "create", "streams": [channel]}));
    assert_eq!(details(&client, GENERAL), ("Back".to_owned(), false));
    client.event(json!({
        "type": "subscription", "op": "add", "subscriptions": [
            {"stream_id": 6, "name": "design", "description": "More pixels", "invite_only": true}
        ]
    }));
    assert_eq!(details(&client, DESIGN), ("More pixels".to_owned(), true));
    let debug = format!("{:?}", client.channel(DESIGN));
    assert!(debug.contains("description_len: 11"), "{debug}");
    assert!(!debug.contains("pixels"), "{debug}");
}

// Muting

#[test]
fn muting_a_channel_shows_at_once_and_is_undone_when_refused() {
    let mut client = Client::new();
    let fx = client.set_muted(GENERAL, true);
    assert!(client.muted(GENERAL));
    assert_eq!(saved(&fx), [true]);
    assert!(
        fx.contains(&Effect::Request {
            account: id(),
            request: AccountRequest::SetChannelMuted {
                channel_id: GENERAL,
                muted: true,
                previous_muted: false,
            },
        }),
        "{fx:?}"
    );

    let fx = client.mute_finished(false, refused());
    assert!(!client.muted(GENERAL));
    assert_eq!(saved(&fx), [false]);
    assert_eq!(
        client
            .acct()
            .write_error
            .as_ref()
            .and_then(WriteError::text),
        Some("Refused")
    );

    client.act(UiAction::DismissWriteError);
    client.set_muted(GENERAL, true);
    assert!(client.mute_finished(false, Ok(())).is_empty());
    assert!(client.muted(GENERAL));
    assert_eq!(client.acct().write_error, None);
}

#[test]
fn refusing_two_mute_changes_ends_at_the_value_before_both() {
    let mut client = Client::new();
    client.set_muted(GENERAL, true);
    client.set_muted(GENERAL, false);
    client.mute_finished(false, refused());
    assert!(!client.muted(GENERAL), "the later change still shows");
    client.mute_finished(true, refused());
    assert!(!client.muted(GENERAL));
}

#[test]
fn a_mute_event_settles_the_change_before_its_answer() {
    for (property, value) in [("is_muted", true), ("in_home_view", false)] {
        let mut client = Client::new();
        client.set_muted(GENERAL, true);
        client.subscription_update(property, json!(value));
        // Late, and about a change that the server has made.
        client.mute_finished(false, refused());
        assert!(client.muted(GENERAL), "{property}");
    }

    // A change made by another client is saved too.
    let mut client = Client::new();
    assert_eq!(
        saved(&client.subscription_update("is_muted", json!(true))),
        [true]
    );
    assert!(client.muted(GENERAL));
    assert!(saved(&client.subscription_update("in_home_view", json!(false))).is_empty());
}

#[test]
fn joining_or_losing_a_channel_forgets_mute_changes_in_flight() {
    let general = json!({"stream_id": 5, "name": "general", "is_muted": true});
    for before_joining in [
        json!({"type": "subscription", "op": "add", "subscriptions": [general.clone()]}),
        json!({"type": "stream", "op": "delete", "stream_ids": [5], "streams": [{"stream_id": 5}]}),
    ] {
        let mut client = Client::new();
        client.set_muted(GENERAL, true);
        client.event(before_joining);
        client.event(json!({
            "type": "subscription", "op": "add", "subscriptions": [general.clone()]
        }));
        // A change from before, which would otherwise go back to not muted.
        assert!(client.mute_finished(false, refused()).is_empty());
        assert!(client.muted(GENERAL));
    }
}

#[test]
fn a_new_queue_forgets_mute_changes_in_flight() {
    let mut client = Client::new();
    client.set_muted(GENERAL, true);
    client.register(json!({
        "subscriptions": [{"stream_id": 5, "name": "general", "is_muted": true}]
    }));
    assert!(client.mute_finished(false, refused()).is_empty());
    assert!(client.muted(GENERAL), "what the register said");
    assert_eq!(
        client
            .acct()
            .write_error
            .as_ref()
            .and_then(WriteError::text),
        Some("Refused")
    );
}

fn saved_colors(effects: &[Effect]) -> Vec<Option<String>> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PersistSidebarChange {
                change: SidebarChange::UpsertChannel(c),
                ..
            } if c.id == GENERAL => Some(c.color.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn changing_channel_color_updates_optimistically_and_rolls_back_on_failure() {
    let mut client = Client::new();
    let fx = client.set_color(GENERAL, "#4F8DE4");
    assert_eq!(client.color(GENERAL), Some("#4f8de4"));
    assert_eq!(saved_colors(&fx), [Some("#4f8de4".to_owned())]);
    assert!(
        fx.contains(&Effect::Request {
            account: id(),
            request: AccountRequest::SetChannelColor {
                channel_id: GENERAL,
                color: "#4f8de4".to_owned(),
                previous_color: None,
            },
        }),
        "{fx:?}"
    );

    let fx = client.color_finished(None, refused());
    assert_eq!(client.color(GENERAL), None);
    assert_eq!(saved_colors(&fx), [None]);
    assert_eq!(
        client
            .acct()
            .write_error
            .as_ref()
            .and_then(WriteError::text),
        Some("Refused")
    );

    client.act(UiAction::DismissWriteError);
    client.set_color(GENERAL, "#76ce90");
    assert!(client.color_finished(None, Ok(())).is_empty());
    assert_eq!(client.color(GENERAL), Some("#76ce90"));
    assert_eq!(client.acct().write_error, None);
}

#[test]
fn refusing_two_color_changes_rolls_back_to_original_color() {
    let mut client = Client::new();
    client.set_color(GENERAL, "#76ce90");
    client.set_color(GENERAL, "#e4523d");
    client.color_finished(None, refused());
    assert_eq!(
        client.color(GENERAL),
        Some("#e4523d"),
        "later change remains while in flight"
    );
    client.color_finished(Some("#76ce90"), refused());
    assert_eq!(client.color(GENERAL), None);
}

#[test]
fn color_subscription_event_settles_in_flight_write_and_syncs_other_clients() {
    let mut client = Client::new();
    client.set_color(GENERAL, "#76ce90");
    client.subscription_update("color", json!("#76ce90"));
    // Late failure after event settled the color does not roll back.
    client.color_finished(None, refused());
    assert_eq!(client.color(GENERAL), Some("#76ce90"));

    // Event from another client updates and persists the color.
    let fx = client.subscription_update("color", json!("#bd86e5"));
    assert_eq!(client.color(GENERAL), Some("#bd86e5"));
    assert_eq!(saved_colors(&fx), [Some("#bd86e5".to_owned())]);
}

#[test]
fn invalid_same_or_unsubscribed_color_changes_are_ignored() {
    let mut client = Client::new();
    assert!(client.set_color(GENERAL, "red").is_empty());
    assert!(client.set_color(GENERAL, "#12345").is_empty());
    assert!(client.set_color(DESIGN, "#76ce90").is_empty());
    client.set_color(GENERAL, "#76ce90");
    assert!(client.set_color(GENERAL, "#76CE90").is_empty());
}

#[test]
fn only_a_subscribed_channel_can_be_muted_and_only_to_change_it() {
    let mut client = Client::new();
    for channel in [DESIGN, ARCHIVED, UNKNOWN] {
        assert!(client.set_muted(channel, true).is_empty(), "{channel:?}");
    }
    assert!(client.set_muted(GENERAL, false).is_empty());
}

// Subscribing

#[test]
fn subscribing_and_leaving_name_the_channel_and_wait_for_the_event() {
    let mut client = Client::new();
    let fx = client.act(UiAction::SubscribeChannel(DESIGN));
    assert_eq!(
        fx,
        [Effect::Request {
            account: id(),
            request: AccountRequest::SubscribeChannel {
                channel_id: DESIGN,
                name: "design".to_owned(),
            },
        }]
    );
    assert!(!client.channel(DESIGN).subscribed);
    let fx = client.act(UiAction::UnsubscribeChannel(GENERAL));
    assert_eq!(
        fx,
        [Effect::Request {
            account: id(),
            request: AccountRequest::UnsubscribeChannel {
                channel_id: GENERAL,
                name: "general".to_owned(),
            },
        }]
    );
    assert!(client.channel(GENERAL).subscribed);

    for channel in [ARCHIVED, UNKNOWN] {
        assert!(client.act(UiAction::SubscribeChannel(channel)).is_empty());
        assert!(client.act(UiAction::UnsubscribeChannel(channel)).is_empty());
    }
    assert_eq!(client.acct().write_error, None);
}

#[test]
fn a_failed_subscription_change_is_reported() {
    let mut client = Client::new();
    for subscribed in [true, false] {
        let mut finish = |result| {
            client.act(UiAction::DismissWriteError);
            client.run(ModelInput::Response {
                account: id(),
                response: AccountResponse::ChannelSubscriptionFinished {
                    channel_id: DESIGN,
                    subscribed,
                    result,
                },
            });
            client.acct().write_error.clone()
        };
        assert_eq!(finish(Ok(())), None);
        assert_eq!(
            finish(refused()).as_ref().and_then(WriteError::text),
            Some("Refused")
        );
    }

    client.act(UiAction::DismissWriteError);
    client.app.accounts[0].connection = ConnectionState::Offline;
    for action in [
        UiAction::SubscribeChannel(DESIGN),
        UiAction::UnsubscribeChannel(GENERAL),
    ] {
        assert!(client.act(action).is_empty());
        let error = client
            .acct()
            .write_error
            .as_ref()
            .and_then(WriteError::text)
            .unwrap_or_default();
        assert!(error.starts_with("Offline."), "{error}");
    }
}

#[test]
fn rapid_three_toggle_channel_mute_and_idempotent_topic_policy() {
    let mut client = Client::new();
    assert!(!client.muted(GENERAL));
    // false -> true -> false -> true, finishing in FIFO order with #3 rejected.
    client.set_muted(GENERAL, true);
    client.set_muted(GENERAL, false);
    client.set_muted(GENERAL, true);
    client.mute_finished(false, Ok(()));
    client.mute_finished(true, Ok(()));
    client.mute_finished(false, refused());
    assert!(!client.muted(GENERAL));

    // Setting the same topic visibility policy twice emits no second effect.
    let first = client.act(UiAction::SetTopicVisibility {
        channel_id: GENERAL,
        topic: "News".to_owned(),
        policy: zmodel::VisibilityPolicy::Muted,
    });
    assert!(matches!(
        first.as_slice(),
        [
            Effect::PersistSidebarChange {
                change: zmodel::SidebarChange::SetTopicPolicy { .. },
                ..
            },
            Effect::Request {
                request: AccountRequest::UpdateUserTopic { .. },
                ..
            }
        ]
    ));
    let second = client.act(UiAction::SetTopicVisibility {
        channel_id: GENERAL,
        topic: "news".to_owned(),
        policy: zmodel::VisibilityPolicy::Muted,
    });
    assert!(second.is_empty(), "duplicate policy emitted {second:?}");
}
