use rune::{Key, Runtime};
use rune_i18n::TimeZone;
use zmodel::{
    AppState, ChannelId, ConversationKey, DraftKey, MessageId, UiAction, UserId, VisibilityPolicy,
};

use crate::PiluzViewState;
use crate::daily_driver_tests::{click, has, sync, text_of, view_of};
use crate::demo_channels_app_state;
use crate::layout_tests::{assert_audit_clean, element, press, settle, sized, type_text, within};
use crate::message_menu::{encode_hash_component, reminder_times};

type Window = Runtime<PiluzViewState>;

const SIZE: (f32, f32) = (1024.0, 1600.0);
const NEWEST: MessageId = MessageId(107);
const BUTTON: &str = "message-menu-107";
const REMINDERS_SINCE: u32 = 381;
const FRIDAY_NOON_UTC: i64 = 1_798_200_000;
const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

fn app() -> AppState {
    let mut app = demo_channels_app_state();
    app.accounts[0].feature_level = REMINDERS_SINCE;
    app
}

fn window(app: &AppState) -> Window {
    let mut v = view_of(app);
    v.timestamp_tz = TimeZone::Utc;
    v.timestamp_now_secs = Some(FRIDAY_NOON_UTC);
    sized(v, SIZE)
}

fn open(app: &AppState) -> Window {
    let mut rt = window(app);
    click(&mut rt, BUTTON);
    assert!(has(&rt, "message-menu"));
    rt
}

fn focused(rt: &Window) -> String {
    let mut elements = rt.elements().into_iter();
    let focused = elements.find(|e| e.focused && !e.exiting);
    focused.map(|e| e.path).unwrap_or_default()
}

fn taken(rt: &mut Window) -> Vec<UiAction> {
    crate::intent::test_support::drain_ui_actions(&mut rt.state)
}

fn picked(app: &AppState, item: &str) -> Vec<UiAction> {
    let mut rt = open(app);
    taken(&mut rt);
    click(&mut rt, &format!("message-menu/{item}"));
    assert!(!has(&rt, "message-menu"), "{item} closes the menu");
    taken(&mut rt)
}

fn open_topic(app: &AppState) -> (ChannelId, String) {
    let messages = &app.accounts[0].messages;
    match messages.get(NEWEST).map(|m| m.conversation.clone()) {
        Some(ConversationKey::ChannelTopic { channel_id, topic }) => (channel_id, topic),
        other => panic!("the demo opens a Topic, not {other:?}"),
    }
}

#[test]
fn the_menu_opens_under_its_button_and_escape_returns_there() {
    let mut rt = open(&app());
    let menu = element(&rt, "message-menu").rect;
    assert!(within(menu, [0.0, 0.0, SIZE.0, SIZE.1]), "{menu:?}");
    assert!(focused(&rt).ends_with("message-menu/forward"));
    press(&mut rt, Key::Up);
    assert!(focused(&rt).ends_with("add-reaction"), "{}", focused(&rt));
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(!has(&rt, "message-menu"));
    assert!(focused(&rt).ends_with(BUTTON), "{}", focused(&rt));
}

#[test]
fn each_item_asks_for_its_own_change() {
    let app = app();
    let (channel_id, topic) = open_topic(&app);
    assert_eq!(
        picked(&app, "mark-unread"),
        [UiAction::MarkUnreadFrom(NEWEST)]
    );
    assert_eq!(picked(&app, "toggle-star"), [UiAction::ToggleStar(NEWEST)]);
    assert_eq!(
        picked(&app, "follow-topic"),
        [UiAction::SetTopicVisibility {
            channel_id,
            topic: topic.clone(),
            policy: VisibilityPolicy::Followed,
        }]
    );
    let mut followed = app.clone();
    let unread = &mut followed.accounts[0].unread;
    unread.set_topic_policy(channel_id, &topic, VisibilityPolicy::Followed);
    assert_eq!(
        picked(&followed, "follow-topic"),
        [UiAction::SetTopicVisibility {
            channel_id,
            topic,
            policy: VisibilityPolicy::None,
        }]
    );
}

