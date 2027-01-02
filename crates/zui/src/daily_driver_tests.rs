//! The sidebar's Channels, "Browse channels", Settings, the buttons at the foot of the rail, and
//! the Mute, Quote and Copy buttons.

use rune::{Key, KeyEvent, Mods, Runtime, TextEdit};
use zmodel::{
    AccountId, ActiveView, AppState, ChannelId, ConnectionState, ConversationKey, DraftKey,
    DraftText, MessageId, UiAction, VisibilityPolicy,
};

use crate::demo::DEMO_REALM;
use crate::i18n::{supported_locales, translated_and_english_locales};
use crate::layout_tests::{
    NARROW, SHORT, TILED, assert_apart, assert_audit_clean, element, press, resize, scroll_to_top,
    settle, show, sized, type_text, within,
};
use crate::settings::{LANGUAGES, SettingsSection};
use crate::tests::frames;
use crate::theme::dark;
use crate::{
    ChannelBrowserState, ChannelTopicFilterState, DmPickerState, PiluzViewState,
    SIDEBAR_TOPIC_PREVIEW, SettingsChange, UpdateFrequency, UpdateInstall, UpdateNotice,
    UrlSchemeAction, demo_channels_app_state,
};

type Window = Runtime<PiluzViewState>;

const GENERAL: ChannelId = ChannelId(3);
const DESIGN: ChannelId = ChannelId(9);
const RANDOM: ChannelId = ChannelId(21);
const LEADS: ChannelId = ChannelId(23);
const EVENTS: ChannelId = ChannelId(24);
const INTERNE: ChannelId = ChannelId(25);
/// Room for the whole sidebar.
pub(crate) const TALL: (f32, f32) = (1024.0, 1600.0);

pub(crate) fn view_of(app: &AppState) -> PiluzViewState {
    PiluzViewState::from_app_state(app)
}

pub(crate) fn topic(channel: ChannelId, name: &str) -> ConversationKey {
    ConversationKey::channel_topic(channel, name)
}

/// The names of the Topics drawn under Channel `id`, top first.
pub(crate) fn topics(rt: &Window, id: ChannelId) -> Vec<String> {
    let channel = format!("/channel-{}/topic-", id.0);
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.contains(&channel) && e.path.ends_with("/name"))
        .filter_map(|e| e.text)
        .collect()
}

/// The Channels drawn in the sidebar, top first.
pub(crate) fn channels(rt: &Window) -> Vec<u64> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.contains("/sidebar-lists/"))
        .filter_map(|e| e.key?.strip_prefix("channel-")?.parse().ok())
        .collect()
}

pub(crate) fn has(rt: &Window, suffix: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(suffix))
}

pub(crate) fn text_of(rt: &Window, suffix: &str) -> String {
    element(rt, suffix).text.unwrap_or_default()
}

pub(crate) fn click(rt: &mut Window, suffix: &str) {
    rt.click(suffix);
    settle(rt);
}

fn taken(rt: &mut Window) -> Vec<UiAction> {
    crate::intent::test_support::drain_ui_actions(&mut rt.state)
}

fn picked(rt: &Window, language: &str) -> bool {
    element(rt, language).fill == dark().accent.alpha(0.2)
}

fn copied(board: &rune::clipboard::MemoryClipboard) -> Option<String> {
    board.text().map(|text| text.to_string())
}

pub(crate) fn filter(rt: &mut Window, query: &str) {
    rt.state.sidebar_channel_filter = TextEdit::new(query);
    rt.state.sidebar_channel_filter_open = !query.is_empty();
    settle(rt);
}

pub(crate) fn sync(rt: &mut Window, app: &AppState) {
    let app = app.clone();
    rt.update(move |s, _| s.sync_from_app_state(&app));
    settle(rt);
}

/// Presses the button `key` of the message in `row`.
fn click_in_message(rt: &mut Window, row: &str, key: &str) {
    let (row, end) = (format!("/{row}/"), format!("/{key}"));
    let found = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.contains(&row) && e.path.ends_with(&end));
    let Some([x, y, w, h]) = found.map(|e| e.rect) else {
        panic!("{row} has no {key}");
    };
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 3);
}

pub(crate) fn in_locale(app: &AppState, locale: &str) -> PiluzViewState {
    let mut v = view_of(app);
    v.set_locale(locale);
    v.sync_from_app_state(app);
    v
}

#[test]
fn a_channel_lists_its_five_newest_topics_until_asked_for_all() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    let all: Vec<String> = rt.state.sidebar.channels[0]
        .topics
        .iter()
        .map(|t| t.name.clone())
        .collect();
    assert_eq!(all.len(), 10);
    assert_eq!(topics(&rt, GENERAL), all[..SIDEBAR_TOPIC_PREVIEW]);
    assert_eq!(text_of(&rt, "show-all-topics/text"), "Show all topics (10)");
    assert_eq!(element(&rt, "show-all-topics").rect[3], 24.0);
    assert!(!has(&rt, "channel-9/show-all-topics"), "two Topics");

    click(&mut rt, "show-all-topics");
    assert_eq!(topics(&rt, GENERAL), all);
    assert!(!has(&rt, "show-all-topics"));
    assert_eq!(text_of(&rt, "show-fewer-topics/text"), "Show fewer topics");
    let top = |rt: &Window, key: &str| element(rt, key).rect[1];
    assert!(
        top(&rt, "channel-3/topic-4") < top(&rt, "show-fewer-topics")
            && top(&rt, "show-fewer-topics") < top(&rt, "channel-3/topic-5"),
        "where \"Show all\" was"
    );
    sync(&mut rt, &app);
    assert_eq!(topics(&rt, GENERAL), all, "a poll keeps them");
    click(&mut rt, "show-fewer-topics");
    assert_eq!(topics(&rt, GENERAL), all[..5]);

    // The open Topic is listed wherever it is.
    app.accounts[0].set_active_view(Some(ActiveView::Conversation(topic(GENERAL, &all[8]))));
    sync(&mut rt, &app);
    let mut shown = all[..5].to_vec();
    shown.push(all[8].clone());
    assert_eq!(topics(&rt, GENERAL), shown);
    assert_eq!(element(&rt, "topic-8").fill, dark().raised);
    assert!(has(&rt, "show-all-topics"));

    // With only the open one left out there is nothing more to show or to hide.
    let six: Vec<_> = app.accounts[0].topics[&GENERAL][..5]
        .iter()
        .chain([&app.accounts[0].topics[&GENERAL][8]])
        .cloned()
        .collect();
    app.accounts[0].apply_topics(GENERAL, six);
    sync(&mut rt, &app);
    assert_eq!(topics(&rt, GENERAL), shown);
    assert!(!has(&rt, "show-all-topics") && !has(&rt, "show-fewer-topics"));
}

#[test]
fn the_filter_finds_channels_and_all_of_their_topics() {
    let mut app = demo_channels_app_state();
    if let Some(design) = app.accounts[0].channels.get_mut(&DESIGN) {
        design.name = "diseño".to_owned();
    }
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-3/header/toggle");
    assert!(topics(&rt, GENERAL).is_empty(), "collapsed");
    click(&mut rt, "toggle-channel-filter");
    click(&mut rt, "sidebar-channel-filter");
    type_text(&mut rt, "Onboarding");
    settle(&mut rt);
    assert_eq!(rt.state.sidebar_channel_filter.text, "Onboarding");
    assert_eq!(channels(&rt), [3]);
    assert_eq!(topics(&rt, GENERAL), ["onboarding notes"], "the ninth");
    assert!(!has(&rt, "show-all-topics"));
    click(&mut rt, "topic-8");
    assert_eq!(
        taken(&mut rt),
        [UiAction::OpenConversation(topic(
            GENERAL,
            "onboarding notes"
        ))]
    );

    filter(&mut rt, "DISENO");
    assert_eq!(channels(&rt), [9], "by name, without the accent");
    assert_eq!(topics(&rt, DESIGN).len(), 2, "with the Topics it had");
    filter(&mut rt, "#dis");
    assert_eq!(channels(&rt), [9]);

    // Muted Channels unfold for a match.
    filter(&mut rt, "");
    assert!(!has(&rt, "channel-21"));
    filter(&mut rt, "lunch sp");
    assert_eq!(channels(&rt), [21]);
    assert_eq!(topics(&rt, RANDOM), ["lunch spots"]);
    assert_eq!(element(&rt, "muted-channels-toggle").expanded, Some(true));

    filter(&mut rt, "nothing is called this");
    assert!(channels(&rt).is_empty());
    let empty = text_of(&rt, "channels-no-matches");
    assert_eq!(empty, "No channels or topics match.");
    assert!(!has(&rt, "channels-empty"));
    assert_audit_clean(&rt, "no matches");
    click(&mut rt, "sidebar-channel-filter-clear");
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert!(!rt.state.sidebar_channel_filter_open);
    assert!(!has(&rt, "sidebar-channel-filter-clear"));
    assert!(!has(&rt, "sidebar-channel-filter"), "the bar closes");
    assert!(topics(&rt, GENERAL).is_empty(), "collapsed as before");

    // It belongs to one Organization.
    filter(&mut rt, "lunch");
    app.active_account = Some(AccountId("labs".to_owned()));
    sync(&mut rt, &app);
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
}

