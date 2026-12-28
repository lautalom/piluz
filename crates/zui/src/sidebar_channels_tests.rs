//! The sidebar's Channels: collapsing and expanding them all, and the filter over Channels and
//! Topics. What the filter matches is tested in `channel_filter.rs`.

use rune::{Key, Runtime};
use zmodel::{AccountId, ActiveView, AppState, ChannelId, MessageId, TopicSummary};

use crate::a11y_tests::{TRANSLATED, focused, tab_to};
use crate::daily_driver_tests::{
    TALL, channels, click, filter, has, in_every_locale, in_locale, sync, text_of, topic, topics,
    view_of,
};
use crate::layout_tests::{SHORT, assert_audit_clean, element, press, settle, sized, type_text};
use crate::{PiluzViewState, demo_channels_app_state};

type Window = Runtime<PiluzViewState>;

const GENERAL: ChannelId = ChannelId(3);
const DESIGN: ChannelId = ChannelId(9);
const RANDOM: ChannelId = ChannelId(21);
const LEADS: ChannelId = ChannelId(23);
const TOGGLE_ALL: &str = "toggle-all-channels";
const COLLAPSE: &str = "Collapse all channels";
const EXPAND: &str = "Expand all channels";

fn demo() -> AccountId {
    AccountId("demo".to_owned())
}

/// The Channels of `account` that are collapsed.
fn collapsed(rt: &Window, account: &AccountId) -> Vec<u64> {
    let channels = rt.state.collapsed_channels.get(account);
    channels.into_iter().flatten().map(|id| id.0).collect()
}

fn expanded_rows(rt: &Window) -> Vec<u64> {
    let rows = rt.state.sidebar.channels.iter();
    rows.filter(|c| c.expanded).map(|c| c.id.0).collect()
}

/// What the button does now, after checking that its tooltip says the same.
fn toggle_label(rt: &Window) -> String {
    let button = element(rt, TOGGLE_ALL);
    assert_eq!((button.role, &button.help), ("button", &button.label));
    assert_eq!(button.rect[2..], [24.0, 24.0]);
    button.label.unwrap_or_default()
}

fn summaries(names: impl Iterator<Item = String>) -> Vec<TopicSummary> {
    (0..)
        .zip(names)
        .map(|(i, name)| TopicSummary {
            name,
            max_message_id: MessageId(100_000 - i),
        })
        .collect()
}

#[test]
fn one_press_collapses_every_channel_and_the_next_expands_them() {
    let app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "show-all-topics");
    click(&mut rt, "muted-channels-toggle");
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21]);
    assert_eq!(toggle_label(&rt), COLLAPSE);

    click(&mut rt, TOGGLE_ALL);
    assert_eq!(
        collapsed(&rt, &demo()),
        [3, 9, 21, 22, 23],
        "muted ones too"
    );
    assert!(expanded_rows(&rt).is_empty());
    assert_eq!(channels(&rt), [3, 9, 23], "the muted ones folded");
    for id in [GENERAL, DESIGN, LEADS] {
        assert!(topics(&rt, id).is_empty(), "{id:?}");
    }
    assert!(!rt.state.expanded_all_topics.contains_key(&demo()));
    assert_eq!(rt.state.muted_channels_expanded.get(&demo()), Some(&false));
    assert_eq!(toggle_label(&rt), EXPAND);
    sync(&mut rt, &app);
    assert_eq!(toggle_label(&rt), EXPAND, "a poll keeps it");
    assert!(expanded_rows(&rt).is_empty());

    click(&mut rt, TOGGLE_ALL);
    assert!(collapsed(&rt, &demo()).is_empty());
    assert_eq!(expanded_rows(&rt).len(), 5);
    assert_eq!(topics(&rt, GENERAL).len(), 5, "the newest, not all ten");
    assert_eq!(channels(&rt), [3, 9, 23], "still folded");
    assert_eq!(rt.state.muted_channels_expanded.get(&demo()), Some(&false));
    assert_eq!(toggle_label(&rt), COLLAPSE);
}

