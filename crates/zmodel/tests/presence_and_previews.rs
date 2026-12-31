//! Presence, avatars, and the previews of the Direct Message list, from `/register` and the events
//! and pages after it.

#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

mod common;

use common::BaseClient;
use serde_json::{Value, json};
use zapi::{Anchor, MessageDto, NarrowTerm};
use zmodel::{
    AccountId, AccountRequest, AccountResponse, ActiveView, ChannelId, ConnectionChanged,
    ConnectionState, ConversationKey, DmPreview, Effect, MessageId, ModelInput, PresenceStatus,
    UiAction, UserId, UserPresence, dm_preview_snippet,
};

const REGISTER: &str = include_str!("../../../fixtures/zulip-13.5/register.json");
/// The user of the fixture.
const ME: UserId = UserId(9);
const ALICE: UserId = UserId(8);
/// Known only from the unread Direct Message 14 in the fixture.
const BOT: UserId = UserId(7);
/// The server's clock, in seconds since the epoch.
const NOW: i64 = 1_800_000_000;
/// The model's clock, which counts from the start of the app.
const UPTIME_MS: u64 = 5_000;
/// The model's clock in seconds.
const UPTIME: i64 = 5;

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
        Self::registered(|_| {})
    }

    /// A connected client whose fixture went through `edit`.
    fn registered(edit: impl FnOnce(&mut Value)) -> Self {
        let mut client = Self(BaseClient::new(id(), "https://chat.zune.test", UPTIME_MS));
        client.register(false, edit);
        assert_eq!(client.acct().connection, ConnectionState::Connected);
        client
    }

    fn register(&mut self, planned: bool, edit: impl FnOnce(&mut Value)) -> Vec<Effect> {
        let mut raw: Value = serde_json::from_str(REGISTER).expect("fixture");
        raw["server_timestamp"] = json!(NOW);
        edit(&mut raw);
        self.register_value(id(), raw, planned)
    }

    fn event(&mut self, event: Value) -> Vec<Effect> {
        self.0.event(id(), event)
    }

    fn receive(&mut self, id: u64, text: &str) {
        self.event(json!({"type": "message", "flags": [], "message": dm_json(id, text)}));
    }

    fn delete(&mut self, id: u64) {
        self.event(json!({
            "type": "delete_message", "message_ids": [id], "message_type": "private"
        }));
    }

    fn open(&mut self, conversation: &ConversationKey) {
        self.run(ModelInput::Ui(UiAction::OpenConversation(
            conversation.clone(),
        )));
    }

    fn history(&mut self, page: Vec<MessageDto>, before: Option<u64>, found_newest: bool) {
        self.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::HistoryLoaded {
                conversation: alice(),
                messages: page,
                before_id: before.map(MessageId),
                found_oldest: false,
                found_newest,
            },
        });
    }

    fn recent_dms(&mut self, messages: Vec<MessageDto>) -> Vec<Effect> {
        self.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::RecentDmsLoaded { messages },
        })
    }

    fn recent_dms_failed(&mut self) -> Vec<Effect> {
        self.run(ModelInput::Response {
            account: id(),
            response: AccountResponse::RecentDmsFailed {
                error: "failed".to_owned(),
            },
        })
    }

    /// Opens the Conversation with Alice at message 1049 and pages back until the window has
    /// dropped the newest messages. Returns the first message loaded.
    fn scroll_back(&mut self) -> u64 {
        let page = |ids: std::ops::Range<u64>| ids.map(|n| dm(n, &format!("m{n}"))).collect();
        self.open(&alice());
        self.history(page(1000..1050), None, true);
        assert_eq!(self.preview(&alice()), Some((1049, "m1049")));
        let mut first = 1000;
        while !self.acct().detached_from_live {
            self.history(page(first - 100..first), Some(first), false);
            first -= 100;
        }
        first
    }

    fn connection(&mut self, state: ConnectionState) -> Vec<Effect> {
        self.run(ModelInput::ConnectionChanged(ConnectionChanged {
            account: id(),
            state,
        }))
    }

    /// The status of `user` as the UI asks for it.
    fn status(&self, user: UserId) -> PresenceStatus {
        self.acct().presence_status(user, self.app.now_ms)
    }

    fn see(&mut self, user: UserId, active: Option<i64>, idle: Option<i64>) {
        self.acct_mut().presence = BTreeMap::from([(user, seen(active, idle))]);
    }

    /// The preview of the Direct Message Conversation `key`: its message and text.
    fn preview(&self, key: &ConversationKey) -> Option<(u64, &str)> {
        let dms = &self.acct().dm_conversations;
        let preview = dms.iter().find(|d| &d.key == key)?.preview.as_ref()?;
        Some((preview.message_id.0, &preview.preview_text))
    }
}

fn id() -> AccountId {
    AccountId("acct-1".to_owned())
}

fn seen(active: Option<i64>, idle: Option<i64>) -> UserPresence {
    UserPresence {
        active_timestamp: active,
        idle_timestamp: idle,
    }
}

/// The Direct Message Conversation with Alice, whose newest message in the fixture is 27.
fn alice() -> ConversationKey {
    ConversationKey::direct_message([ME, ALICE])
}