/// Both a filter that finds many Topics and one that finds only the Channel's name.
#[test]
fn a_broad_filter_lists_five_topics_per_channel_until_asked_for_all() {
    let mut app = demo_channels_app_state();
    let acct = &mut app.accounts[0];
    let general = acct.channels[&GENERAL].clone();
    acct.channels.clear();
    acct.topics.clear();
    let ids: Vec<ChannelId> = (100..150).map(ChannelId).collect();
    for &id in &ids {
        let mut channel = general.clone();
        channel.id = id;
        channel.name = format!("team {}", id.0);
        channel.muted = false;
        acct.channels.insert(id, channel);
        // Newest first: every third one does not match, so that a match's place in the list of the
        // Channel's Topics is not its place among the matches.
        let topics = (0..75).map(|i| zmodel::TopicSummary {
            name: match i % 3 {
                0 => format!("other {i}"),
                _ => format!("plan {i}"),
            },
            max_message_id: MessageId(10_000 - i),
        });
        acct.apply_topics(id, topics.collect());
    }
    acct.set_active_view(Some(ActiveView::Conversation(topic(ids[1], "plan 40"))));
    let mut rt = sized(view_of(&app), TALL);
    let first = ["plan 1", "plan 2", "plan 4", "plan 5", "plan 7"];
    let rows = |rt: &Window| -> usize { ids.iter().map(|&id| topics(rt, id).len()).sum() };
    assert_eq!(rows(&rt), 5 * 50 + 1, "without a filter");

    click(&mut rt, "toggle-channel-filter");
    click(&mut rt, "sidebar-channel-filter");
    let start = std::time::Instant::now();
    type_text(&mut rt, "PLAN");
    let keys = start.elapsed();
    settle(&mut rt);
    assert_eq!(channels(&rt).len(), 50);
    assert_eq!(rows(&rt), 5 * 50 + 1);
    assert_eq!(topics(&rt, ids[0]), first);
    assert_eq!(
        topics(&rt, ids[1]),
        [first.as_slice(), &["plan 40"]].concat(),
        "with the open one"
    );
    let start = std::time::Instant::now();
    for _ in 0..4 {
        rt.update(|_, _| ());
        frames(&mut rt, 1);
    }
    let redraws = start.elapsed();
    println!("a key: {:?}, a redraw: {:?}", keys / 4, redraws / 4);
    // Far above what they take, so that a stall fails and a busy machine does not.
    assert!(keys.as_secs() < 15 && redraws.as_secs() < 15);

    // The Channel has 75 Topics, of which 50 match.
    let more = "channel-100/show-all-topics";
    assert_eq!(
        text_of(&rt, &format!("{more}/text")),
        "Show all topics (50)"
    );
    click(&mut rt, more);
    assert_eq!(topics(&rt, ids[0]).len(), 50);
    assert_eq!(rows(&rt), 5 * 50 + 1 + 45, "only that Channel's");
    click(&mut rt, "channel-100/show-fewer-topics");
    assert_eq!(topics(&rt, ids[0]), first);
    // A collapsed Channel lists what the filter finds, with the same limit.
    click(&mut rt, "channel-100/header/toggle");
    assert_eq!(topics(&rt, ids[0]), first);
    assert!(has(&rt, more));

    // The open Topic is listed only when it matches.
    filter(&mut rt, "plan 1");
    assert_eq!(topics(&rt, ids[1]).len(), 5);
    assert!(!topics(&rt, ids[1]).contains(&"plan 40".to_owned()));

    filter(&mut rt, "team 1");
    assert!(topics(&rt, ids[0]).is_empty(), "collapsed");
    assert_eq!(topics(&rt, ids[2]).len(), 5, "found by its name");
    assert_eq!(
        text_of(&rt, "channel-102/show-all-topics/text"),
        "Show all topics (50)"
    );
}

#[test]
fn escape_clears_the_channel_filter_and_then_leaves_it() {
    let mut rt = sized(view_of(&demo_channels_app_state()), SHORT);
    click(&mut rt, "toggle-channel-filter");
    click(&mut rt, "sidebar-channel-filter");
    type_text(&mut rt, "ran");
    // The dialogs go first.
    rt.state
        .open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState::new()));
    press(&mut rt, Key::Escape);
    assert!(rt.state.dm_picker().is_none());
    assert_eq!(rt.state.sidebar_channel_filter.text, "ran");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.sidebar_channel_filter.text, "");

    click(&mut rt, "sidebar-channel-filter");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(!rt.state.sidebar_channel_filter.focused);
    assert!(!has(&rt, "sidebar-channel-filter"));

    // From another field Escape is that field's; from nowhere the filter goes before the search.
    filter(&mut rt, "ran");
    rt.state.search = TextEdit::new("roadmap");
    click(&mut rt, "composer/body");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.sidebar_channel_filter.text, "ran");
    click(&mut rt, "conversation-header/heading");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert_eq!(rt.state.search.text, "roadmap");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.search.text, "");
}

#[test]
fn muted_channels_fold_at_the_end() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    assert_eq!(channels(&rt), [3, 9, 23]);
    let toggle = element(&rt, "muted-channels-toggle");
    assert_eq!(toggle.label.as_deref(), Some("Muted channels (2)"));
    assert_eq!((toggle.role, toggle.expanded), ("button", Some(false)));
    assert!(toggle.rect[1] > element(&rt, "channel-23").rect[1]);

    click(&mut rt, "muted-channels-toggle");
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21]);
    sync(&mut rt, &app);
    assert_eq!(channels(&rt).len(), 5, "a poll keeps them");
    click(&mut rt, "channel-actions-21");
    assert_eq!(
        text_of(&rt, "channel-menu/toggle-channel-mute/text"),
        "Unmute channel"
    );
    click(&mut rt, "channel-menu/toggle-channel-mute");
    click(&mut rt, "channel-actions-3");
    click(&mut rt, "channel-menu/toggle-channel-mute");
    let mute = |channel_id, muted| UiAction::SetChannelMuted { channel_id, muted };
    assert_eq!(taken(&mut rt), [mute(RANDOM, false), mute(GENERAL, true)]);
    click(&mut rt, "muted-channels-toggle");
    assert_eq!(channels(&rt), [3, 9, 23]);

    // A Conversation in one of them unfolds them all.
    app.accounts[0].set_active_view(Some(ActiveView::Conversation(topic(RANDOM, "pets"))));
    sync(&mut rt, &app);
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21]);

    for channel in app.accounts[0].channels.values_mut() {
        channel.muted = false;
    }
    sync(&mut rt, &app);
    assert!(!has(&rt, "muted-channels-toggle"));
}

#[test]
fn a_press_that_cannot_fold_the_muted_channels_changes_nothing() {
    let mut app = demo_channels_app_state();
    let demo = AccountId("demo".to_owned());
    let mut rt = sized(view_of(&app), TALL);
    let unfolded = |rt: &Window| rt.state.muted_channels_expanded.get(&demo).copied();
    let toggle = "muted-channels-toggle";
    click(&mut rt, toggle);
    assert_eq!(unfolded(&rt), Some(true));
    filter(&mut rt, "lunch");
    click(&mut rt, toggle);
    assert_eq!(unfolded(&rt), Some(true));
    filter(&mut rt, "");
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21], "as the user left them");

    let open = app.accounts[0].active_view.clone();
    let pets = topic(RANDOM, "pets");
    app.accounts[0].set_active_view(Some(ActiveView::Conversation(pets)));
    sync(&mut rt, &app);
    click(&mut rt, toggle);
    assert_eq!(unfolded(&rt), Some(true));
    app.accounts[0].set_active_view(open);
    sync(&mut rt, &app);
    assert_eq!(channels(&rt).len(), 5);
    click(&mut rt, toggle);
    assert_eq!(unfolded(&rt), Some(false));
    assert_eq!(channels(&rt), [3, 9, 23]);
}

#[test]
fn browse_channels_is_there_without_any_subscription() {
    let mut app = demo_channels_app_state();
    for channel in app.accounts[0].channels.values_mut() {
        channel.subscribed = false;
    }
    let mut rt = sized(view_of(&app), SHORT);
    assert!(has(&rt, "channels-empty"));
    assert!(!has(&rt, "sidebar-channel-filter"), "nothing to filter");
    assert!(!has(&rt, "toggle-channel-filter"), "nothing to filter");
    click(&mut rt, "browse-channels");
    type_text(&mut rt, "FRANCOIS");
    settle(&mut rt);
    let browser = rt.state.channel_browser();
    assert_eq!(browser.map(|b| b.search.text.as_str()), Some("FRANCOIS"));
    assert!(has(&rt, "browse-channel-25/line/actions/join"));
    assert!(!has(&rt, "browse-channel-3"));
    // Behind the dialog the search is another field.
    assert_eq!(rt.state.search.text, "");

    let rt = sized(PiluzViewState::default(), SHORT);
    assert!(!has(&rt, "browse-channels"), "no Organization");
}

#[test]
fn the_browser_lists_every_channel_that_is_not_archived() {
    let mut app = demo_channels_app_state();
    let acct = &mut app.accounts[0];
    acct.archived_channels.insert(EVENTS, false);
    let v = view_of(&app);
    let names: Vec<&str> = v.all_channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "build-logs",
            "design",
            "françois-interne",
            "general",
            "leads",
            "random",
            "support"
        ]
    );
    let of = |id| v.all_channels.iter().find(|c| c.id == id);
    assert!(of(LEADS).is_some_and(|c| c.invite_only && c.subscribed && !c.muted));
    assert!(of(RANDOM).is_some_and(|c| c.muted));
    assert!(of(INTERNE).is_some_and(|c| !c.subscribed && !c.description.is_empty()));
}