#[test]
fn every_quick_reaction_sends_its_emoji() {
    for (key, name, code) in [
        ("react-check", "check", "2705"),
        ("react-raised-hands", "raised_hands", "1f64c"),
        ("react-tada", "tada", "1f389"),
        ("react-eyes", "eyes", "1f440"),
        ("react-thumbs-up", "thumbs_up", "1f44d"),
    ] {
        assert_eq!(
            picked(&app(), &format!("quick-reactions/{key}")),
            [UiAction::ToggleReaction {
                message_id: NEWEST,
                emoji_name: name.to_owned(),
                emoji_code: code.to_owned(),
                reaction_type: "unicode_emoji".to_owned(),
            }]
        );
    }
    let mut rt = open(&app());
    click(&mut rt, "message-menu/quick-reactions/add-reaction");
    assert!(has(&rt, "emoji-picker"));
}

#[test]
fn a_reminder_is_offered_only_where_the_server_has_them() {
    let mut old = app();
    old.accounts[0].feature_level = REMINDERS_SINCE - 1;
    assert!(!has(&open(&old), "message-menu/remind"));

    let mut rt = open(&app());
    click(&mut rt, "message-menu/remind");
    assert!(focused(&rt).ends_with("remind-1-hour"), "{}", focused(&rt));
    assert_audit_clean(&rt, "reminder times");
    taken(&mut rt);
    click(&mut rt, "message-menu/remind-3-hours");
    assert_eq!(
        taken(&mut rt),
        [UiAction::CreateReminder {
            message_id: NEWEST,
            deliver_at: FRIDAY_NOON_UTC + 3 * HOUR,
        }]
    );
}

#[test]
fn a_set_reminder_is_confirmed_until_dismissed() {
    let mut app = app();
    app.accounts[0].reminder_set_for = Some(FRIDAY_NOON_UTC + HOUR);
    let mut rt = window(&app);
    let shown = element(&rt, "reminder-set");
    assert_eq!(shown.role, "status");
    taken(&mut rt);
    click(&mut rt, "reminder-set/dismiss");
    assert_eq!(taken(&mut rt), [UiAction::DismissReminderNotice]);
}

#[test]
fn reminder_mornings_are_nine_on_the_readers_clock() {
    let at = |now: i64, offset: i32| -> Vec<(&str, i64)> {
        let tz = TimeZone::FixedOffset(offset);
        let times = reminder_times(now, tz).into_iter();
        times.map(|(key, time)| (key, time.at(now, tz))).collect()
    };
    let friday = FRIDAY_NOON_UTC.div_euclid(DAY) * DAY;
    assert_eq!(
        at(FRIDAY_NOON_UTC, 0)[2..],
        [
            ("remind-tomorrow", friday + DAY + 9 * HOUR),
            ("remind-monday", friday + 3 * DAY + 9 * HOUR),
        ]
    );
    let late_friday = friday + 23 * HOUR;
    let two_hours_ahead = 7_200;
    assert_eq!(
        at(late_friday, two_hours_ahead)[2],
        ("remind-tomorrow", friday + 2 * DAY + 7 * HOUR),
        "it is Saturday already there"
    );
    let sunday = friday + 2 * DAY;
    let keys: Vec<_> = at(sunday, 0).into_iter().map(|(key, _)| key).collect();
    assert_eq!(keys, ["remind-1-hour", "remind-3-hours", "remind-tomorrow"]);
    let monday = friday + 3 * DAY;
    assert_eq!(
        at(monday, 0)[3],
        ("remind-monday", monday + 7 * DAY + 9 * HOUR)
    );
}

#[test]
fn links_are_the_ones_zulip_writes() {
    assert_eq!(
        encode_hash_component("a b/c.d(é)"),
        "a.20b.2Fc.2Ed.28.C3.A9.29"
    );

    let app = app();
    let mut v = view_of(&app);
    v.realm_url = "https://chat.example.test/".to_owned();
    let Some(mut m) = v.own_message(NEWEST).cloned() else {
        panic!("the demo shows {NEWEST:?}");
    };
    m.conversation = ConversationKey::channel_topic(ChannelId(3), "Q3 plan?");
    let mut link = |name: &str| {
        for channel in v.all_channels.iter_mut().filter(|c| c.id == ChannelId(3)) {
            channel.name = name.to_owned();
        }
        v.message_link(&m)
    };
    assert_eq!(
        link("big news"),
        "https://chat.example.test/#narrow/channel/3-big-news/topic/Q3.20plan.3F/near/107"
    );
    assert_eq!(
        link("größe"),
        "https://chat.example.test/#narrow/channel/3/topic/Q3.20plan.3F/near/107"
    );
    for (users, shown) in [(&[9, 8][..], "dm/8,9-dm"), (&[9, 8, 10], "dm/8,9,10-group")] {
        m.conversation = ConversationKey::direct_message(users.iter().copied().map(UserId));
        assert_eq!(
            v.message_link(&m),
            format!("https://chat.example.test/#narrow/{shown}/near/107")
        );
    }
}