fn bot() -> ConversationKey {
    ConversationKey::direct_message([ME, BOT])
}

fn dm_json(id: u64, text: &str) -> Value {
    json!({
        "id": id, "sender_id": ALICE.0, "sender_full_name": "Alice Example", "type": "private",
        "display_recipient": [
            {"id": ALICE.0, "full_name": "Alice Example"},
            {"id": ME.0, "full_name": "Bob Example"},
        ],
        "subject": "", "content": format!("<p>{text}</p>"), "timestamp": id, "flags": []
    })
}

fn dm(id: u64, text: &str) -> MessageDto {
    serde_json::from_value(dm_json(id, text)).expect("message")
}

fn cached(id: u64, text: &str) -> DmPreview {
    DmPreview {
        message_id: MessageId(id),
        sender_id: ALICE,
        sender_name: "Alice Example".to_owned(),
        preview_text: text.to_owned(),
        timestamp: id as i64,
    }
}

fn asks_for_dms(effects: &[Effect]) -> bool {
    effects.iter().any(|e| {
        matches!(
            e,
            Effect::Request {
                request: AccountRequest::FetchRecentDms { .. },
                ..
            }
        )
    })
}

// Presence

#[test]
fn recent_activity_shows_as_online_then_idle_then_offline() {
    let mut client = Client::new();
    assert_eq!(client.acct().presence_offline_threshold_secs, 200);
    assert_eq!(client.status(ALICE), PresenceStatus::Offline);
    for (active, idle, status) in [
        (Some(NOW), Some(NOW), PresenceStatus::Online),
        (Some(NOW - 200), None, PresenceStatus::Online),
        (Some(NOW - 201), None, PresenceStatus::Offline),
        (Some(NOW - 201), Some(NOW - 200), PresenceStatus::Idle),
        (None, Some(NOW - 201), PresenceStatus::Offline),
        (None, None, PresenceStatus::Offline),
        // Clocks differ by a little, but nobody was seen next week.
        (Some(NOW + 200), None, PresenceStatus::Online),
        (Some(NOW + 201), None, PresenceStatus::Offline),
        (Some(i64::MAX), Some(i64::MIN), PresenceStatus::Offline),
    ] {
        client.see(ALICE, active, idle);
        assert_eq!(client.status(ALICE), status, "{active:?} {idle:?}");
    }
}

#[test]
fn statuses_sort_from_online_to_offline() {
    let mut statuses = [
        PresenceStatus::Offline,
        PresenceStatus::Online,
        PresenceStatus::Idle,
    ];
    statuses.sort();
    assert_eq!(
        statuses,
        [
            PresenceStatus::Online,
            PresenceStatus::Idle,
            PresenceStatus::Offline
        ]
    );
}

#[test]
fn the_server_sets_the_offline_threshold() {
    let mut client = Client::registered(|reg| {
        reg["server_presence_offline_threshold_seconds"] = json!(600);
    });
    client.see(ALICE, Some(NOW - 600), None);
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
    client.see(ALICE, Some(NOW - 601), None);
    assert_eq!(client.status(ALICE), PresenceStatus::Offline);
}

/// `user_settings.presence_enabled` in the registration.
fn shows_presence(enabled: bool) -> impl FnOnce(&mut Value) {
    move |reg| reg["user_settings"] = json!({"presence_enabled": enabled})
}

/// The event sent when the user turns their presence on or off in any client.
fn presence_enabled_event(enabled: bool) -> Value {
    json!({
        "type": "user_settings", "op": "update", "property": "presence_enabled", "value": enabled
    })
}

/// The server's report about the current user can be minutes old, or idle from another client,
/// while they are using this one.
#[test]
fn the_current_user_is_online_whatever_the_server_last_reported() {
    let old = NOW - 9_000;
    let mut client = Client::registered(|reg| {
        reg["user_settings"] = json!({"presence_enabled": true});
        reg["presences"] = json!({"9": {"active_timestamp": old, "idle_timestamp": old}});
    });
    assert_eq!(client.acct().presence[&ME], seen(Some(old), Some(old)));
    assert_eq!(client.status(ME), PresenceStatus::Online);

    for report in [
        seen(Some(old), Some(NOW)),
        seen(None, Some(NOW)),
        seen(None, None),
    ] {
        client.run(ModelInput::PresenceUpdated {
            account: id(),
            presences: BTreeMap::from([(ME, report), (ALICE, report)]),
            server_timestamp: Some(NOW as f64),
        });
        assert_eq!(client.status(ME), PresenceStatus::Online, "{report:?}");
    }
    // Everyone else is what the reports say.
    assert_eq!(client.status(ALICE), PresenceStatus::Idle);

    // A server that sends no user settings says nothing about hiding.
    let client = Client::registered(|reg| {
        if let Some(reg) = reg.as_object_mut() {
            reg.remove("user_settings");
        }
    });
    assert!(client.acct().user_presence_enabled);
    assert_eq!(client.status(ME), PresenceStatus::Online);
}