#[test]
fn joining_waits_for_the_subscription_event() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "browse-channels");
    let join = "browse-channel-24/line/actions/join";
    assert_eq!(element(&rt, join).label.as_deref(), Some("Join, #events"));
    click(&mut rt, join);
    assert_eq!(taken(&mut rt), [UiAction::SubscribeChannel(EVENTS)]);
    let joining = element(&rt, join);
    assert!(joining.disabled);
    assert_eq!(joining.label.as_deref(), Some("Joining..., #events"));
    rt.click(join);
    assert!(taken(&mut rt).is_empty(), "asked once");
    sync(&mut rt, &app);
    assert!(element(&rt, join).disabled, "no event yet");

    // The server refused.
    rt.update(|s, _| s.channel_join_failed(EVENTS));
    settle(&mut rt);
    assert!(!element(&rt, join).disabled);
    click(&mut rt, join);
    if let Some(events) = app.accounts[0].channels.get_mut(&EVENTS) {
        events.subscribed = true;
    }
    sync(&mut rt, &app);
    assert!(!has(&rt, join));
    assert!(has(&rt, "browse-channel-24/line/actions/leave"));
    assert!(rt.state.pending_join.is_empty());

    // Offline the model refuses at once, so there is nothing to wait for.
    app.accounts[0].connection = ConnectionState::Offline;
    sync(&mut rt, &app);
    click(&mut rt, "browse-channel-25/line/actions/join");
    assert!(!element(&rt, "browse-channel-25/line/actions/join").disabled);
}

#[test]
fn closing_browse_channels_does_not_forget_a_join() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    let join = "browse-channel-24/line/actions/join";
    let start = |rt: &mut Window| {
        rt.state.close_overlay();
        settle(rt);
        click(rt, "browse-channels");
        click(rt, join);
        assert_eq!(taken(rt), [UiAction::SubscribeChannel(EVENTS)]);
    };
    start(&mut rt);
    click(&mut rt, "channel-browser-close");
    assert!(rt.state.channel_browser().is_none());
    sync(&mut rt, &app);
    click(&mut rt, "browse-channels");
    let joining = element(&rt, join);
    assert_eq!(joining.label.as_deref(), Some("Joining..., #events"));
    assert!(joining.disabled);
    rt.click(join);
    assert!(taken(&mut rt).is_empty(), "asked once");

    // An error counts while the dialog is closed, too.
    click(&mut rt, "channel-browser-close");
    rt.update(|s, _| s.channel_join_failed(EVENTS));
    start(&mut rt);

    // Without the connection nobody knows what became of the request.
    let backoff = ConnectionState::Backoff {
        attempt: 1,
        retry_in_ms: 1_000,
    };
    for lost in [ConnectionState::Offline, backoff] {
        app.accounts[0].connection = lost;
        sync(&mut rt, &app);
        assert!(rt.state.pending_join.is_empty(), "{lost:?}");
        app.accounts[0].connection = ConnectionState::Connected;
        sync(&mut rt, &app);
        assert!(!element(&rt, join).disabled, "{lost:?}");
        start(&mut rt);
    }

    // The other Organization's Channel 24 is another one.
    let demo = app.active_account.replace(AccountId("labs".to_owned()));
    sync(&mut rt, &app);
    assert!(rt.state.pending_join.is_empty());
    app.active_account = demo;
    sync(&mut rt, &app);
    start(&mut rt);

    click(&mut rt, "channel-browser-close");
    if let Some(events) = app.accounts[0].channels.get_mut(&EVENTS) {
        events.subscribed = true;
    }
    sync(&mut rt, &app);
    assert!(rt.state.pending_join.is_empty());
    click(&mut rt, "browse-channels");
    assert!(has(&rt, "browse-channel-24/line/actions/leave"));
}

#[test]
fn a_new_search_takes_back_the_question_about_leaving() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    let asked = |rt: &Window| {
        let browser = rt.state.channel_browser();
        browser.map(|browser| browser.confirm_leave)
    };
    click(&mut rt, "browse-channels");
    click(&mut rt, "browse-channel-23/line/actions/leave");
    assert_eq!(asked(&rt), Some(Some(LEADS)));
    click(&mut rt, "channel-browser-search");
    assert_eq!(asked(&rt), Some(Some(LEADS)), "nothing typed");
    type_text(&mut rt, "events");
    settle(&mut rt);
    assert!(!has(&rt, "browse-channel-23"));
    assert_eq!(asked(&rt), Some(None));
    // One Escape closes the dialog.
    press(&mut rt, Key::Escape);
    assert_eq!(asked(&rt), None);
    assert!(taken(&mut rt).is_empty());
}

#[test]
fn leaving_a_private_channel_asks_first() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "browse-channels");
    click(&mut rt, "browse-channel-9/line/actions/leave");
    assert_eq!(taken(&mut rt), [UiAction::UnsubscribeChannel(DESIGN)]);

    let leave = "browse-channel-23/line/actions/leave";
    let asked = |rt: &Window| {
        rt.state
            .channel_browser()
            .as_ref()
            .map(|browser| browser.confirm_leave)
    };
    click(&mut rt, leave);
    assert!(taken(&mut rt).is_empty());
    assert_eq!(asked(&rt), Some(Some(LEADS)));
    assert_eq!(
        text_of(&rt, "confirm-leave/question"),
        "Leave private channel #leads?"
    );
    assert!(element(&rt, "cancel-leave").focused);
    assert_audit_clean(&rt, "confirm");
    // Escape takes back the question, then closes the dialog.
    press(&mut rt, Key::Escape);
    assert_eq!(asked(&rt), Some(None));
    settle(&mut rt);
    assert!(element(&rt, leave).focused);
    press(&mut rt, Key::Escape);
    assert_eq!(asked(&rt), None);
    assert!(taken(&mut rt).is_empty());

    click(&mut rt, "browse-channels");
    click(&mut rt, leave);
    click(&mut rt, "confirm-leave/buttons/cancel-leave");
    assert_eq!(asked(&rt), Some(None));
    click(&mut rt, leave);
    click(&mut rt, "confirm-leave/buttons/confirm");
    assert_eq!(taken(&mut rt), [UiAction::UnsubscribeChannel(LEADS)]);
    assert_eq!(asked(&rt), Some(None));
}

#[test]
fn a_joined_channel_in_the_browser_shows_itself_in_the_sidebar() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "channel-3/header/toggle");
    filter(&mut rt, "design");
    click(&mut rt, "browse-channels");
    click(&mut rt, "browse-channel-21/line/actions/toggle-mute");
    assert_eq!(
        taken(&mut rt),
        [UiAction::SetChannelMuted {
            channel_id: RANDOM,
            muted: false
        }]
    );
    assert_eq!(
        element(&rt, "browse-channel-24/line/about/open").role,
        "group"
    );
    click(&mut rt, "browse-channel-21/line/about/open");
    assert!(rt.state.channel_browser().is_none());
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert_eq!(topics(&rt, RANDOM), ["lunch spots", "pets"], "unfolded");
    assert_eq!(
        taken(&mut rt),
        [UiAction::OpenConversation(topic(RANDOM, "lunch spots"))]
    );
    click(&mut rt, "browse-channels");
    click(&mut rt, "browse-channel-3/line/about/open");
    assert_eq!(topics(&rt, GENERAL).len(), 5, "expanded");
}