#[test]
fn one_expanded_channel_is_enough_to_collapse_all() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "channel-3/header/toggle");
    click(&mut rt, "channel-9/header/toggle");
    assert_eq!(toggle_label(&rt), COLLAPSE, "leads is expanded");
    click(&mut rt, "channel-23/header/toggle");
    assert_eq!(toggle_label(&rt), EXPAND);

    // Muted Channels count while they can be seen.
    click(&mut rt, "muted-channels-toggle");
    assert_eq!(toggle_label(&rt), COLLAPSE);
    click(&mut rt, "muted-channels-toggle");
    assert_eq!(toggle_label(&rt), EXPAND);
    click(&mut rt, TOGGLE_ALL);
    assert!(collapsed(&rt, &demo()).is_empty());
}

#[test]
fn channels_without_topics_do_not_count() {
    let mut app = demo_channels_app_state();
    app.accounts[0].apply_topics(LEADS, Vec::new());
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-3/header/toggle");
    click(&mut rt, "channel-9/header/toggle");
    assert_eq!(toggle_label(&rt), EXPAND, "leads has nothing to collapse");
    click(&mut rt, TOGGLE_ALL);
    click(&mut rt, TOGGLE_ALL);
    assert!(collapsed(&rt, &demo()).contains(&LEADS.0), "for later");

    // Only the muted Channels have Topics, so the button comes and goes with them.
    for id in [GENERAL, DESIGN] {
        app.accounts[0].apply_topics(id, Vec::new());
    }
    click(&mut rt, TOGGLE_ALL);
    sync(&mut rt, &app);
    assert!(!has(&rt, TOGGLE_ALL));
    let height = element(&rt, "channels-header").rect[3];
    click(&mut rt, "muted-channels-toggle");
    assert_eq!(toggle_label(&rt), COLLAPSE);
    assert_eq!(element(&rt, "channels-header").rect[3], height, "no jump");
    assert!(tab_to(&mut rt, TOGGLE_ALL), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(!has(&rt, TOGGLE_ALL));
    let at = focused(&rt);
    assert!(at.ends_with("muted-channels-toggle"), "{at}");

    let rt = sized(PiluzViewState::default(), SHORT);
    assert!(has(&rt, "channels-label") && !has(&rt, TOGGLE_ALL));
}

#[test]
fn collapsing_all_leaves_an_open_muted_channel_in_the_list() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    filter(&mut rt, "pets");
    assert_eq!(channels(&rt), [21]);
    click(&mut rt, TOGGLE_ALL);
    assert_eq!(channels(&rt), [21], "the filter holds it");
    assert_eq!(topics(&rt, RANDOM), ["pets"]);
    assert_eq!(collapsed(&rt, &demo()).len(), 5, "listed or not");
    filter(&mut rt, "");
    assert_eq!(channels(&rt), [3, 9, 23]);

    click(&mut rt, TOGGLE_ALL);
    app.accounts[0].set_active_view(Some(ActiveView::Conversation(topic(RANDOM, "pets"))));
    sync(&mut rt, &app);
    click(&mut rt, TOGGLE_ALL);
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21]);
    assert!(topics(&rt, RANDOM).is_empty());
    assert_eq!(toggle_label(&rt), EXPAND);
}