#[test]
fn a_user_who_hides_their_presence_is_offline_to_themselves() {
    let mut client = Client::registered(shows_presence(false));
    for user in [ME, ALICE] {
        client.run(ModelInput::PresenceUpdated {
            account: id(),
            presences: BTreeMap::from([(user, seen(Some(NOW), Some(NOW)))]),
            server_timestamp: Some(NOW as f64),
        });
    }
    assert_eq!(client.status(ME), PresenceStatus::Offline);
    assert_eq!(client.status(ALICE), PresenceStatus::Online);

    // The next registration has the say, whether or not it takes over the old queue.
    client.register(true, shows_presence(true));
    assert_eq!(client.status(ME), PresenceStatus::Online);
    client.register(false, shows_presence(false));
    assert_eq!(client.status(ME), PresenceStatus::Offline);
}

#[test]
fn hiding_presence_in_another_client_shows_at_once() {
    let mut client = Client::registered(shows_presence(true));
    client.see(ALICE, Some(NOW), Some(NOW));
    for (enabled, status) in [
        (false, PresenceStatus::Offline),
        (true, PresenceStatus::Online),
        (false, PresenceStatus::Offline),
    ] {
        client.event(presence_enabled_event(enabled));
        assert_eq!(client.status(ME), status);
        assert_eq!(client.status(ALICE), PresenceStatus::Online);
        // Other settings and values that are no boolean leave it as it is.
        for other in [
            json!({"type": "user_settings", "op": "update", "property": "timezone", "value": true}),
            json!({"type": "user_settings", "op": "update", "property": "presence_enabled",
                "value": "true"}),
        ] {
            client.event(other);
            assert_eq!(client.status(ME), status);
        }
    }
    client.event(presence_enabled_event(true));
    client.connection(ConnectionState::Offline);
    assert_eq!(client.status(ME), PresenceStatus::Offline, "disconnected");
}

#[test]
fn everyone_is_offline_while_disconnected_or_with_presence_disabled() {
    let mut client = Client::new();
    client.see(ALICE, Some(NOW), None);
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
    for state in [
        ConnectionState::Offline,
        ConnectionState::Connecting,
        ConnectionState::Backoff {
            attempt: 1,
            retry_in_ms: 1,
        },
    ] {
        client.acct_mut().connection = state;
        assert_eq!(client.status(ALICE), PresenceStatus::Offline, "{state:?}");
        assert_eq!(client.status(ME), PresenceStatus::Offline, "{state:?}");
    }

    let mut client = Client::registered(|reg| reg["realm_presence_disabled"] = json!(true));
    client.see(ALICE, Some(NOW), None);
    assert_eq!(client.status(ALICE), PresenceStatus::Offline);
    assert_eq!(client.status(ME), PresenceStatus::Offline);
}

#[test]
fn the_age_of_a_report_is_measured_by_the_clock_of_the_server() {
    let mut client = Client::registered(|reg| {
        reg["server_timestamp"] = json!(NOW as f64 + 0.75);
        reg["presences"] = json!({"8": {"active_timestamp": NOW - 30}});
    });
    let offset = Some(NOW - UPTIME);
    assert_eq!(client.acct().server_clock_offset_secs, offset);
    assert_eq!(client.status(ALICE), PresenceStatus::Online);

    // Neither a time that cannot be right nor a missing one changes it.
    for wrong in [json!(-5.0), json!(1e300), json!(null)] {
        client.event(json!({
            "type": "presence", "user_id": 8, "server_timestamp": wrong, "presence": {}
        }));
        assert_eq!(client.acct().server_clock_offset_secs, offset);
    }
    for wrong in [
        1e300,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        -1e300,
    ] {
        client.run(ModelInput::PresenceUpdated {
            account: id(),
            presences: BTreeMap::new(),
            server_timestamp: Some(wrong),
        });
        assert_eq!(client.acct().server_clock_offset_secs, offset, "{wrong}");
        assert_eq!(client.status(ALICE), PresenceStatus::Online, "{wrong}");
    }

    // The report grows old as the model's clock goes on.
    client.run(ModelInput::Tick {
        now_ms: UPTIME_MS + 170_000,
        unix_secs: 0,
    });
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
    client.run(ModelInput::Tick {
        now_ms: UPTIME_MS + 171_000,
        unix_secs: 0,
    });
    assert_eq!(client.status(ALICE), PresenceStatus::Offline);
}

#[test]
fn nobody_else_is_online_until_the_server_has_named_its_time() {
    let mut client = Client::registered(|reg| reg["server_timestamp"] = json!(null));
    assert_eq!(client.acct().server_clock_offset_secs, None);
    for timestamp in [NOW, UPTIME] {
        client.see(ALICE, Some(timestamp), Some(timestamp));
        assert_eq!(client.status(ALICE), PresenceStatus::Offline);
    }
    client.see(ME, Some(NOW), None);
    assert_eq!(client.status(ME), PresenceStatus::Online);
    client.acct_mut().presence_disabled = true;
    assert_eq!(client.status(ME), PresenceStatus::Offline);
    client.acct_mut().presence_disabled = false;

    client.run(ModelInput::PresenceUpdated {
        account: id(),
        presences: BTreeMap::from([(ALICE, seen(Some(NOW - 1), None))]),
        server_timestamp: Some(NOW as f64 + 0.5),
    });
    assert_eq!(client.acct().server_clock_offset_secs, Some(NOW - UPTIME));
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
}