#[test]
fn the_header_mutes_the_open_topic_like_the_shortcut() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), SHORT);
    let by_key = |rt: &mut Window| {
        rt.key(KeyEvent {
            key: Key::Text("M".to_owned()),
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        frames(rt, 1);
        taken(rt)
    };
    let policy = |policy| {
        vec![UiAction::SetTopicVisibility {
            channel_id: GENERAL,
            topic: "M1 demo".to_owned(),
            policy,
        }]
    };
    let button = "conversation-header/toggle-topic-mute";
    let drawn = |rt: &Window| {
        let e = element(rt, button);
        assert_eq!(e.rect[2..], [32.0, 24.0]);
        (e.label.unwrap_or_default(), e.help.unwrap_or_default())
    };
    let named = |label: &str, help: &str| (label.to_owned(), help.to_owned());
    assert_eq!(drawn(&rt), named("Mute, #general › M1 demo", "Mute"));
    assert_eq!(element(&rt, button).border_color, None);
    rt.click(button);
    assert_eq!(taken(&mut rt), policy(VisibilityPolicy::Muted));
    assert_eq!(by_key(&mut rt), policy(VisibilityPolicy::Muted));

    let acct = &mut app.accounts[0];
    acct.unread
        .set_topic_policy(GENERAL, "M1 demo", VisibilityPolicy::Muted);
    sync(&mut rt, &app);
    assert_eq!(drawn(&rt), named("Unmute, #general › M1 demo", "Unmute"));
    assert_eq!(element(&rt, button).fill, dark().danger.alpha(0.2));
    rt.click(button);
    assert_eq!(taken(&mut rt), policy(VisibilityPolicy::None));

    // In a muted Channel only `Unmuted` brings a Topic back.
    let acct = &mut app.accounts[0];
    acct.unread
        .set_topic_policy(GENERAL, "M1 demo", VisibilityPolicy::None);
    if let Some(general) = acct.channels.get_mut(&GENERAL) {
        general.muted = true;
    }
    acct.unread.set_channel_muted(GENERAL, true);
    sync(&mut rt, &app);
    rt.click(button);
    assert_eq!(taken(&mut rt), policy(VisibilityPolicy::Unmuted));
    assert_eq!(by_key(&mut rt), policy(VisibilityPolicy::Unmuted));

    app.accounts[0].set_active_view(Some(ActiveView::CombinedFeed));
    sync(&mut rt, &app);
    assert!(!has(&rt, "toggle-topic-mute"));
}

#[test]
fn the_mute_button_leaves_mark_read_whole_in_every_locale() {
    let mut app = demo_channels_app_state();
    app.accounts[0]
        .unread
        .add_channel_message(MessageId(107), GENERAL, "M1 demo");
    for size in [SHORT, TILED] {
        let mut rt = sized(view_of(&app), size);
        for locale in supported_locales() {
            let base = in_locale(&app, locale);
            for muted in [false, true] {
                let what = format!("{size:?} {locale} {muted}");
                let mut v = base.clone();
                v.conversation.topic_muted = muted;
                show(&mut rt, v);
                let button = element(&rt, "toggle-topic-mute");
                assert_eq!(button.rect[2..], [32.0, 24.0], "{what}");
                let header = element(&rt, "/conversation-header").rect;
                for part in [&button, &element(&rt, "toggle-topic-mute/icon")] {
                    assert!(within(part.rect, header), "{what}: {part:?}");
                }
                // The narrower window has never had room for every label.
                if size == SHORT {
                    let mark = element(&rt, "/mark-read/text");
                    assert!(!mark.text_cut, "{what}: {:?}", mark.rect);
                }
                assert_audit_clean(&rt, &what);
            }
        }
    }
}

#[test]
fn a_quote_goes_to_the_end_of_the_draft() {
    let mut app = demo_channels_app_state();
    let open = topic(GENERAL, "M1 demo");
    let mut code = app.accounts[0].messages.iter().last().cloned();
    if let Some(m) = &mut code {
        m.id = MessageId(108);
        m.body = std::sync::Arc::new(zrender::parse_zulip_html(
            "<p>Write it as</p><pre><code>```quote\nx\n```\n</code></pre>",
            DEMO_REALM,
        ));
        app.accounts[0].messages.upsert(m.clone());
    }
    let mut rt = sized(view_of(&app), TALL);
    let plain = |rt: &Window, id| {
        let mut rows = rt.state.conversation.messages.iter();
        let row = rows.find(|m| m.id == MessageId(id));
        row.map(|m| m.body.plain_text()).unwrap_or_default()
    };
    let first = format!(
        "@_**Cordelia Lear|9** said:\n```quote\n{}\n```\n",
        plain(&rt, 107)
    );
    click_in_message(&mut rt, "m107", "quote");
    assert_eq!(rt.state.composer.body.text, first);
    let edit = |text: &str| UiAction::EditDraft {
        key: DraftKey::Conversation(open.clone()),
        text: DraftText(text.to_owned()),
    };
    assert_eq!(taken(&mut rt), [edit(&first)], "saved at once");
    assert!(rt.state.composer.body.focused);
    // The next key is text after the quote, and not a shortcut.
    type_text(&mut rt, "j");
    let mut text = format!("{first}j");
    assert_eq!(rt.state.composer.body.text, text);
    let _ = taken(&mut rt);

    assert_eq!(plain(&rt, 108), "Write it as\n```quote\nx\n```");
    click_in_message(&mut rt, "m108", "quote");
    // The spaces keep Zulip from taking the lines of the code for the ends of a block.
    text.push_str(
        "\n@_**Cordelia Lear|9** said:\n````quote\nWrite it as\n ```quote\nx\n ```\n````\n",
    );
    assert_eq!(rt.state.composer.body.text, text);
    assert_eq!(taken(&mut rt), [edit(&text)]);
}

/// What the Draft holds after a press on Quote on a message with `html` for its body, without the
/// line that says who wrote it.
fn quote_of(html: &str) -> String {
    let mut app = demo_channels_app_state();
    let Some(mut m) = app.accounts[0].messages.iter().last().cloned() else {
        panic!("no messages");
    };
    m.id = MessageId(108);
    m.body = std::sync::Arc::new(zrender::parse_zulip_html(html, DEMO_REALM));
    app.accounts[0].messages.upsert(m);
    let mut rt = sized(view_of(&app), TALL);
    assert!(rt.state.open_spoilers.is_empty(), "collapsed");
    click_in_message(&mut rt, "m108", "quote");
    let text = rt.state.composer.body.text.clone();
    let quote = text.strip_prefix("@_**Cordelia Lear|9** said:\n");
    quote.map(str::to_owned).unwrap_or(text)
}

/// The HTML of a spoiler, as Zulip renders it.
fn spoiler(header: &str, content: &str) -> String {
    format!(
        "<div class=\"spoiler-block\"><div class=\"spoiler-header\">{header}</div>\
         <div class=\"spoiler-content\" aria-hidden=\"true\">{content}</div></div>"
    )
}

#[test]
fn a_quoted_spoiler_stays_a_spoiler() {
    let ending = spoiler("<p>Ending</p>", "<p>The butler did it</p>");
    assert_eq!(
        quote_of(&format!("<p>Seen it?</p>{ending}<p>I have</p>")),
        "````quote\nSeen it?\n```spoiler Ending\nThe butler did it\n```\nI have\n````\n"
    );
    assert_eq!(
        quote_of(&spoiler("", "<p>The butler did it</p>")),
        "````quote\n```spoiler\nThe butler did it\n```\n````\n"
    );
    // Also one in a quote or a list.
    let inside = "````quote\n```spoiler Ending\nThe butler did it\n```\n````\n";
    assert_eq!(
        quote_of(&format!("<blockquote>{ending}</blockquote>")),
        inside
    );
    assert_eq!(quote_of(&format!("<ul><li>{ending}</li></ul>")), inside);
}

#[test]
fn every_fence_of_a_quote_is_longer_than_the_backticks_in_it() {
    let code = "<pre><code>````\ncode\n````\n</code></pre>";
    let inner = spoiler("<p>Inner</p>", code);
    let outer = spoiler("<p>Outer</p>", &format!("<p>Look:</p>{inner}<p>Done</p>"));
    assert_eq!(
        quote_of(&outer),
        "```````quote\n\
         ``````spoiler Outer\n\
         Look:\n\
         `````spoiler Inner\n \
         ````\ncode\n ````\n\
         `````\n\
         Done\n\
         ``````\n\
         ```````\n"
    );
}

/// Zulip takes a spoiler for text when its title has a backtick or a tilde, or when a code block
/// before it is still open.
#[test]
fn nothing_in_a_message_opens_up_a_quoted_spoiler() {
    let titled = spoiler("<p>Use <code>``` ~x~</code><br>\nnow</p>", "<p>secret</p>");
    assert_eq!(
        quote_of(&titled),
        "````quote\n```spoiler Use x now\nsecret\n```\n````\n"
    );
    for fence in ["```", "~~~"] {
        let before = format!("<pre><code>{fence}sh\n</code></pre>");
        let quote = quote_of(&format!("{before}{}", spoiler("<p>T</p>", "<p>secret</p>")));
        assert!(
            quote.contains(&format!("\n {fence}sh\n")) && quote.contains("\n```spoiler T\nsecret"),
            "{quote}"
        );
    }
}

#[test]
fn copy_puts_the_plain_text_on_the_clipboard() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    let board = rune::clipboard::memory();
    rt.use_clipboard(&board);
    click_in_message(&mut rt, "m107", "copy");
    let mut rows = rt.state.conversation.messages.iter();
    let text = rows.find(|m| m.id == MessageId(107));
    let text = text.map(|m| m.body.plain_text());
    assert!(text.as_ref().is_some_and(|t| t.starts_with("Budget check")));
    assert_eq!(copied(&board), text);

    // A feed can only be read, so there is nothing to quote into.
    let page: Vec<_> = app.accounts[0].messages.iter().cloned().collect();
    app.accounts[0].set_active_view(Some(ActiveView::CombinedFeed));
    app.accounts[0].apply_feed_page(page, false);
    sync(&mut rt, &app);
    assert!(has(&rt, "/copy"));
    assert!(!has(&rt, "/quote"));

    // Another Organization's message in a search of all of them, beside one with the same ID.
    let mut app = crate::all_org_search_tests::searched();
    let labs = AccountId("labs".to_owned());
    for hit in &mut app.accounts[0].all_org_hits {
        if hit.account_id == labs && hit.message.id == MessageId(107) {
            hit.message.body =
                std::sync::Arc::new(zrender::parse_zulip_html("<p>From labs</p>", DEMO_REALM));
        }
    }
    let mut rt = sized(view_of(&app), TALL);
    rt.use_clipboard(&board);
    click_in_message(&mut rt, "m107@labs", "copy");
    assert_eq!(copied(&board).as_deref(), Some("From labs"));
}

#[test]
fn the_sidebar_header_mutes_notifications_and_opens_settings() {
    let mut rt = sized(view_of(&demo_channels_app_state()), SHORT);
    let mute = element(&rt, "sidebar-header/mute-notifications");
    assert_eq!(mute.label.as_deref(), Some("Mute notifications"));
    assert_eq!((mute.role, mute.border_color), ("button", None));
    assert_eq!(mute.rect[2..], [28.0, 28.0]);
    click(&mut rt, "mute-notifications");
    assert!(rt.state.shared.prefs.notifications_muted);
    let mute = element(&rt, "sidebar-header/mute-notifications");
    assert_eq!(mute.label.as_deref(), Some("Unmute notifications"));
    assert_eq!(mute.fill, dark().danger.alpha(0.2));
    assert_audit_clean(&rt, "muted");

    click(&mut rt, "open-settings");
    assert!(rt.state.is_settings_open());
    click(&mut rt, "settings-tab-notifications");
    assert_eq!(element(&rt, "settings-mute/track").fill, dark().accent);
    click(&mut rt, "settings-mute");
    assert!(!rt.state.shared.prefs.notifications_muted);
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [
            SettingsChange::NotificationsMuted(true),
            SettingsChange::NotificationsMuted(false),
        ]
    );
}