#[test]
fn copying_puts_the_link_or_the_text_on_the_clipboard() {
    let mut rt = window(&app());
    let board = rune::clipboard::memory();
    rt.use_clipboard(&board);
    let Some((link, text)) = rt
        .state
        .own_message(NEWEST)
        .map(|m| (rt.state.message_link(m), m.body.plain_text()))
    else {
        panic!("the demo shows {NEWEST:?}");
    };
    for (item, expected) in [("copy-link", link), ("copy-text", text)] {
        click(&mut rt, BUTTON);
        click(&mut rt, &format!("message-menu/{item}"));
        assert_eq!(board.text().map(|t| t.to_string()), Some(expected));
    }
}

#[test]
fn the_menu_goes_with_its_message() {
    let mut app = app();
    let mut rt = open(&app);
    app.accounts[0].messages.remove(NEWEST);
    sync(&mut rt, &app);
    assert_eq!(rt.state.message_menu(), None);
    assert!(!has(&rt, "message-menu"));
}

fn edits(actions: &[UiAction]) -> Vec<(&DraftKey, &str)> {
    let mut found = Vec::new();
    for action in actions {
        if let UiAction::EditDraft { key, text } = action {
            found.push((key, text.0.as_str()));
        }
    }
    found
}

#[test]
fn forwarding_quotes_into_the_chosen_draft_and_sends_nothing() {
    let mut app = app();
    let target = ConversationKey::channel_topic(ChannelId(9), "mockups");
    let key = DraftKey::Conversation(target.clone());
    let written = zmodel::DraftText("Look at this:".to_owned());
    app.accounts[0].drafts.insert(key.clone(), written);
    let mut rt = open(&app);
    click(&mut rt, "message-menu/forward");
    assert!(focused(&rt).ends_with("forward-search"));
    assert_audit_clean(&rt, "forward dialog");
    type_text(&mut rt, "mockups");
    settle(&mut rt);
    assert!(text_of(&rt, "forward-to-0/text").contains("mockups"));
    taken(&mut rt);
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(rt.state.forward().is_none());
    let actions = taken(&mut rt);
    let edits = edits(&actions);
    assert_eq!(edits.len(), 1, "{actions:?}");
    assert_eq!(edits[0].0, &key);
    let text = edits[0].1;
    assert!(
        text.starts_with("Look at this:\n@_**Cordelia Lear|"),
        "{text}"
    );
    assert!(
        text.contains("[said](") && text.contains("/near/107)"),
        "{text}"
    );
    assert!(
        actions.contains(&UiAction::OpenConversation(target)),
        "{actions:?}"
    );
    assert!(!actions.iter().any(|a| matches!(a, UiAction::SendDraft(_))));
}

#[test]
fn forwarding_into_the_open_conversation_shows_the_quote_at_once() {
    let app = app();
    let (_, topic) = open_topic(&app);
    let mut rt = open(&app);
    let before = rt.state.composer.body.text.clone();
    click(&mut rt, "message-menu/forward");
    type_text(&mut rt, &topic);
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    let after = &rt.state.composer.body.text;
    assert!(
        after.starts_with(&before) && after.contains("[said]("),
        "{after}"
    );
}

#[test]
fn the_forward_dialog_says_when_nothing_matches_and_escape_closes_it() {
    let mut rt = open(&app());
    click(&mut rt, "message-menu/forward");
    type_text(&mut rt, "zzqqxx");
    settle(&mut rt);
    assert!(has(&rt, "forward-list/text"));
    press(&mut rt, Key::Enter);
    assert!(rt.state.forward().is_some(), "there is nothing to pick");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(rt.state.forward().is_none());
}