#[test]
fn a_server_time_counts_from_the_first_millisecond_of_the_app() {
    let mut client = Client::registered(|reg| reg["server_timestamp"] = json!(null));
    client.app.now_ms = 0;
    client.run(ModelInput::PresenceUpdated {
        account: id(),
        presences: BTreeMap::from([(ALICE, seen(Some(NOW), None))]),
        server_timestamp: Some(NOW as f64),
    });
    assert_eq!(client.acct().server_clock_offset_secs, Some(NOW));
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
}

#[test]
fn a_deactivated_user_is_forgotten_at_once() {
    let mut client = Client::new();
    client.see(ALICE, Some(NOW), Some(NOW));
    let update = |active: bool| {
        json!({
            "type": "realm_user", "op": "update", "person": {"user_id": 8, "is_active": active}
        })
    };
    client.event(update(true));
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
    client.event(update(false));
    assert!(client.acct().presence.is_empty());
    assert_eq!(client.status(ALICE), PresenceStatus::Offline);
}

#[test]
fn a_presence_report_never_moves_a_timestamp_back() {
    let mut presence = seen(Some(20), None);
    presence.merge(seen(Some(10), Some(5)));
    assert_eq!(presence, seen(Some(20), Some(5)));
    presence.merge(seen(Some(30), None));
    assert_eq!(presence, seen(Some(30), Some(5)));
}

#[test]
fn presence_comes_from_register_events_and_reports() {
    let mut client = Client::registered(|reg| {
        reg["presences"] = json!({"8": {"active_timestamp": 100, "idle_timestamp": 120}});
    });
    assert_eq!(client.acct().presence[&ALICE], seen(Some(100), Some(120)));

    // The event of current servers.
    client.event(json!({
        "type": "presence", "presences": {"8": {"active_timestamp": 130, "idle_timestamp": 110}}
    }));
    assert_eq!(client.acct().presence[&ALICE], seen(Some(130), Some(120)));

    // The event of servers before feature level 419.
    client.event(json!({
        "type": "presence", "user_id": 7, "server_timestamp": NOW as f64 + 10.5,
        "presence": {"website": {"client": "website", "status": "active", "timestamp": 140}}
    }));
    assert_eq!(client.acct().presence[&BOT].active_timestamp, Some(140));
    assert_eq!(
        client.acct().server_clock_offset_secs,
        Some(NOW + 10 - UPTIME)
    );

    client.run(ModelInput::PresenceUpdated {
        account: id(),
        presences: BTreeMap::from([(ALICE, seen(Some(150), Some(90)))]),
        server_timestamp: Some(NOW as f64 - 6.5),
    });
    assert_eq!(client.acct().presence[&ALICE], seen(Some(150), Some(120)));
    assert_eq!(
        client.acct().server_clock_offset_secs,
        Some(NOW - 7 - UPTIME)
    );
}

#[test]
fn a_new_queue_forgets_presence_unless_it_takes_over_from_the_old_one() {
    let mut client = Client::new();
    client.see(ALICE, Some(NOW), None);
    client.register(true, |_| {});
    assert_eq!(client.status(ALICE), PresenceStatus::Online);
    client.register(false, |_| {});
    assert!(client.acct().presence.is_empty());
}

// Avatars

#[test]
fn avatars_resolve_against_the_organization() {
    let mut client = Client::registered(|reg| {
        reg["realm_users"][0]["avatar_url"] = json!("/user_avatars/2/alice.png?x=1");
        reg["realm_users"][1]["avatar_url"] = json!("https://avatars.zune.test/bob.png");
        reg["cross_realm_bots"] = json!([]);
    });
    let alice_url = "https://chat.zune.test/user_avatars/2/alice.png?x=1";
    let acct = client.acct();
    assert_eq!(
        acct.resolve_user_avatar_url(ALICE).as_deref(),
        Some(alice_url)
    );
    assert_eq!(acct.resolve_user_avatar_url(UserId(404)), None);
    let both = [alice_url, "https://avatars.zune.test/bob.png"].map(str::to_owned);
    assert_eq!(acct.allowed_avatar_urls(), BTreeSet::from(both));

    // Gravatar users have none, and a plain `http` URL is refused.
    for refused in [json!(null), json!("http://avatars.zune.test/a.png")] {
        client.event(json!({
            "type": "realm_user", "op": "update",
            "person": {"user_id": 8, "avatar_url": refused}
        }));
        assert_eq!(client.acct().resolve_user_avatar_url(ALICE), None);
        assert!(!client.acct().allowed_avatar_urls().contains(alice_url));
    }

    let fx = client.event(json!({
        "type": "realm_user", "op": "update",
        "person": {"user_id": 8, "avatar_url": "/user_avatars/2/new.png"}
    }));
    assert!(fx.is_empty(), "the cache holds no avatars: {fx:?}");
    assert_eq!(
        client.acct().resolve_user_avatar_url(ALICE).as_deref(),
        Some("https://chat.zune.test/user_avatars/2/new.png")
    );
    // A rename leaves the avatar alone.
    client.event(json!({
        "type": "realm_user", "op": "update", "person": {"user_id": 8, "full_name": "Alicia"}
    }));
    assert!(client.acct().resolve_user_avatar_url(ALICE).is_some());
}