#[test]
fn every_part_of_settings_works() {
    let app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "open-settings");
    click(&mut rt, "settings-tab-messages");
    click(&mut rt, "settings-auto-mark");
    assert_eq!(taken(&mut rt), [UiAction::SetAutoMarkRead(false)]);

    click(&mut rt, "settings-tab-language");
    assert!(picked(&rt, "language-system"));
    click(&mut rt, "language-es");
    assert!(picked(&rt, "language-es"));
    assert!(!picked(&rt, "language-system"));
    click(&mut rt, "language-system");
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [
            SettingsChange::Locale(Some("es".to_owned())),
            SettingsChange::Locale(None),
        ]
    );

    click(&mut rt, "settings-tab-account");
    let [bx, by, bw, bh] = element(&rt, "settings-body").rect;
    rt.wheel(bx + bw / 2.0, by + bh / 2.0, -400.0);
    settle(&mut rt);
    click(&mut rt, "settings-allow-links");
    assert_eq!(
        crate::intent::test_support::last_url_scheme_action(&rt.state),
        Some(UrlSchemeAction::OptInZulipSso)
    );
    rt.state.drain_intents();
    rt.state.shared.zulip_scheme.opted_in = true;
    settle(&mut rt);
    click(&mut rt, "settings-restore-links");
    assert_eq!(
        crate::intent::test_support::last_url_scheme_action(&rt.state),
        Some(UrlSchemeAction::RestoreZulipSso)
    );
    rt.state.drain_intents();

    // Single keys stay off behind the dialog.
    type_text(&mut rt, "?");
    assert!(!rt.state.is_shortcuts_help_open());
    click(&mut rt, "settings-tab-about");
    click(&mut rt, "settings-shortcuts");
    assert!(rt.state.is_shortcuts_help_open() && !rt.state.is_settings_open());

    // Without an Account there is nothing to read, and the rest is there.
    let mut v = PiluzViewState::default();
    v.open_settings();
    let mut rt = sized(v, SHORT);
    assert!(has(&rt, "settings-allow-links"));
    click(&mut rt, "settings-tab-messages");
    assert!(
        !has(&rt, "settings-auto-mark")
            && has(&rt, "settings-edit-newline")
            && has(&rt, "settings-downloads")
    );
    click(&mut rt, "settings-tab-notifications");
    assert!(has(&rt, "settings-mute"));
    click(&mut rt, "settings-tab-language");
    assert!(has(&rt, "language-en"));
}

#[test]
fn download_directory_setting_updates_and_resets() {
    let mut v = PiluzViewState::default();
    v.shared.default_download_dir = Some("/home/user/Downloads".to_owned());
    v.open_settings();
    let mut rt = sized(v, TALL);
    click(&mut rt, "settings-tab-messages");
    assert!(has(&rt, "download-dir-choose"));
    assert!(!has(&rt, "download-dir-reset"));
    assert_eq!(
        element(&rt, "download-dir-path").text.as_deref(),
        Some("/home/user/Downloads")
    );

    click(&mut rt, "download-dir-choose");
    settle(&mut rt);
    assert!(rt.file_dialog().is_some());
    assert!(
        rt.resolve_file_dialog(Some(std::path::PathBuf::from("/tmp/piluz-downloads")))
            .is_ok()
    );
    settle(&mut rt);

    assert_eq!(
        rt.state.shared.prefs.download_dir.as_deref(),
        Some("/tmp/piluz-downloads")
    );
    assert!(has(&rt, "download-dir-reset"));
    assert_eq!(
        element(&rt, "download-dir-path").text.as_deref(),
        Some("/tmp/piluz-downloads")
    );
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [SettingsChange::DownloadDir(Some(
            "/tmp/piluz-downloads".to_owned()
        ))]
    );

    click(&mut rt, "download-dir-reset");
    assert_eq!(rt.state.shared.prefs.download_dir, None);
    assert!(!has(&rt, "download-dir-reset"));
    assert_eq!(
        element(&rt, "download-dir-path").text.as_deref(),
        Some("/home/user/Downloads")
    );
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [
            SettingsChange::DownloadDir(Some("/tmp/piluz-downloads".to_owned())),
            SettingsChange::DownloadDir(None),
        ]
    );

    // Unavailable custom folder shows warning until changed or reset.
    rt.state.shared.prefs.download_dir = Some("/tmp/missing-dl-dir".to_owned());
    rt.state.shared.download_dir_unavailable = true;
    settle(&mut rt);
    assert!(has(&rt, "download-dir-unavailable"));
    click(&mut rt, "download-dir-reset");
    assert!(!has(&rt, "download-dir-unavailable"));
}

#[test]
fn appearance_settings_adjust_font_size_and_family() {
    let mut rt = sized(PiluzViewState::demo_settings(), SHORT);
    click(&mut rt, "settings-tab-appearance");
    assert_eq!(rt.state.shared.prefs.font_size_percent, None);
    assert_eq!(rt.state.zoom_factor(), 1.0);

    let [x, y, w, h] = element(&rt, "settings-body").rect;
    rt.wheel(x + w / 2.0, y + h / 2.0, -10_000.0);
    settle(&mut rt);

    click(&mut rt, "font-size-inc");
    assert_eq!(rt.state.shared.prefs.font_size_percent, Some(105));
    assert!((rt.state.zoom_factor() - 1.05).abs() < f32::EPSILON);

    click(&mut rt, "font-size-dec");
    assert_eq!(rt.state.shared.prefs.font_size_percent, None);

    click(&mut rt, "font-size-115");
    assert_eq!(rt.state.shared.prefs.font_size_percent, Some(115));
    assert!(
        crate::intent::test_support::settings_changes(&rt.state)
            .contains(&SettingsChange::FontSize(Some(115)))
    );

    let [x, y, w, h] = element(&rt, "settings-body").rect;
    rt.wheel(x + w / 2.0, y + h / 2.0, -10_000.0);
    settle(&mut rt);

    click(&mut rt, "font-family");
    assert!(
        rt.state
            .settings_overlay()
            .is_some_and(|s| s.menu == Some(crate::SettingsMenu::FontFamily))
    );
    assert!(rt.find("font-family-menu").is_some());
    click(&mut rt, "font-family-default");
    assert!(
        !rt.state
            .settings_overlay()
            .is_some_and(|s| s.menu == Some(crate::SettingsMenu::FontFamily))
    );
    assert_eq!(rt.state.shared.prefs.font_family, None);
}

#[test]
fn appearance_settings_adjust_sidebar_section_font_size() {
    let mut rt = sized(PiluzViewState::demo_settings(), SHORT);
    click(&mut rt, "settings-tab-appearance");
    assert_eq!(rt.state.shared.prefs.sidebar_section_font_size, None);
    assert_eq!(rt.state.sidebar_section_font_size(), 13);

    let [x, y, w, h] = element(&rt, "settings-body").rect;
    rt.wheel(x + w / 2.0, y + h / 2.0, -10_000.0);
    settle(&mut rt);

    click(&mut rt, "sidebar-section-font-size-inc");
    assert_eq!(rt.state.shared.prefs.sidebar_section_font_size, Some(14));
    assert_eq!(rt.state.sidebar_section_font_size(), 14);

    click(&mut rt, "sidebar-section-font-size-dec");
    assert_eq!(rt.state.shared.prefs.sidebar_section_font_size, None);
    assert_eq!(rt.state.sidebar_section_font_size(), 13);

    click(&mut rt, "sidebar-section-font-size-17");
    assert_eq!(rt.state.shared.prefs.sidebar_section_font_size, Some(17));
    assert!(
        crate::intent::test_support::settings_changes(&rt.state)
            .contains(&SettingsChange::SidebarSectionFontSize(Some(17)))
    );

    // Sidebar section headings keep their heading role and grow when the setting increases.
    let mut sidebar_rt = sized(PiluzViewState::demo_daily_driver(), TALL);
    let default_channels_h = element(&sidebar_rt, "channels-label").rect[3];
    let default_people_h = element(&sidebar_rt, "people-label").rect[3];
    assert_eq!(element(&sidebar_rt, "channels-label").role, "heading");
    assert_eq!(element(&sidebar_rt, "people-label").role, "heading");

    sidebar_rt.state.shared.prefs.sidebar_section_font_size = Some(19);
    settle(&mut sidebar_rt);
    assert!(element(&sidebar_rt, "channels-label").rect[3] > default_channels_h);
    assert!(element(&sidebar_rt, "people-label").rect[3] > default_people_h);
}

#[test]
fn sidebar_section_headings_at_max_size_and_min_width_stay_clean() {
    let mut state = PiluzViewState::demo_daily_driver();
    state.shared.prefs.sidebar_width = Some(180);
    state.shared.prefs.sidebar_section_font_size = Some(20);
    let rt = sized(state, TALL);
    assert_audit_clean(&rt, "sidebar 20pt at 180px width");
    let heading = element(&rt, "channels-header").rect;
    assert_apart(
        &rt,
        "sidebar 20pt at 180px width",
        heading,
        &[
            "channels-label",
            "toggle-channel-filter",
            "toggle-all-channels",
        ],
    );
}

#[test]
fn appearance_settings_switch_theme_and_background() {
    let mut rt = sized(PiluzViewState::demo_settings(), TILED);
    click(&mut rt, "settings-tab-appearance");

    assert_eq!(rt.state.shared.prefs.theme_mode, crate::ThemeMode::Dark);
    assert_eq!(
        rt.state.shared.prefs.theme_preset,
        crate::ThemePreset::Default
    );
    assert_eq!(
        rt.state.shared.prefs.background,
        crate::BackgroundStyle::None
    );

    click(&mut rt, "theme-mode-light");
    assert_eq!(rt.state.shared.prefs.theme_mode, crate::ThemeMode::Light);
    assert_eq!(
        element(&rt, "window").fill,
        crate::theme::palette(crate::ThemePreset::Default, false).window
    );

    click(&mut rt, "theme-preset-grove");
    assert_eq!(
        rt.state.shared.prefs.theme_preset,
        crate::ThemePreset::Grove
    );
    assert_eq!(
        element(&rt, "window").fill,
        crate::theme::palette(crate::ThemePreset::Grove, false).window
    );

    click(&mut rt, "background-mesh");
    assert_eq!(
        rt.state.shared.prefs.background,
        crate::BackgroundStyle::Mesh
    );
    assert!(has(&rt, "background-strength-vivid"));

    click(&mut rt, "background-strength-vivid");
    assert_eq!(
        rt.state.shared.prefs.background_strength,
        crate::BackgroundStrength::Vivid
    );

    click(&mut rt, "theme-mode-system");
    assert_eq!(rt.state.shared.prefs.theme_mode, crate::ThemeMode::System);
}