#[test]
fn collapsing_all_stays_in_its_organization() {
    let mut app = demo_channels_app_state();
    let labs = AccountId("labs".to_owned());
    let mut second = app.accounts[0].clone();
    second.id = labs.clone();
    app.accounts[1] = second;
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "show-all-topics");

    app.active_account = Some(labs.clone());
    sync(&mut rt, &app);
    click(&mut rt, "show-all-topics");
    click(&mut rt, "muted-channels-toggle");
    click(&mut rt, TOGGLE_ALL);
    assert_eq!(collapsed(&rt, &labs).len(), 5);
    assert!(collapsed(&rt, &demo()).is_empty());
    assert!(!rt.state.expanded_all_topics.contains_key(&labs));

    app.active_account = Some(demo());
    sync(&mut rt, &app);
    assert_eq!(toggle_label(&rt), COLLAPSE);
    assert_eq!(topics(&rt, GENERAL).len(), 10, "all of them, as before");
    click(&mut rt, TOGGLE_ALL);
    click(&mut rt, TOGGLE_ALL);
    assert_eq!(collapsed(&rt, &labs).len(), 5);
}

#[test]
fn the_keyboard_collapses_and_expands_all() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    assert!(tab_to(&mut rt, TOGGLE_ALL), "{}", focused(&rt));
    for label in [EXPAND, COLLAPSE] {
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(toggle_label(&rt), label);
        assert!(focused(&rt).ends_with(TOGGLE_ALL), "{}", focused(&rt));
    }
}

fn with_many_topics() -> AppState {
    let mut app = demo_channels_app_state();
    let names = (0..200).map(|i| match i {
        74 => "Años de garantía".to_owned(),
        _ => format!("ticket {i}"),
    });
    app.accounts[0].apply_topics(GENERAL, summaries(names));
    app
}

#[test]
fn the_filter_searches_topics_past_the_fiftieth() {
    let mut app = with_many_topics();
    let mut rt = sized(view_of(&app), TALL);
    assert_eq!(rt.state.sidebar.channels[0].topics.len(), 200);
    assert_eq!(text_of(&rt, "show-all-topics/text"), "Show all topics (50)");
    click(&mut rt, "show-all-topics");
    assert_eq!(topics(&rt, GENERAL).len(), 50, "without a filter");
    click(&mut rt, "show-fewer-topics");

    for query in [
        "ticket 199",
        "#general > 199",
        "general / 199",
        "general 199",
    ] {
        filter(&mut rt, query);
        assert_eq!(channels(&rt), [3], "{query}");
        assert_eq!(topics(&rt, GENERAL), ["ticket 199"], "{query}");
    }
    filter(&mut rt, "garnatia");
    assert_eq!(topics(&rt, GENERAL), ["Años de garantía"]);
    filter(&mut rt, "general > ticket");
    assert_eq!(
        text_of(&rt, "show-all-topics/text"),
        "Show all topics (199)"
    );
    click(&mut rt, "show-all-topics");
    assert_eq!(topics(&rt, GENERAL).len(), 199);
    rt.state.expanded_all_topics.clear();

    // The open Topic is listed wherever it is.
    filter(&mut rt, "");
    let old = ActiveView::Conversation(topic(GENERAL, "ticket 150"));
    app.accounts[0].set_active_view(Some(old));
    sync(&mut rt, &app);
    let shown = topics(&rt, GENERAL);
    assert_eq!((shown.len(), shown[5].as_str()), (6, "ticket 150"));
}

#[test]
fn matches_with_typos_go_after_the_others() {
    let mut app = demo_channels_app_state();
    let names = ["relaese party", "travel", "release checklist"];
    let general = summaries(names.into_iter().map(str::to_owned));
    app.accounts[0].apply_topics(GENERAL, general);
    let releases = summaries(["release notes".to_owned()].into_iter());
    app.accounts[0].apply_topics(LEADS, releases);
    app.accounts[0].apply_topics(DESIGN, summaries(["relaese art".to_owned()].into_iter()));
    let mut rt = sized(view_of(&app), TALL);
    filter(&mut rt, "release");
    assert_eq!(channels(&rt), [3, 23, 9]);
    assert_eq!(topics(&rt, GENERAL), ["release checklist", "relaese party"]);
    filter(&mut rt, "desing");
    assert_eq!(channels(&rt), [9]);
    assert_eq!(topics(&rt, DESIGN), ["relaese art"], "the Channel's own");
}