// Previews

#[test]
fn a_snippet_is_one_line_of_at_most_160_characters() {
    assert_eq!(dm_preview_snippet(" a\n\n b\tc  "), "a b c");
    assert_eq!(dm_preview_snippet("\n "), "");
    let exact = "é".repeat(160);
    assert_eq!(dm_preview_snippet(&exact), exact);
    assert_eq!(
        dm_preview_snippet(&format!("{exact}é")),
        format!("{exact}…")
    );
}

#[test]
fn a_preview_debug_hides_its_text_and_sender() {
    let preview = DmPreview {
        sender_name: "Secret Sender".to_owned(),
        ..cached(3, "swordfish")
    };
    let text = format!("{preview:?}");
    assert!(!text.contains("swordfish"), "{text}");
    assert!(!text.contains("Secret"), "{text}");
    assert!(text.contains("MessageId(3)"), "{text}");
}

#[test]
fn a_new_queue_asks_for_recent_dms_unless_the_previews_are_current() {
    let mut client = Client::new();
    // No text is known of 27 and 14, the newest messages of the two Conversations.
    assert!(asks_for_dms(&client.register(true, |_| {})));
    client.recent_dms(Vec::new());
    assert!(asks_for_dms(&client.register(true, |_| {})));
    client.recent_dms(Vec::new());

    client
        .acct_mut()
        .apply_cached_dm_previews(vec![(alice(), cached(27, "hi")), (bot(), cached(14, "ho"))]);
    assert!(!asks_for_dms(&client.register(true, |_| {})));
    assert_eq!(client.preview(&alice()), Some((27, "hi")));

    // A newer message arrived on no queue.
    let fx = client.register(true, |reg| {
        reg["recent_private_conversations"] = json!([
            {"user_ids": [8], "max_message_id": 40}, {"user_ids": [7], "max_message_id": 14}
        ]);
    });
    assert!(asks_for_dms(&fx));

    let fx = client.register(false, |_| {});
    let query = fx.iter().find_map(|e| match e {
        Effect::Request {
            request: AccountRequest::FetchRecentDms { query },
            ..
        } => Some(query),
        _ => None,
    });
    let query = query.expect("a queue that missed events asks again");
    assert_eq!(query.anchor, Anchor::Newest);
    assert_eq!((query.num_before, query.num_after), (100, 0));
    assert_eq!(
        serde_json::to_value(&query.narrow).expect("narrow"),
        serde_json::to_value([NarrowTerm::is("dm")]).expect("narrow")
    );
}

#[test]
fn deferred_previews_are_read_once_and_yield_to_what_is_known() {
    let mut client = Client::new();
    client.acct_mut().defer_dm_previews();
    client.receive(50, "live");
    let take = |client: &mut Client, wanted: &[&ConversationKey]| {
        client.acct_mut().take_deferred_dm_previews(wanted)
    };
    let stranger = ConversationKey::direct_message([UserId(10), UserId(99)]);
    assert_eq!(
        take(&mut client, &[&stranger, &alice()]),
        [],
        "Alice's is known"
    );
    assert_eq!(take(&mut client, &[&bot()]), [(bot(), MessageId(14))]);
    assert_eq!(take(&mut client, &[&bot()]), [], "asked for already");

    let order = |client: &Client| -> Vec<ConversationKey> {
        let dms = client.acct().dm_conversations.iter();
        dms.map(|d| d.key.clone()).collect()
    };
    let before = order(&client);
    client.acct_mut().fill_dm_previews(vec![
        (alice(), cached(27, "stale")),
        (bot(), cached(14, "ho")),
        (stranger, cached(60, "gone")),
    ]);
    assert_eq!(client.preview(&alice()), Some((50, "live")));
    assert_eq!(client.preview(&bot()), Some((14, "ho")));
    assert_eq!(order(&client), before);
}

#[test]
fn deferred_previews_that_could_not_be_read_are_returned_again() {
    let mut client = Client::new();
    client.acct_mut().defer_dm_previews();
    let wanted = [&alice(), &bot()];
    let taken = client.acct_mut().take_deferred_dm_previews(&wanted);
    assert_eq!(taken.len(), 2);
    assert_eq!(client.acct_mut().take_deferred_dm_previews(&wanted), []);

    client
        .acct_mut()
        .put_back_deferred_dm_previews(taken.clone());
    assert_eq!(client.acct_mut().take_deferred_dm_previews(&wanted), taken);
}