#[test]
fn display_math_uses_active_theme_colors() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.shared.prefs.theme_mode = crate::ThemeMode::Light;
    v.shared.prefs.theme_preset = crate::ThemePreset::Paper;
    v.shared.prefs.background = crate::BackgroundStyle::None;
    // Use invalid TeX so the display-math fence deterministically renders its styled source
    // block regardless of whether the async math typesetter runs.
    if let Some(last) = v.conversation.messages.last_mut() {
        last.body = std::sync::Arc::new(zrender::RenderDoc {
            blocks: vec![zrender::Block::MathDisplay {
                tex: "\\not_a_real_macro{".to_owned(),
            }],
        });
    }
    let rt = sized(v, TILED);
    let expected = crate::theme::palette(crate::ThemePreset::Paper, false);
    let uses_theme_math_surface = rt.elements().into_iter().any(|e| {
        !e.exiting
            && e.path.contains("/tex/")
            && e.fill == expected.code_bg
            && e.border_color == Some(expected.hairline)
    });
    assert!(
        uses_theme_math_surface,
        "display math block should use the active theme's code_bg and hairline"
    );
}

#[test]
fn expressive_theme_appearance_dialog_fits_in_tiled_and_narrow_windows() {
    for size in [TILED, SHORT] {
        let mut v = PiluzViewState::demo_settings();
        v.shared.prefs.theme_mode = crate::ThemeMode::Dark;
        v.shared.prefs.theme_preset = crate::ThemePreset::Iris;
        v.shared.prefs.background = crate::BackgroundStyle::Mesh;
        v.shared.prefs.background_strength = crate::BackgroundStrength::Balanced;
        let mut rt = sized(v, size);
        click(&mut rt, "settings-tab-appearance");
        assert!(has(&rt, "theme-prism-rim"));
        assert!(has(&rt, "theme-preset-iris"));
        assert!(has(&rt, "background-mesh"));
    }
}

#[test]
fn the_sidebar_of_settings_shows_one_section_at_a_time() {
    const GROUPS: [(&str, &[&str]); 6] = [
        (
            "settings-tab-account",
            &["settings-picture", "settings-links"],
        ),
        (
            "settings-tab-messages",
            &["settings-reading", "settings-editing"],
        ),
        ("settings-tab-notifications", &["settings-notifications"]),
        (
            "settings-tab-appearance",
            &[
                "settings-theme-mode",
                "settings-theme-preset",
                "settings-background",
                "settings-font-size",
                "settings-font-family",
            ],
        ),
        ("settings-tab-language", &["settings-language"]),
        (
            "settings-tab-about",
            &["settings-updates", "settings-about"],
        ),
    ];
    let shown = |rt: &Window| -> Vec<&str> {
        GROUPS
            .iter()
            .flat_map(|(_, groups)| groups.iter().copied())
            .filter(|group| has(rt, &format!("/{group}")))
            .collect()
    };
    for size in [SHORT, TILED] {
        let mut rt = sized(PiluzViewState::demo_settings(), size);
        let dialog = element(&rt, "settings-backdrop/settings").rect;
        for (tab, groups) in GROUPS {
            click(&mut rt, tab);
            assert_eq!(shown(&rt), groups, "{size:?} {tab}");
            assert!(picked(&rt, tab), "{size:?} {tab}");
            let now = element(&rt, "settings-backdrop/settings").rect;
            assert_eq!(now, dialog, "{size:?} {tab} keeps the dialog's size");
        }
        let beside = element(&rt, "settings-body").rect[0]
            >= element(&rt, "settings-tab-about").rect[0]
                + element(&rt, "settings-tab-about").rect[2];
        assert_eq!(beside, size == SHORT, "{size:?}");

        click(&mut rt, "settings-tab-account");
        press(&mut rt, Key::Down);
        settle(&mut rt);
        assert_eq!(shown(&rt), GROUPS[1].1, "{size:?} by keyboard");
        press(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(!rt.state.is_settings_open());
        rt.state.open_settings();
        settle(&mut rt);
        assert_eq!(shown(&rt), GROUPS[1].1, "{size:?} opens where it was");
    }
}

#[test]
fn settings_offer_every_translated_language_once() {
    let mut offered: Vec<&str> = LANGUAGES.iter().map(|(id, _)| *id).collect();
    offered.sort_unstable();
    let mut translated: Vec<&str> = supported_locales()
        .iter()
        .copied()
        .filter(|id| {
            let tr = crate::i18n::Tr::new(id);
            *id == "en" || crate::i18n::t!(tr, "settings.title") != "Settings"
        })
        .collect();
    translated.sort_unstable();
    assert_eq!(offered, translated);
    assert_eq!(offered, ["en", "es", "it", "pt"]);
}

#[test]
fn escape_closes_the_dialogs_from_the_top() {
    let mut rt = sized(view_of(&demo_channels_app_state()), SHORT);
    rt.state.sidebar_channel_filter = TextEdit::new("ran");
    rt.state
        .open_overlay(crate::ActiveOverlay::ChannelBrowser(ChannelBrowserState {
            confirm_leave: Some(LEADS),
            ..ChannelBrowserState::default()
        }));
    settle(&mut rt);
    let open = |rt: &Window| {
        let v = &rt.state;
        (
            v.channel_browser().map(|b| b.confirm_leave.is_some()),
            v.sidebar_channel_filter.text.is_empty(),
        )
    };
    for (i, state) in [
        (Some(true), false),
        (Some(false), false),
        (None, false),
        (None, true),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(open(&rt), state, "after {i} presses");
        press(&mut rt, Key::Escape);
        settle(&mut rt);
    }

    // Window-level overlays are mutually exclusive and each closes on Escape.
    rt.state.open_shortcuts_help();
    rt.state.open_settings();
    assert!(rt.state.is_settings_open() && !rt.state.is_shortcuts_help_open());
    rt.state
        .open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState::new()));
    assert!(rt.state.dm_picker().is_some() && !rt.state.is_settings_open());
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(rt.state.overlay.is_none());
}

#[test]
fn expanded_topics_and_muted_channels_stay_per_organization() {
    let mut app = demo_channels_app_state();
    let mut second = app.accounts[0].clone();
    second.id = AccountId("labs".to_owned());
    second.realm_name = "Labs".to_owned();
    app.accounts[1] = second;

    let mut rt = sized(view_of(&app), TALL);
    assert!(topics(&rt, GENERAL).len() == SIDEBAR_TOPIC_PREVIEW);
    let show_all = format!("channel-{}/show-all-topics", GENERAL.0);
    click(&mut rt, &show_all);
    let expanded_count = topics(&rt, GENERAL).len();
    assert!(expanded_count > SIDEBAR_TOPIC_PREVIEW);
    click(&mut rt, "muted-channels-toggle");
    assert!(has(&rt, &format!("channel-{}/header", RANDOM.0)));

    app.active_account = Some(AccountId("labs".to_owned()));
    sync(&mut rt, &app);
    assert_eq!(topics(&rt, GENERAL).len(), SIDEBAR_TOPIC_PREVIEW);
    assert!(has(&rt, &show_all));
    assert!(!has(&rt, &format!("channel-{}/header", RANDOM.0)));

    app.active_account = Some(AccountId("demo".to_owned()));
    sync(&mut rt, &app);
    assert_eq!(topics(&rt, GENERAL).len(), expanded_count);
    assert!(has(&rt, &format!("channel-{}/header", RANDOM.0)));
}

#[test]
fn quoting_handles_empty_spoilers_crlf_and_refuses_foreign_rows() {
    assert_eq!(
        quote_of(&spoiler("<p>Empty</p>", "")),
        "````quote\n```spoiler Empty\n\n```\n````\n"
    );
    let crlf = format!(
        "<pre><code>a\r\n```sh\r\n</code></pre>{}",
        spoiler("<p>T</p>", "<p>s</p>")
    );
    let quoted = quote_of(&crlf);
    assert!(
        quoted.contains("\n ```sh\n") && quoted.contains("\n```spoiler T\ns\n```"),
        "{quoted}"
    );

    let mut view = view_of(&demo_channels_app_state());
    if let Some(row) = view
        .conversation
        .messages
        .iter_mut()
        .find(|m| m.id == MessageId(107))
    {
        row.id = MessageId(108);
        row.origin = Some(crate::HitOrigin {
            account: AccountId("other".to_owned()),
            organization: "Other".to_owned(),
            user: None,
            foreign: true,
        });
    }
    view.composer.body.replace_text("");
    assert!(!view.quote_message(MessageId(108)));
    assert_eq!(view.composer.body.text, "");
}

/// Fails if anything under `area` leaves it sideways, or if one of the texts ending in `whole` is
/// cut.
fn assert_inside(rt: &Window, what: &str, area: &str, whole: &[&str]) {
    let [left, _, width, _] = element(rt, area).rect;
    let under = format!("{area}/");
    for e in rt.elements() {
        if e.exiting || !e.path.contains(&under) {
            continue;
        }
        let [x, _, w, _] = e.rect;
        assert!(
            x >= left - 0.5 && x + w <= left + width + 0.5,
            "{what}: {} {:?} leaves {left} to {}",
            e.path,
            e.rect,
            left + width
        );
        assert!(
            !(e.text_cut && whole.iter().any(|end| e.path.ends_with(end))),
            "{what}: {} is cut",
            e.path
        );
    }
}