#[test]
fn a_scoped_filter_lists_topics_of_collapsed_channels() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, TOGGLE_ALL);
    filter(&mut rt, "general");
    assert!(topics(&rt, GENERAL).is_empty(), "found by its name only");
    for query in ["#general > ", "general /"] {
        filter(&mut rt, query);
        assert_eq!(channels(&rt), [3], "{query}");
        assert_eq!(topics(&rt, GENERAL).len(), 5, "{query}");
        assert_eq!(text_of(&rt, "show-all-topics/text"), "Show all topics (10)");
    }
    filter(&mut rt, "#random > ");
    assert_eq!(topics(&rt, RANDOM), ["lunch spots", "pets"], "muted");
    filter(&mut rt, "random lunch");
    assert_eq!(topics(&rt, RANDOM), ["lunch spots"]);
    filter(&mut rt, "#general > nothing like it");
    assert!(channels(&rt).is_empty() && has(&rt, "channels-no-matches"));
}

#[test]
fn filter_topics_in_the_menu_starts_a_scoped_filter() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, TOGGLE_ALL);
    click(&mut rt, "channel-actions-3");
    let item = element(&rt, "channel-menu/filter-topics");
    assert_eq!(item.role, "menuitem");
    assert_eq!(item.label.as_deref(), Some("Filter topics, #general"));
    click(&mut rt, "channel-menu/filter-topics");
    assert_eq!(rt.state.channel_menu, None);
    assert!(rt.state.pending_actions.is_empty());
    assert_eq!(rt.state.sidebar_channel_filter.text, "#general > ");
    assert!(focused(&rt).ends_with("sidebar-channel-filter"));
    assert_eq!(channels(&rt), [3]);
    assert_eq!(topics(&rt, GENERAL).len(), 5);

    type_text(&mut rt, "onb");
    settle(&mut rt);
    let text = rt.state.sidebar_channel_filter.text.as_str();
    assert_eq!(text, "#general > onb", "typed at the end");
    assert_eq!(topics(&rt, GENERAL), ["onboarding notes"]);
}

#[test]
fn the_arrows_reach_filter_topics() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    // Channel 9 has unread messages, so its menu has every row.
    assert!(tab_to(&mut rt, "channel-actions-9"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    let rows = [
        "new-topic",
        "filter-topics",
        "mark-read",
        "toggle-channel-mute",
    ];
    for row in rows.iter().chain(&rows[..1]) {
        assert!(focused(&rt).ends_with(row), "{} for {row}", focused(&rt));
        press(&mut rt, Key::Down);
    }
    assert!(focused(&rt).ends_with("filter-topics"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(rt.state.sidebar_channel_filter.text, "#design > ");
    assert!(focused(&rt).ends_with("sidebar-channel-filter"));
}

#[test]
fn the_button_and_the_menu_item_fit_in_every_locale() {
    let app = demo_channels_app_state();
    in_every_locale(|locale| {
        let mut labels = Vec::new();
        for expanded in [true, false] {
            let mut v = in_locale(&app, locale);
            v.sidebar_width = Some(180);
            v.set_all_channels_expanded(expanded);
            v.channel_menu = Some(DESIGN);
            let rt = sized(v, TALL);
            let button = element(&rt, TOGGLE_ALL);
            assert_eq!(button.help, button.label, "{locale}");
            labels.push(button.label);
            let heading = element(&rt, "channels-label").rect;
            assert!(heading[3] < 24.0, "{locale}: one line, {heading:?}");
            assert!(!element(&rt, "filter-topics/text").text_cut, "{locale}");
            assert_audit_clean(&rt, locale);
        }
        assert_ne!(labels[0], labels[1], "{locale}");
        if TRANSLATED.contains(&locale) {
            assert!(!labels.contains(&Some(COLLAPSE.to_owned())), "{locale}");
            assert!(!labels.contains(&Some(EXPAND.to_owned())), "{locale}");
        }
    });
}