/// The previews that no view needed yet are no reason to ask the server again.
#[test]
fn a_planned_replacement_ignores_deferred_previews() {
    let mut client = Client::new();
    client.recent_dms(vec![dm(27, "newest")]);
    client.acct_mut().defer_dm_previews();
    assert!(!asks_for_dms(&client.register(true, |_| {})));
    // The cache had none.
    client.acct_mut().take_deferred_dm_previews(&[&bot()]);
    assert!(asks_for_dms(&client.register(true, |_| {})));
}

/// A client whose previews are all current, so that a planned replacement needs no fetch.
fn with_current_previews() -> Client {
    let mut client = Client::new();
    client.recent_dms(vec![dm(27, "newest")]);
    client
        .acct_mut()
        .apply_cached_dm_previews(vec![(bot(), cached(14, "ho"))]);
    assert!(!client.acct().recent_dms_stale);
    client
}

#[test]
fn recent_dms_that_failed_are_asked_for_again() {
    let mut client = with_current_previews();
    let retry = || ModelInput::Ui(UiAction::RetryFailedFetches);
    assert!(!asks_for_dms(&client.run(retry())));

    assert!(asks_for_dms(&client.register(false, |_| {})));
    assert!(client.acct().recent_dms_stale);
    assert!(!asks_for_dms(&client.run(retry())), "still on their way");
    assert!(!asks_for_dms(&client.recent_dms_failed()));
    assert!(client.acct().recent_dms_stale);

    // By the user, once per failure.
    assert!(asks_for_dms(&client.run(retry())));
    assert!(!asks_for_dms(&client.run(retry())));
    client.recent_dms_failed();

    // By a reconnect of the same queue.
    client.connection(ConnectionState::Backoff {
        attempt: 1,
        retry_in_ms: 1,
    });
    assert!(!asks_for_dms(&client.run(retry())), "not while offline");
    assert!(asks_for_dms(&client.connection(ConnectionState::Connected)));
    client.recent_dms_failed();

    // By a queue that takes over, though every preview has the newest message.
    assert!(asks_for_dms(&client.register(true, |_| {})));
    client.recent_dms(vec![dm(27, "edited")]);
    assert_eq!(client.preview(&alice()), Some((27, "edited")));
    assert!(!client.acct().recent_dms_stale);
    assert!(!asks_for_dms(&client.register(true, |_| {})));
    assert!(!asks_for_dms(&client.run(retry())));
}

#[test]
fn recent_dms_dropped_by_a_planned_replacement_are_asked_for_again() {
    let mut client = with_current_previews();
    assert!(asks_for_dms(&client.register(false, |_| {})));
    // The supervisor drops its fetches with the old queue, so no answer comes.
    assert!(asks_for_dms(&client.register(true, |_| {})));
    assert!(asks_for_dms(&client.register(true, |_| {})));
    client.recent_dms(vec![dm(27, "edited while away")]);
    assert_eq!(client.preview(&alice()), Some((27, "edited while away")));
    assert!(!asks_for_dms(&client.register(true, |_| {})));
}

#[test]
fn an_older_page_never_fills_a_preview() {
    let mut client = Client::new();
    let first = client.scroll_back();
    client.delete(1049);
    assert_eq!(client.preview(&alice()), None);
    client.history(vec![dm(first - 1, "ancient")], Some(first), false);
    assert_eq!(client.preview(&alice()), None);
    // Nor does an older page that says it is the newest.
    client.history(vec![dm(first - 2, "ancient")], Some(first - 1), true);
    assert_eq!(client.preview(&alice()), None);
}

#[test]
fn a_deletion_during_a_resync_does_not_fall_back_to_the_old_window() {
    let mut client = Client::new();
    client.scroll_back();
    client.register(false, |reg| {
        reg["recent_private_conversations"] = json!([{"user_ids": [8], "max_message_id": 1049}]);
    });
    assert!(!client.acct().detached_from_live);
    assert!(client.acct().messages.is_awaiting_resync());
    assert_eq!(client.preview(&alice()), Some((1049, "m1049")));
    client.delete(1049);
    assert_eq!(client.preview(&alice()), None);
    client.history(vec![dm(1047, "m1047"), dm(1048, "m1048")], None, true);
    assert_eq!(client.preview(&alice()), Some((1048, "m1048")));
}

#[test]
fn recent_dms_fill_the_previews_and_the_cache() {
    let mut client = Client::new();
    let mut topic = dm_json(90, "in a Topic");
    topic["type"] = json!("stream");
    topic["stream_id"] = json!(3);
    topic["subject"] = json!("release");
    topic["display_recipient"] = json!("general");
    let topic = serde_json::from_value(topic).expect("message");
    let fx = client.recent_dms(vec![dm(26, "older"), dm(27, "newest"), topic]);
    assert_eq!(client.preview(&alice()), Some((27, "newest")));
    assert_eq!(client.preview(&bot()), None);
    let [
        Effect::PersistMessages { messages, .. },
        Effect::PersistSidebarChange {
            change: zmodel::SidebarChange::RequestSnapshot,
            ..
        },
    ] = &fx[..]
    else {
        panic!("{fx:?}");
    };
    let ids: Vec<_> = messages.iter().map(|m| m.id).collect();
    assert_eq!(ids, [26, 27]);
    assert!(client.recent_dms(Vec::new()).is_empty());
    assert_eq!(client.preview(&alice()), Some((27, "newest")));
}