#[test]
fn the_sidebar_channels_fit_in_every_locale() {
    let app = demo_channels_app_state();
    for size in [SHORT, TILED] {
        let mut rt = sized(view_of(&app), size);
        for locale in translated_and_english_locales() {
            let base = in_locale(&app, locale);
            for query in ["", "o", "zzz"] {
                let what = format!("{size:?} {locale} {query:?}");
                let mut v = base.clone();
                v.sidebar_channel_filter = TextEdit::new(query);
                v.sidebar_open = Some(true);
                show(&mut rt, v);
                if query.is_empty() {
                    rt.click("channel-3/show-all-topics");
                    rt.state
                        .muted_channels_expanded
                        .insert(AccountId("demo".to_owned()), true);
                    settle(&mut rt);
                    assert!(has(&rt, "show-fewer-topics") && has(&rt, "channel-21"));
                }
                assert_inside(
                    &rt,
                    &what,
                    "panes/sidebar",
                    &[
                        "show-all-topics/text",
                        "show-fewer-topics/text",
                        "muted-channels-toggle/text",
                        "browse-channels/text",
                    ],
                );
                assert_audit_clean(&rt, &what);
                let window = [0.0, 0.0, size.0, size.1];
                let header = [
                    "org-switcher-trigger",
                    "sidebar-header/mute-notifications",
                    "sidebar-header/open-settings",
                    "sidebar-header/toggle-sidebar",
                ];
                assert_apart(&rt, &what, window, &header);
            }
            // The filters themselves, both empty and finding nothing.
            for (topics_of, query) in [
                (None, ""),
                (Some(GENERAL), ""),
                (Some(GENERAL), "o"),
                (Some(GENERAL), "zzz"),
            ] {
                let what = format!("{size:?} {locale} filter over {topics_of:?}: {query:?}");
                let mut v = base.clone();
                v.sidebar_open = Some(true);
                v.sidebar_channel_filter_open = topics_of.is_none();
                v.channel_topic_filter = topics_of.map(|channel_id| ChannelTopicFilterState {
                    channel_id,
                    query: TextEdit::new(query),
                });
                show(&mut rt, v);
                let (row, field, clear) = match topics_of {
                    None => (
                        "sidebar-lists/channel-filter",
                        "sidebar-channel-filter",
                        "sidebar-channel-filter-clear",
                    ),
                    Some(_) => (
                        "channel-3/channel-topic-filter",
                        "channel-topic-filter-input",
                        "channel-topic-filter-clear",
                    ),
                };
                assert_apart(&rt, &what, element(&rt, row).rect, &[field, clear]);
                assert_eq!(has(&rt, "channel-topics-no-matches"), query == "zzz");
                let whole = ["channel-topics-no-matches", "show-all-topics/text"];
                assert_inside(&rt, &what, "panes/sidebar", &whole);
                assert_audit_clean(&rt, &what);
            }
        }
    }
}

#[test]
fn settings_fit_in_every_locale() {
    let app = demo_channels_app_state();
    for size in [SHORT, TILED] {
        let mut rt = sized(view_of(&app), size);
        for locale in translated_and_english_locales() {
            let mut v = in_locale(&app, locale);
            v.open_settings();
            v.shared.available_update = Some(UpdateNotice {
                version: "1.4.0".to_owned(),
                notes_url: Some("https://zune.test/notes".to_owned()),
                install: UpdateInstall::Ready,
            });
            show(&mut rt, v);
            for (section, last) in [
                (SettingsSection::Account, "settings-allow-links"),
                (SettingsSection::Messages, "settings-editing/keys"),
                (SettingsSection::Notifications, "settings-mute"),
                (SettingsSection::Language, "language-pt"),
                (SettingsSection::About, "settings-shortcuts"),
            ] {
                let what = format!("{size:?} {locale} {section:?}");
                click(&mut rt, section.key());
                let dialog = element(&rt, "settings-backdrop/settings").rect;
                assert!(within(dialog, [0.0, 0.0, size.0, size.1]), "{what}");
                assert!(dialog[3] <= size.1 * 0.92 + 0.5, "{what}: {dialog:?}");
                assert_inside(
                    &rt,
                    &what,
                    "settings-backdrop/settings",
                    &["header/title", "/text", "/label", "/hint", "/name"],
                );
                assert_audit_clean(&rt, &what);
                let body = element(&rt, "settings-body").rect;
                assert!(within(body, dialog), "{what}: {body:?} in {dialog:?}");
                assert!(body[3] >= 120.0, "{what}: {body:?} leaves room to read");
                let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
                rt.pointer_move(x, y);
                for _ in 0..20 {
                    if within(element(&rt, last).rect, body) {
                        break;
                    }
                    rt.wheel(x, y, -80.0);
                    frames(&mut rt, 2);
                }
                let last = element(&rt, last).rect;
                assert!(within(last, body), "{what}: {last:?} in {body:?}");
                scroll_to_top(&mut rt, "settings-body");
            }
        }
    }
}

#[test]
fn the_update_frequency_menu_fits_in_every_locale() {
    let app = demo_channels_app_state();
    for size in [SHORT, TILED] {
        let mut rt = sized(view_of(&app), size);
        for locale in translated_and_english_locales() {
            let base = in_locale(&app, locale);
            for frequency in [
                UpdateFrequency::OneDay,
                UpdateFrequency::ThreeDays,
                UpdateFrequency::SevenDays,
            ] {
                let what = format!("{size:?} {locale} {frequency:?}");
                let mut v = base.clone();
                v.open_settings();
                v.open_settings_at(SettingsSection::About);
                v.shared.prefs.update_frequency = frequency;
                show(&mut rt, v);
                // Down to the button, which is then at the bottom of the dialog.
                let body = element(&rt, "settings-body").rect;
                let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
                rt.pointer_move(x, y);
                for _ in 0..40 {
                    if within(element(&rt, "update-frequency").rect, body) {
                        break;
                    }
                    rt.wheel(x, y, -20.0);
                    frames(&mut rt, 2);
                }
                let button = element(&rt, "update-frequency").rect;
                assert!(within(button, body), "{what}: {button:?} in {body:?}");
                click(&mut rt, "update-frequency");
                let menu = element(&rt, "update-frequency-menu").rect;
                assert!(within(menu, [0.0, 0.0, size.0, size.1]), "{what}: {menu:?}");
                assert_inside(&rt, &what, "update-frequency-menu", &["/text"]);
                assert_inside(
                    &rt,
                    &what,
                    "settings-backdrop/settings",
                    &["/hint", "/name"],
                );
                assert_audit_clean(&rt, &what);
                press(&mut rt, Key::Escape);
                settle(&mut rt);
                scroll_to_top(&mut rt, "settings-body");
            }
        }
    }
}

#[test]
fn appearance_settings_use_width_cleanly_across_window_sizes() {
    for size in [SHORT, TILED] {
        let mut rt = sized(PiluzViewState::demo_appearance(), size);
        let what = format!("{size:?}");
        let body = element(&rt, "settings-body").rect;
        let presets = [
            "theme-preset-default",
            "theme-preset-paper",
            "theme-preset-grove",
            "theme-preset-ocean",
            "theme-preset-ember",
            "theme-preset-iris",
        ];
        let preset_area = element(&rt, "settings-theme-preset").rect;
        assert_apart(&rt, &what, preset_area, &presets);
        // Three theme cards share the first row in both wide and tiled windows.
        let y0 = element(&rt, presets[0]).rect[1];
        for key in &presets[..3] {
            let y = element(&rt, key).rect[1];
            assert!((y - y0).abs() < 1.0, "{what}: {key} wrapped unexpectedly");
        }
        // Scroll to the bottom of Appearance to check font-size controls.
        let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
        rt.pointer_move(x, y);
        for _ in 0..20 {
            if within(element(&rt, "settings-font-size").rect, body) {
                break;
            }
            rt.wheel(x, y, -80.0);
            frames(&mut rt, 2);
        }
        let stepper = element(&rt, "font-size-stepper").rect;
        let preset_row = element(&rt, "font-size-presets").rect;
        assert_apart(
            &rt,
            &what,
            element(&rt, "settings-font-size").rect,
            &["font-size-stepper", "font-size-presets"],
        );
        if size == SHORT {
            assert!(
                (stepper[1] - preset_row[1]).abs() < 8.0
                    && preset_row[0] >= stepper[0] + stepper[2] - 0.5,
                "{what}: stepper {stepper:?} and presets {preset_row:?} should share one row"
            );
        }
        assert_audit_clean(&rt, &what);
    }
}

#[test]
fn appearance_inline_choices_stay_within_narrow_zoomed_body_in_every_locale() {
    for size in [(380.0, 508.0), TILED] {
        let mut rt = sized(PiluzViewState::demo_appearance(), size);
        for locale in translated_and_english_locales() {
            let mut v = PiluzViewState::demo_appearance();
            v.set_locale(locale);
            v.shared.prefs.font_size_percent = Some(150);
            v.shared.prefs.background = crate::BackgroundStyle::Mesh;
            show(&mut rt, v);
            let what = format!("{size:?} {locale} 150%");
            let body = element(&rt, "settings-body").rect;
            for key in [
                "background-strength-subtle",
                "background-strength-balanced",
                "background-strength-vivid",
                "channel-indicators",
                "channel-indicator-plain",
                "channel-indicator-dot",
                "channel-indicator-square",
                "channel-indicator-colored-name",
                "channel-indicator-card",
                "font-size-85",
                "font-size-100",
                "font-size-115",
                "font-size-130",
            ] {
                let r = element(&rt, key).rect;
                assert!(
                    r[0] >= body[0] - 0.5 && r[0] + r[2] <= body[0] + body[2] + 0.5,
                    "{what}: {key} {r:?} overflows settings-body {body:?}"
                );
            }
            let styles = [
                "channel-indicator-plain",
                "channel-indicator-dot",
                "channel-indicator-square",
                "channel-indicator-colored-name",
                "channel-indicator-card",
            ];
            let group = element(&rt, "channel-indicators").rect;
            assert_apart(&rt, &what, group, &styles);
            for key in styles {
                let name = element(&rt, &format!("{key}/name"));
                assert!(!name.text_cut, "{what}: {key} is cut: {:?}", name.text);
            }
            assert_audit_clean(&rt, &what);
        }
    }
}

#[test]
fn italian_about_tab_fits_on_one_line() {
    let mut v = PiluzViewState::demo_settings();
    v.set_locale("it");
    let rt = sized(v, SHORT);
    let name = element(&rt, "settings-tab-about/name").rect;
    assert!(
        name[3] <= 24.0,
        "Italian About tab wrapped onto multiple lines: {name:?}"
    );
    assert_audit_clean(&rt, "it about tab");
}

#[test]
fn the_channel_browser_fits_in_every_locale() {
    let mut app = demo_channels_app_state();
    if let Some(leads) = app.accounts[0].channels.get_mut(&LEADS) {
        leads.name = "a-channel-with-a-very-long-name-for-the-leads-of-every-team".to_owned();
        leads.description = "What the leads talk about. ".repeat(8);
    }
    for size in [SHORT, TILED] {
        let mut rt = sized(view_of(&app), size);
        for locale in translated_and_english_locales() {
            let base = in_locale(&app, locale);
            for search in ["", "lead", "zzz"] {
                let what = format!("{size:?} {locale} {search:?}");
                let mut v = base.clone();
                v.open_overlay(crate::ActiveOverlay::ChannelBrowser(ChannelBrowserState {
                    search: TextEdit::new(search),
                    confirm_leave: Some(LEADS),
                }));
                v.pending_join = [EVENTS].into();
                show(&mut rt, v);
                let dialog = "channel-browser-backdrop/channel-browser";
                let rect = element(&rt, dialog).rect;
                assert!(within(rect, [0.0, 0.0, size.0, size.1]), "{what}");
                assert!(rect[2] <= 500.5 && rect[3] <= size.1 * 0.92 + 0.5, "{what}");
                assert_inside(&rt, &what, dialog, &["header/title", "/text", "/question"]);
                assert_audit_clean(&rt, &what);
                if search == "lead" {
                    assert!(has(&rt, "confirm-leave/buttons/confirm"), "{what}");
                    let row = element(&rt, "browse-channel-23").rect;
                    let parts = [
                        "browse-channel-23/line/about/open",
                        "actions/toggle-mute",
                        "actions/leave",
                        "confirm-leave",
                    ];
                    assert_apart(&rt, &what, row, &parts);
                }
            }
        }
    }
}

#[test]
fn message_actions_stay_on_the_senders_line_in_every_locale() {
    let app = demo_channels_app_state();
    let inbox = crate::demo_dm_inbox_app_state();
    for size in [SHORT, NARROW, TILED, (840.0, 600.0), (940.0, 600.0)] {
        let mut rt = sized(view_of(&app), size);
        for locale in supported_locales() {
            for (app, pane) in [(&app, "panes/conversation"), (&inbox, "dm-inbox/dm-thread")] {
                let what = format!("{size:?} {locale} {pane}");
                show(&mut rt, in_locale(app, locale));
                let mut rows = 0;
                for meta in rt.elements() {
                    if meta.exiting || !meta.path.ends_with("/meta") {
                        continue;
                    }
                    let within_row = |end: &str| element(&rt, &format!("{}/{end}", meta.path));
                    let sender = within_row("sender").rect;
                    let actions = within_row("actions").rect;
                    let [x, _, w, _] = meta.rect;
                    assert!(
                        actions[0] >= x - 0.5 && actions[0] + actions[2] <= x + w + 0.5,
                        "{what}: {actions:?} leaves {:?}",
                        meta.rect
                    );
                    assert!(sender[2] >= 24.0, "{what}: {sender:?} is squeezed out");
                    let middle = |[_, y, _, h]: [f32; 4]| y + h / 2.0;
                    assert!(
                        (middle(sender) - middle(actions)).abs() < 2.0,
                        "{what}: {sender:?} {actions:?}"
                    );
                    rows += 1;
                }
                assert!(rows > 0, "{what}");
                assert_audit_clean(&rt, &what);
            }
        }
    }
}

#[test]
fn a_highlighted_row_leaves_the_sidebars_edge_whole() {
    let mut rt = sized(view_of(&demo_channels_app_state()), SHORT);
    let line = element(&rt, "panes/sidebar-divider").rect;
    let sidebar = element(&rt, "panes/sidebar").rect;
    assert_eq!((line[2], line[3]), (1.0, sidebar[3]));
    assert_eq!(line[0], sidebar[0] + sidebar[2]);
    let row = element(&rt, "topic-0").rect;
    assert!(row[0] + row[2] <= line[0], "{row:?} covers {line:?}");
    let main = element(&rt, "panes/conversation").rect;
    assert_eq!(main[0], line[0] + 1.0);

    // In a narrow window the sidebar has the pane to itself, without a line beside it.
    rt.state.sidebar_open = Some(true);
    resize(&mut rt, TILED);
    assert!(!has(&rt, "sidebar-divider"));
    let [x, _, w, _] = element(&rt, "panes/sidebar").rect;
    assert_eq!(x + w, TILED.0);
}

#[test]
fn debug_output_quotes_no_filter_channel_or_search() {
    let mut v = PiluzViewState::demo_channel_browser();
    v.sidebar_channel_filter = TextEdit::new("secret filter");
    v.channel_topic_filter = Some(ChannelTopicFilterState {
        channel_id: GENERAL,
        query: TextEdit::new("secret topic"),
    });
    if let Some(browser) = v.channel_browser_mut() {
        browser.search = TextEdit::new("secret search");
    }
    let out = format!(
        "{v:?} {:?} {:?} {:?}",
        v.all_channels,
        v.channel_browser(),
        v.channel_topic_filter
    );
    for private in ["secret", "Planning", "leads", "random", "retreat"] {
        assert!(!out.contains(private), "{private:?} in {out}");
    }
    assert!(out.contains("sidebar_channel_filter_len: 13"), "{out}");
    assert!(out.contains("sidebar_channel_filter_open: false"), "{out}");
    assert!(
        out.contains("channel_id: ChannelId(3), query_len: 12"),
        "{out}"
    );
    assert!(out.contains("search_len: 13"), "{out}");
}

fn key(rt: &mut Window, text: &str, mods: Mods) {
    rt.key(KeyEvent {
        key: Key::Text(text.to_owned()),
        mods,
    });
    settle(rt);
}

#[test]
fn question_mark_opens_the_shortcuts_help_and_q_or_escape_closes_it() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    // Layouts report `?` with or without Shift.
    for mods in [Mods::default(), shift] {
        for close in [Key::Text("q".to_owned()), Key::Escape] {
            key(&mut rt, "?", mods);
            assert!(rt.state.is_shortcuts_help_open(), "{mods:?}");
            assert!(has(&rt, "shortcuts-help"));
            press(&mut rt, close.clone());
            assert!(!rt.state.is_shortcuts_help_open(), "{close:?}");
            settle(&mut rt);
        }
    }
    // `q` closes it even before the overlay has been drawn.
    rt.key(KeyEvent::from(Key::Text("?".to_owned())));
    rt.key(KeyEvent::from(Key::Text("q".to_owned())));
    assert!(!rt.state.is_shortcuts_help_open());
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
}

#[test]
fn only_a_plain_q_closes_the_shortcuts_help_and_other_single_keys_stay_off() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    key(&mut rt, "?", Mods::default());
    let drawn = rt.elements();
    assert!(
        drawn
            .iter()
            .any(|e| e.text.as_deref() == Some("q / Escape"))
    );
    for text in ["i", "u", "a", "*", "@", "/", "j", "k", "r", "c", "o"] {
        key(&mut rt, text, Mods::default());
    }
    key(
        &mut rt,
        "M",
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    key(
        &mut rt,
        "Q",
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    key(
        &mut rt,
        "q",
        Mods {
            ctrl: true,
            ..Mods::default()
        },
    );
    assert!(rt.state.is_shortcuts_help_open());
    assert!(!rt.state.is_org_switcher_open());
    let q_with_caps_lock_on = "Q";
    key(&mut rt, q_with_caps_lock_on, Mods::default());
    assert!(!rt.state.is_shortcuts_help_open());
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
}

#[test]
fn q_does_nothing_without_the_shortcuts_help_and_question_mark_types_in_a_field() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    rt.state.open_settings();
    settle(&mut rt);
    key(&mut rt, "q", Mods::default());
    assert!(rt.state.is_settings_open() && !rt.state.is_shortcuts_help_open());
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    key(&mut rt, "q", Mods::default());
    assert!(!rt.state.is_shortcuts_help_open());
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());

    key(&mut rt, "/", Mods::default());
    assert!(rt.state.search.focused);
    key(&mut rt, "?", Mods::default());
    key(&mut rt, "q", Mods::default());
    assert!(!rt.state.is_shortcuts_help_open());
    assert_eq!(rt.state.search.text, "?q");
}

#[test]
fn a_long_spoiler_can_be_hidden_from_its_end() {
    let lines = |n: usize| {
        (0..n)
            .map(|i| format!("<p>line {i}</p>"))
            .collect::<String>()
    };
    let folded = lines(3) + &spoiler("<p>More</p>", &lines(30));
    for (content, long) in [(lines(3), false), (folded, false), (lines(30), true)] {
        let mut app = demo_channels_app_state();
        let Some(mut m) = app.accounts[0].messages.iter().last().cloned() else {
            panic!("no messages");
        };
        m.id = MessageId(108);
        let html = spoiler("<p>Log</p>", &content);
        m.body = std::sync::Arc::new(zrender::parse_zulip_html(&html, DEMO_REALM));
        app.accounts[0].messages.upsert(m);
        let mut rt = sized(view_of(&app), (1024.0, 20_000.0));
        let Some(header) = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Log") && e.role == "button")
        else {
            panic!("no spoiler header");
        };
        click(&mut rt, &header.path);
        assert!(!rt.state.open_spoilers.is_empty(), "open");
        assert_eq!(has(&rt, "/hide"), long);
        if long {
            click(&mut rt, "hide");
            assert!(rt.state.open_spoilers.is_empty());
        }
    }
}