#[test]
fn events_that_overtake_the_recent_dms_win() {
    let mut client = Client::new();
    client.receive(41, "live");
    client.event(json!({
        "type": "update_message", "message_id": 27, "message_ids": [27],
        "rendered_content": "<p>edited</p>", "edit_timestamp": 5
    }));
    client.delete(41);
    client.recent_dms(vec![dm(27, "before the edit"), dm(41, "live")]);
    assert_eq!(client.preview(&alice()), Some((27, "edited")));
}

#[test]
fn an_older_message_never_replaces_a_newer_preview() {
    let mut client = Client::new();
    client.receive(50, "live");
    client
        .acct_mut()
        .apply_cached_dm_previews(vec![(alice(), cached(27, "stale"))]);
    assert_eq!(client.preview(&alice()), Some((50, "live")));
    // Nor does a Channel Topic get one.
    let topic = ConversationKey::channel_topic(ChannelId(3), "release");
    let before = client.acct().dm_conversations.clone();
    client.acct_mut().apply_dm_preview(&topic, cached(60, "x"));
    assert_eq!(client.acct().dm_conversations, before);
}

#[test]
fn messages_edits_and_renames_update_the_preview() {
    let mut client = Client::new();
    client.receive(50, "first");
    client.receive(51, "second");
    assert_eq!(client.preview(&alice()), Some((51, "second")));
    let edit = |id: u64, html: &str| {
        json!({
            "type": "update_message", "message_id": id, "message_ids": [id],
            "rendered_content": html, "edit_timestamp": 5
        })
    };
    client.event(edit(50, "<p>not shown</p>"));
    assert_eq!(client.preview(&alice()), Some((51, "second")));
    client.event(edit(51, "<p>second,\nedited</p>"));
    assert_eq!(client.preview(&alice()), Some((51, "second, edited")));

    client.event(json!({
        "type": "realm_user", "op": "update", "person": {"user_id": 8, "full_name": "Alicia"}
    }));
    let dms = &client.acct().dm_conversations;
    let dm = dms.iter().find(|d| d.key == alice()).expect("listed");
    assert_eq!(dm.preview.as_ref().expect("shown").sender_name, "Alicia");
}

#[test]
fn deleting_the_shown_message_falls_back_to_the_open_conversation() {
    let mut client = Client::new();
    client.open(&alice());
    client.history(vec![dm(26, "older"), dm(27, "newest")], None, true);
    assert_eq!(client.preview(&alice()), Some((27, "newest")));
    client.delete(27);
    assert_eq!(client.preview(&alice()), Some((26, "older")));

    // Elsewhere, no other message is known.
    let topic = ConversationKey::channel_topic(ChannelId(3), "release");
    client.open(&topic);
    client.delete(26);
    assert_eq!(client.preview(&alice()), None);
}

#[test]
fn the_newest_page_corrects_a_preview_and_an_older_one_does_not() {
    let mut client = Client::new();
    // Deleted while this client was away.
    client
        .acct_mut()
        .apply_cached_dm_previews(vec![(alice(), cached(30, "deleted since"))]);
    client.open(&alice());
    client.history(vec![dm(20, "old")], Some(27), false);
    assert_eq!(client.preview(&alice()), Some((30, "deleted since")));
    client.history(vec![dm(27, "newest")], None, true);
    assert_eq!(client.preview(&alice()), Some((27, "newest")));
}

#[test]
fn a_new_queue_keeps_previews_but_not_those_of_deleted_messages() {
    let mut client = Client::new();
    let recent = |max: u64| {
        move |reg: &mut Value| {
            reg["unread_msgs"]["pms"] = json!([]);
            reg["recent_private_conversations"] = json!([{"user_ids": [8], "max_message_id": max}]);
        }
    };
    client.receive(50, "live");
    client.register(false, recent(50));
    assert_eq!(client.preview(&alice()), Some((50, "live")));
    client.register(false, recent(60));
    assert_eq!(client.preview(&alice()), Some((50, "live")));
    client.register(false, recent(49));
    assert_eq!(client.preview(&alice()), None);
}

// Views

#[test]
fn a_direct_message_opens_in_the_inbox_and_a_topic_on_its_own() {
    let mut client = Client::new();
    let topic = ConversationKey::channel_topic(ChannelId(3), "release");
    let inbox = ActiveView::Inbox {
        selected: Some(alice()),
    };
    assert_eq!(ActiveView::for_conversation(alice()), inbox);
    assert_eq!(
        ActiveView::for_conversation(topic.clone()),
        ActiveView::Conversation(topic.clone())
    );
    assert_eq!(inbox.conversation(), Some(&alice()));
    assert_eq!(ActiveView::Unread.conversation(), None);

    for open in [
        UiAction::OpenConversation(alice()),
        UiAction::OpenView(inbox.clone()),
        UiAction::OpenView(ActiveView::Conversation(alice())),
    ] {
        client.open(&topic);
        assert_eq!(client.acct().active_conversation, Some(topic.clone()));
        let fx = client.run(ModelInput::Ui(open));
        assert_eq!(client.acct().active_view, Some(inbox.clone()));
        assert_eq!(client.acct().active_conversation, Some(alice()));
        let fetches = |e: &Effect| {
            matches!(
                e,
                Effect::Request {
                    request: AccountRequest::FetchHistory { .. },
                    ..
                }
            )
        };
        assert!(fx.iter().any(fetches), "{fx:?}");
    }

    // Closing the Conversation leaves the list, with nothing open.
    let empty = ActiveView::Inbox { selected: None };
    client.run(ModelInput::Ui(UiAction::OpenView(empty.clone())));
    assert_eq!(client.acct().active_view, Some(empty));
    assert_eq!(client.acct().active_conversation, None);
}

#[test]
fn the_inbox_debug_names_the_people_by_id_only() {
    let view = ActiveView::for_conversation(ConversationKey::direct_message([UserId(8)]));
    assert_eq!(
        format!("{view:?}"),
        "Inbox { selected: Some(DirectMessage([UserId(8)])) }"
    );
    assert_eq!(
        format!("{:?}", ActiveView::Inbox { selected: None }),
        "Inbox { selected: None }"
    );
}

#[test]
fn leaving_a_search_shows_the_unread_conversations() {
    let mut client = Client::new();
    client.run(ModelInput::Ui(UiAction::OpenView(ActiveView::Search {
        query: "lunch".to_owned(),
    })));
    client.run(ModelInput::Ui(UiAction::ClearSearch));
    assert_eq!(client.acct().active_view, Some(ActiveView::Unread));
}

#[test]
fn only_direct_messages_count_as_unread_dms() {
    let mut client = Client::new();
    assert_eq!(client.acct().unread.dm_total_unread_count(), 3);
    client.receive(50, "hi");
    assert_eq!(client.acct().unread.dm_total_unread_count(), 4);
    assert!(client.acct().unread.total_unread_count() > 4);
}

// An empty Conversation

/// An open Conversation without messages is still loading until its newest page says that there is
/// nothing before it.
#[test]
fn a_new_direct_message_finds_its_oldest_message_only_when_its_page_arrives() {
    let mut client = Client::new();
    let new = ConversationKey::direct_message([ME, UserId(4_242)]);
    client.open(&new);
    let window = &client.acct().messages;
    assert_eq!(window.conversation.as_ref(), Some(&new));
    assert!(window.is_empty() && !window.found_oldest(), "loading");

    client.run(ModelInput::Response {
        account: id(),
        response: AccountResponse::HistoryLoaded {
            conversation: new.clone(),
            messages: Vec::new(),
            before_id: None,
            found_oldest: true,
            found_newest: true,
        },
    });
    let window = &client.acct().messages;
    assert_eq!(window.conversation.as_ref(), Some(&new));
    assert!(window.is_empty() && window.found_oldest(), "loaded");

    // The next Conversation starts out loading again.
    client.open(&alice());
    assert!(!client.acct().messages.found_oldest());
}

#[test]
fn register_drops_stale_preview_for_unread_only_dm_when_latest_message_was_deleted() {
    let mut client = Client::new();
    let dm = ConversationKey::direct_message([ME, UserId(42)]);
    client.acct_mut().apply_dm_preview(
        &dm,
        DmPreview {
            message_id: MessageId(200),
            sender_id: UserId(42),
            sender_name: "Someone".to_owned(),
            timestamp: NOW,
            preview_text: "deleted newest".to_owned(),
        },
    );
    client.register(false, |raw| {
        raw["recent_private_conversations"] = json!([]);
        raw["unread_msgs"]["pms"] = json!([
            {"other_user_id": 42, "unread_message_ids": [100]}
        ]);
        raw["unread_msgs"]["huddles"] = json!([]);
    });
    let entry = client.acct().dm_conversations.iter().find(|d| d.key == dm);
    let Some(entry) = entry else {
        panic!("unread-only DM missing after register");
    };
    assert_eq!(entry.max_message_id, MessageId(100));
    assert_eq!(entry.preview, None);
}

#[test]
fn presence_threshold_clamps_to_bounds_and_caps_server_timestamp() {
    let mut client = Client::new();
    for (raw_val, expected) in [(0, 30), (10, 30), (10_000, 3600)] {
        client.register(false, |raw| {
            raw["server_presence_offline_threshold_seconds"] = json!(raw_val);
        });
        assert_eq!(
            client.acct().presence_offline_threshold_secs,
            expected,
            "raw={raw_val}"
        );
    }
    let before = client.acct().server_clock_offset_secs;
    client.register(false, |raw| {
        raw["server_timestamp"] = json!(253_402_300_799.0);
    });
    assert_ne!(client.acct().server_clock_offset_secs, before);
    let at_cap = client.acct().server_clock_offset_secs;
    for bad in [json!(253_402_300_800.0), json!(f64::INFINITY)] {
        client.register(false, |raw| {
            raw["server_timestamp"] = bad;
        });
        assert_eq!(client.acct().server_clock_offset_secs, at_cap);
    }
}
