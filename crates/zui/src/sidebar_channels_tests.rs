//! The sidebar's Channels: collapsing and expanding them all, and the filter over Channels and
//! Topics. What the filter matches is tested in `channel_filter.rs`.

use rune::{Key, Runtime, TextEdit};
use zmodel::{AccountId, ActiveView, AppState, ChannelId, MessageId, TopicSummary, UiAction};

use crate::a11y_tests::{TRANSLATED, focused, tab_to};
use crate::daily_driver_tests::{
    TALL, channels, click, filter, has, in_locale, sync, text_of, topic, topics, view_of,
};
use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    SHORT, TILED, assert_apart, assert_audit_clean, element, press, scroll_to_top, settle, show,
    sized, type_text, within,
};
use crate::polish_tests::checked;
use crate::theme::{ChannelCard, palette};
use crate::view::parse_hex_color;
use crate::{
    ChannelCustomizeState, ChannelIndicatorStyle, ChannelMarker, ChannelTopicFilterState,
    PiluzViewState, ThemePreset, demo_channels_app_state,
};

type Window = Runtime<PiluzViewState>;

const GENERAL: ChannelId = ChannelId(3);
const DESIGN: ChannelId = ChannelId(9);
const RANDOM: ChannelId = ChannelId(21);
const LEADS: ChannelId = ChannelId(23);
const TOGGLE_ALL: &str = "toggle-all-channels";
const TOGGLE_FILTER: &str = "toggle-channel-filter";
const FIELD: &str = "sidebar-channel-filter";
const TOPIC_INPUT: &str = "channel-topic-filter-input";
const TOPIC_CLEAR: &str = "channel-topic-filter-clear";
const NO_TOPICS: &str = "channel-topics-no-matches";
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

/// The Channel whose Topics are filtered, and what was typed.
fn topic_filter(rt: &Window) -> Option<(ChannelId, &str)> {
    let filter = rt.state.channel_topic_filter.as_ref()?;
    Some((filter.channel_id, filter.query.text.as_str()))
}

/// Types over what the open Topic filter has.
fn filter_topics(rt: &mut Window, query: &str) {
    if let Some(filter) = &mut rt.state.channel_topic_filter {
        filter.query = TextEdit::new(query);
    }
    settle(rt);
}

/// Presses Escape and waits for what it closes to be gone.
fn escape(rt: &mut Window) {
    press(rt, Key::Escape);
    settle(rt);
}

/// The keys of what is drawn before the name of Channel `id`.
fn markers(rt: &Window, id: ChannelId) -> Vec<String> {
    let within = format!("channel-{}/header/open/", id.0);
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| Some(e.path.split_once(&within)?.1.to_owned()))
        .filter(|key| key != "name" && !key.contains('/'))
        .collect()
}

fn in_style(app: &AppState, style: ChannelIndicatorStyle) -> PiluzViewState {
    let mut v = view_of(app);
    v.shared.prefs.channel_indicator_style = style;
    v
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
fn filter_topics_in_the_menu_opens_the_filter_under_the_channel() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, TOGGLE_ALL);
    click(&mut rt, "channel-actions-3");
    let item = element(&rt, "channel-menu/filter-topics");
    assert_eq!(item.role, "menuitem");
    assert_eq!(item.label.as_deref(), Some("Filter topics, #general"));
    click(&mut rt, "channel-menu/filter-topics");
    assert_eq!(rt.state.channel_menu(), None);
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert_eq!(topic_filter(&rt), Some((GENERAL, "")));
    assert!(focused(&rt).ends_with(TOPIC_INPUT), "{}", focused(&rt));
    assert_eq!(channels(&rt), [3, 9, 23], "the others stay");
    assert_eq!(topics(&rt, GENERAL).len(), 5);

    type_text(&mut rt, "onb");
    settle(&mut rt);
    assert_eq!(topic_filter(&rt), Some((GENERAL, "onb")));
    assert_eq!(topics(&rt, GENERAL), ["onboarding notes"]);
    assert_eq!(channels(&rt), [3, 9, 23]);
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
        "customize-channel",
        "toggle-channel-mute",
    ];
    for row in rows.iter().chain(&rows[..1]) {
        assert!(focused(&rt).ends_with(row), "{} for {row}", focused(&rt));
        press(&mut rt, Key::Down);
    }
    assert!(focused(&rt).ends_with("filter-topics"), "{}", focused(&rt));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(topic_filter(&rt), Some((DESIGN, "")));
    assert!(focused(&rt).ends_with(TOPIC_INPUT), "{}", focused(&rt));
    assert_eq!(channels(&rt), [3, 9, 23]);
}

#[test]
fn the_button_and_the_menu_item_fit_in_every_locale() {
    let app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    for locale in translated_and_english_locales() {
        let base = in_locale(&app, locale);
        let mut labels = Vec::new();
        for expanded in [true, false] {
            let mut v = base.clone();
            v.shared.prefs.sidebar_width = Some(180);
            v.set_all_channels_expanded(expanded);
            v.open_overlay(crate::ActiveOverlay::ChannelMenu(DESIGN));
            show(&mut rt, v);
            let button = element(&rt, TOGGLE_ALL);
            assert_eq!(button.help, button.label, "{locale}");
            labels.push(button.label);
            let heading = element(&rt, "channels-label").rect;
            assert!(heading[3] < 24.0, "{locale}: one line, {heading:?}");
            assert!(!element(&rt, "filter-topics/text").text_cut, "{locale}");
            assert_audit_clean(&rt, locale);
        }
        assert_ne!(labels[0], labels[1], "{locale}");
        if TRANSLATED.contains(locale) {
            assert!(!labels.contains(&Some(COLLAPSE.to_owned())), "{locale}");
            assert!(!labels.contains(&Some(EXPAND.to_owned())), "{locale}");
        }
    }
}

#[test]
fn the_magnifying_glass_shows_and_hides_the_channel_filter() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    assert!(!has(&rt, FIELD), "hidden at first");
    let button = element(&rt, TOGGLE_FILTER);
    assert_eq!((button.role, button.expanded), ("button", Some(false)));
    assert_eq!(button.label.as_deref(), Some("Filter channels and topics"));
    assert_eq!(button.help, button.label);
    assert!(button.rect[0] < element(&rt, TOGGLE_ALL).rect[0]);

    click(&mut rt, TOGGLE_FILTER);
    assert!(rt.state.sidebar_channel_filter_open);
    assert!(focused(&rt).ends_with(FIELD), "{}", focused(&rt));
    assert_eq!(element(&rt, TOGGLE_FILTER).expanded, Some(true));
    let clear = "sidebar-channel-filter-clear";
    assert_eq!(
        element(&rt, clear).label.as_deref(),
        Some("Close, Filter channels and topics")
    );
    type_text(&mut rt, "p");
    settle(&mut rt);
    assert_eq!(element(&rt, clear).label.as_deref(), Some("Clear filter"));
    press(&mut rt, Key::Backspace);
    settle(&mut rt);
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert!(focused(&rt).ends_with(FIELD), "still there to type in");

    // Both the button and the `×` empty and close it.
    for close in [TOGGLE_FILTER, clear] {
        if !has(&rt, FIELD) {
            click(&mut rt, TOGGLE_FILTER);
        }
        type_text(&mut rt, "pets");
        settle(&mut rt);
        assert_eq!(channels(&rt), [21], "{close}");
        click(&mut rt, close);
        assert_eq!(rt.state.sidebar_channel_filter.text, "", "{close}");
        assert!(!rt.state.sidebar_channel_filter_open, "{close}");
        assert!(!has(&rt, FIELD), "{close}");
        assert_eq!(channels(&rt), [3, 9, 23], "{close}");
        assert!(focused(&rt).ends_with(TOGGLE_FILTER), "{}", focused(&rt));
    }
}

#[test]
fn only_one_filter_is_open_at_a_time() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "channel-filter-3");
    assert_eq!(topic_filter(&rt), Some((GENERAL, "")));
    click(&mut rt, TOGGLE_FILTER);
    assert_eq!(topic_filter(&rt), None);
    assert!(has(&rt, FIELD) && !has(&rt, TOPIC_INPUT));
    type_text(&mut rt, "design");
    settle(&mut rt);
    assert_eq!(channels(&rt), [9]);
    click(&mut rt, "channel-filter-9");
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert!(!has(&rt, FIELD) && has(&rt, "channel-9/channel-topic-filter"));
    assert!(focused(&rt).ends_with(TOPIC_INPUT), "{}", focused(&rt));
    assert_eq!(channels(&rt), [3, 9, 23]);
}

#[test]
fn escape_empties_and_closes_the_channel_filter() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, TOGGLE_FILTER);
    type_text(&mut rt, "pets");
    escape(&mut rt);
    assert_eq!(rt.state.sidebar_channel_filter.text, "");
    assert!(focused(&rt).ends_with(FIELD), "{}", focused(&rt));
    escape(&mut rt);
    assert!(!rt.state.sidebar_channel_filter_open);
    assert!(!has(&rt, FIELD));
    assert_eq!(focused(&rt), "");

    for query in ["pets", ""] {
        click(&mut rt, TOGGLE_FILTER);
        type_text(&mut rt, query);
        click(&mut rt, "composer/body");
        escape(&mut rt);
        assert_eq!(rt.state.sidebar_channel_filter.text, query, "not its own");
        assert!(has(&rt, FIELD));
        click(&mut rt, "conversation-header/heading");
        escape(&mut rt);
        assert_eq!(rt.state.sidebar_channel_filter.text, "");
        assert!(!has(&rt, FIELD), "{query:?}: at once");
    }
}

#[test]
fn a_hidden_sidebar_leaves_escape_to_others() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    for topics in [false, true] {
        click(
            &mut rt,
            if topics {
                "channel-filter-3"
            } else {
                TOGGLE_FILTER
            },
        );
        click(&mut rt, "conversation-header/heading");
        rt.state.sidebar_open = Some(false);
        settle(&mut rt);
        escape(&mut rt);
        assert_eq!(rt.state.sidebar_channel_filter_open, !topics);
        assert_eq!(rt.state.channel_topic_filter.is_some(), topics);
        rt.state.sidebar_open = None;
        settle(&mut rt);
    }
}

#[test]
fn both_filters_belong_to_one_organization() {
    let mut app = demo_channels_app_state();
    let labs = AccountId("labs".to_owned());
    let mut second = app.accounts[0].clone();
    second.id = labs.clone();
    app.accounts[1] = second;
    let mut rt = sized(view_of(&app), TALL);
    for (key, other) in [(TOGGLE_FILTER, labs), ("channel-filter-3", demo())] {
        click(&mut rt, key);
        type_text(&mut rt, "o");
        app.active_account = Some(other);
        sync(&mut rt, &app);
        assert_eq!(rt.state.sidebar_channel_filter.text, "", "{key}");
        assert!(!rt.state.sidebar_channel_filter_open, "{key}");
        assert_eq!(topic_filter(&rt), None, "{key}");
        assert!(!has(&rt, FIELD) && !has(&rt, TOPIC_INPUT), "{key}");
    }
}

#[test]
fn a_channels_magnifying_glass_opens_a_filter_under_it() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "channel-3/header/toggle");
    assert!(topics(&rt, GENERAL).is_empty(), "collapsed");
    let button = element(&rt, "channel-filter-3");
    assert_eq!((button.role, button.expanded), ("button", Some(false)));
    assert_eq!(button.label.as_deref(), Some("Filter topics, #general"));
    assert_eq!(button.help.as_deref(), Some("Filter topics"));
    assert_eq!(button.rect[2..], [24.0, 24.0]);
    assert!(button.path.ends_with("header/channel-filter-3"));
    assert!(button.rect[0] < element(&rt, "channel-actions-3").rect[0]);

    click(&mut rt, "channel-filter-3");
    assert!(focused(&rt).ends_with(TOPIC_INPUT), "{}", focused(&rt));
    assert_eq!(element(&rt, "channel-filter-3").expanded, Some(true));
    assert_eq!(element(&rt, "channel-3/header/toggle").expanded, Some(true));
    let input = element(&rt, TOPIC_INPUT);
    assert_eq!(input.label.as_deref(), Some("Filter topics, #general"));
    assert_eq!(topics(&rt, GENERAL).len(), 5, "to choose from");
    assert_eq!(text_of(&rt, "show-all-topics/text"), "Show all topics (10)");
    assert_eq!(collapsed(&rt, &demo()), [3], "as the user left it");
    let clear = |rt: &Window| element(rt, TOPIC_CLEAR).label.unwrap_or_default();
    assert_eq!(clear(&rt), "Close, #general");

    let design = topics(&rt, DESIGN);
    type_text(&mut rt, "onb");
    settle(&mut rt);
    assert_eq!(clear(&rt), "Clear filter, #general");
    assert_eq!(topics(&rt, GENERAL), ["onboarding notes"]);
    assert_eq!(channels(&rt), [3, 9, 23]);
    assert_eq!(topics(&rt, DESIGN), design, "only that Channel's");

    click(&mut rt, TOPIC_CLEAR);
    assert_eq!(topic_filter(&rt), None);
    assert!(!has(&rt, TOPIC_INPUT));
    let at = focused(&rt);
    assert!(at.ends_with("channel-filter-3"), "{at}");
    assert!(topics(&rt, GENERAL).is_empty(), "collapsed again");

    // The same button closes it, and another Channel's takes it over.
    click(&mut rt, "channel-filter-3");
    type_text(&mut rt, "onb");
    click(&mut rt, "channel-filter-3");
    assert_eq!(topic_filter(&rt), None);
    click(&mut rt, "channel-filter-3");
    type_text(&mut rt, "onb");
    click(&mut rt, "channel-filter-9");
    assert_eq!(topic_filter(&rt), Some((DESIGN, "")));
    assert!(has(&rt, "channel-9/channel-topic-filter"));
    assert!(!has(&rt, "channel-3/channel-topic-filter"));
    assert!(focused(&rt).ends_with(TOPIC_INPUT), "{}", focused(&rt));
    type_text(&mut rt, "x");
    assert_eq!(topic_filter(&rt), Some((DESIGN, "x")));
}

#[test]
fn a_topic_filter_searches_every_topic_of_its_channel() {
    let mut app = with_many_topics();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-filter-3");
    for (query, found) in [
        ("ticket 199", "ticket 199"),
        ("  TICKET 199 ", "ticket 199"),
        ("ANOS", "Años de garantía"),
        ("garnatia", "Años de garantía"),
    ] {
        filter_topics(&mut rt, query);
        assert_eq!(topics(&rt, GENERAL), [found], "{query}");
        assert!(!has(&rt, NO_TOPICS), "{query}");
    }
    filter_topics(&mut rt, "ticket");
    assert_eq!(topics(&rt, GENERAL).len(), 5);
    assert_eq!(
        text_of(&rt, "show-all-topics/text"),
        "Show all topics (199)"
    );
    click(&mut rt, "show-all-topics");
    assert_eq!(topics(&rt, GENERAL).len(), 199);
    rt.state.expanded_all_topics.clear();

    // The open Topic is listed only while it matches.
    let old = ActiveView::Conversation(topic(GENERAL, "ticket 150"));
    app.accounts[0].set_active_view(Some(old));
    sync(&mut rt, &app);
    assert_eq!(topic_filter(&rt), Some((GENERAL, "ticket")), "a poll");
    assert_eq!(
        topics(&rt, GENERAL).last().map(String::as_str),
        Some("ticket 150")
    );
    filter_topics(&mut rt, "garantia");
    assert_eq!(topics(&rt, GENERAL), ["Años de garantía"]);

    filter_topics(&mut rt, "nothing like it");
    assert!(topics(&rt, GENERAL).is_empty());
    assert!(!has(&rt, "channel-3/show-all-topics"));
    let none = element(&rt, NO_TOPICS);
    assert_eq!(
        (none.role, none.text.as_deref()),
        ("status", Some("No topics match."))
    );
    assert_eq!(channels(&rt), [3, 9, 23]);
    assert!(!has(&rt, "channels-no-matches"));
    assert_audit_clean(&rt, "no Topics");
}

#[test]
fn a_topic_filter_puts_typos_last_and_finds_the_unnamed_topic() {
    let mut app = demo_channels_app_state();
    let names = [
        "relaese party",
        "travel",
        "",
        "release checklist",
        "release",
    ];
    let general = summaries(names.into_iter().map(str::to_owned));
    app.accounts[0].apply_topics(GENERAL, general);
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-filter-3");
    filter_topics(&mut rt, "release");
    assert_eq!(
        topics(&rt, GENERAL),
        ["release checklist", "release", "relaese party"]
    );
    filter_topics(&mut rt, "general chat");
    assert_eq!(topics(&rt, GENERAL), ["general chat"]);
    click(&mut rt, "channel-3/topic-2");
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::OpenConversation(topic(GENERAL, ""))]
    );
}

#[test]
fn escape_empties_and_closes_the_topic_filter() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "channel-filter-3");
    type_text(&mut rt, "onb");
    escape(&mut rt);
    assert_eq!(topic_filter(&rt), Some((GENERAL, "")));
    assert!(focused(&rt).ends_with(TOPIC_INPUT), "{}", focused(&rt));
    escape(&mut rt);
    assert_eq!(topic_filter(&rt), None);
    assert_eq!(focused(&rt), "");

    click(&mut rt, "channel-filter-3");
    type_text(&mut rt, "onb");
    click(&mut rt, "composer/body");
    escape(&mut rt);
    assert_eq!(topic_filter(&rt), Some((GENERAL, "onb")), "the composer's");
    click(&mut rt, "conversation-header/heading");
    escape(&mut rt);
    assert_eq!(topic_filter(&rt), None, "at once");
}

#[test]
fn a_topic_filter_holds_the_muted_channels_open() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    let toggle = "muted-channels-toggle";
    click(&mut rt, toggle);
    click(&mut rt, "channel-filter-21");
    click(&mut rt, toggle);
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21], "held");
    rt.state.muted_channels_expanded.clear();
    settle(&mut rt);
    assert_eq!(channels(&rt), [3, 9, 23, 22, 21]);
    assert_eq!(element(&rt, toggle).expanded, Some(true));
    filter_topics(&mut rt, "pets");
    assert_eq!(topics(&rt, RANDOM), ["pets"]);
    click(&mut rt, TOPIC_CLEAR);
    assert_eq!(channels(&rt), [3, 9, 23], "folded again");
}

#[test]
fn muting_a_channel_with_a_topic_filter_keeps_focus_on_it() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-filter-3");
    click(&mut rt, "channel-actions-3");
    click(&mut rt, "channel-menu/toggle-channel-mute");
    if let Some(general) = app.accounts[0].channels.get_mut(&GENERAL) {
        general.muted = true;
    }
    sync(&mut rt, &app);
    assert!(channels(&rt).contains(&3), "held open");
    let at = focused(&rt);
    assert!(at.ends_with("channel-actions-3"), "{at}");
}

#[test]
fn collapsing_closes_the_topic_filter() {
    let mut rt = sized(view_of(&demo_channels_app_state()), TALL);
    click(&mut rt, "channel-filter-3");
    click(&mut rt, "channel-9/header/toggle");
    assert_eq!(topic_filter(&rt), Some((GENERAL, "")), "another Channel");
    click(&mut rt, "channel-3/header/toggle");
    assert_eq!(topic_filter(&rt), None);
    assert!(topics(&rt, GENERAL).is_empty());

    // Expanding the Channel leaves it open.
    click(&mut rt, "channel-filter-3");
    click(&mut rt, "channel-3/header/toggle");
    assert_eq!(topic_filter(&rt), Some((GENERAL, "")));
    assert_eq!(collapsed(&rt, &demo()), [9]);

    assert_eq!(toggle_label(&rt), COLLAPSE);
    click(&mut rt, TOGGLE_ALL);
    assert_eq!(topic_filter(&rt), None);
    assert!(topics(&rt, GENERAL).is_empty());
    click(&mut rt, "channel-filter-3");
    click(&mut rt, TOGGLE_ALL);
    assert_eq!(topic_filter(&rt), Some((GENERAL, "")), "expanding all");
}

#[test]
fn collapsing_all_from_a_filtered_muted_channel_keeps_focus_in_the_list() {
    let mut app = demo_channels_app_state();
    for id in [GENERAL, DESIGN, LEADS] {
        app.accounts[0].apply_topics(id, Vec::new());
    }
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "muted-channels-toggle");
    click(&mut rt, "channel-filter-21");
    click(&mut rt, TOGGLE_ALL);
    assert!(!has(&rt, TOGGLE_ALL), "nothing left to collapse");
    let at = focused(&rt);
    assert!(at.ends_with("muted-channels-toggle"), "{at}");
}

#[test]
fn a_channel_that_goes_away_takes_its_topic_filter_along() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-filter-3");
    for (id, left) in [(DESIGN, Some((GENERAL, ""))), (GENERAL, None)] {
        if let Some(channel) = app.accounts[0].channels.get_mut(&id) {
            channel.subscribed = false;
        }
        sync(&mut rt, &app);
        assert_eq!(topic_filter(&rt), left, "{id:?}");
    }
}

#[test]
fn a_revealed_channel_closes_both_filters() {
    let mut v = view_of(&demo_channels_app_state());
    v.sidebar_channel_filter_open = true;
    v.channel_topic_filter = Some(ChannelTopicFilterState {
        channel_id: GENERAL,
        query: TextEdit::new("onb"),
    });
    assert!(v.reveal_channel(DESIGN).is_some());
    assert!(!v.shows_channel_filter() && v.channel_topic_filter.is_none());
}

#[test]
fn the_filter_buttons_and_the_empty_row_fit_in_every_locale() {
    let app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    for locale in translated_and_english_locales() {
        let mut v = in_locale(&app, locale);
        v.shared.prefs.sidebar_width = Some(180);
        v.channel_topic_filter = Some(ChannelTopicFilterState {
            channel_id: DESIGN,
            query: TextEdit::new("zzzzzzzz"),
        });
        show(&mut rt, v);
        let sidebar = element(&rt, "panes/sidebar").rect;
        for key in [TOGGLE_FILTER, "channel-filter-9"] {
            let button = element(&rt, key);
            assert_eq!(button.rect[2..], [24.0, 24.0], "{locale} {key}");
            assert!(within(button.rect, sidebar), "{locale} {key}");
            assert!(button.help.is_some_and(|help| !help.is_empty()), "{locale}");
        }
        let none = element(&rt, NO_TOPICS);
        assert!(within(none.rect, sidebar), "{locale}: {:?}", none.rect);
        assert!(none.rect[3] < 32.0, "{locale}: one line, {:?}", none.rect);
        assert_eq!(none.help, none.text, "{locale}: the tooltip has all of it");
        if TRANSLATED.contains(locale) {
            assert_ne!(none.text.as_deref(), Some("No topics match."), "{locale}");
        }
        assert_audit_clean(&rt, locale);
    }
}

#[test]
fn a_long_list_of_topics_folds_from_its_end_too() {
    let mut app = with_many_topics();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "show-all-topics");
    assert!(has(&rt, "show-fewer-topics") && has(&rt, "show-fewer-topics-end"));
    let name = |key: &str| element(&rt, key).label.unwrap_or_default();
    assert_ne!(name("show-fewer-topics"), name("show-fewer-topics-end"));
    click(&mut rt, "show-fewer-topics-end");
    assert_eq!(topics(&rt, GENERAL).len(), 5);
    assert!(!has(&rt, "show-fewer-topics-end"));

    // A short list has the one button.
    app.accounts[0].apply_topics(GENERAL, summaries((0..10).map(|i| format!("t {i}"))));
    sync(&mut rt, &app);
    click(&mut rt, "show-all-topics");
    assert!(has(&rt, "show-fewer-topics") && !has(&rt, "show-fewer-topics-end"));
}

#[test]
fn show_fewer_takes_the_place_of_show_all_among_topics_that_stay() {
    let mut app = demo_channels_app_state();
    let ninth = app.accounts[0].topics[&GENERAL][8].name.clone();
    app.accounts[0].set_active_view(Some(ActiveView::Conversation(topic(GENERAL, &ninth))));
    let mut rt = sized(view_of(&app), TALL);
    let top = |rt: &Window, key: &str| element(rt, key).rect[1];
    let was = top(&rt, "channel-3/show-all-topics");
    click(&mut rt, "show-all-topics");
    assert_eq!(top(&rt, "channel-3/show-fewer-topics"), was);
}

#[test]
fn a_long_muted_section_folds_from_its_end() {
    let mut app = demo_channels_app_state();
    let random = ChannelId(21);
    app.accounts[0].apply_topics(random, summaries((0..30).map(|i| format!("t {i}"))));
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "muted-channels-toggle");
    assert!(!has(&rt, "hide-muted-channels"), "a short section");
    click(&mut rt, "channel-21/show-all-topics");
    click(&mut rt, "hide-muted-channels");
    assert!(!has(&rt, "channel-21") && !has(&rt, "hide-muted-channels"));
}

#[test]
fn channel_customize_popover_changes_color_and_emoji_and_clears() {
    let app = demo_channels_app_state();
    let account_id = app.accounts[0].id.clone();
    let mut rt = sized(view_of(&app), TALL);

    // Initially, general shows neither a color dot nor a custom emoji.
    assert!(!has(&rt, "channel-3/header/open/color"));
    assert!(!has(&rt, "channel-3/header/open/channel-emoji"));

    // Open Channel menu -> Customize channel.
    click(&mut rt, "channel-actions-3");
    click(&mut rt, "channel-menu/customize-channel");
    assert_eq!(
        rt.state.channel_customize(),
        Some(crate::ChannelCustomizeState {
            channel_id: GENERAL,
            emoji_category: 0,
        })
    );
    assert_audit_clean(&rt, "channel customize popover");

    // Pick a color swatch -> emits UiAction::SetChannelColor.
    click(&mut rt, "channel-color-5");
    let actions = crate::intent::test_support::ui_actions(&rt.state);
    assert!(
        actions.contains(&zmodel::UiAction::SetChannelColor {
            channel_id: GENERAL,
            color: crate::channel_list::CHANNEL_COLOR_PALETTE[5].to_owned(),
        }),
        "{actions:?}"
    );

    // Switch to the Work emoji category (index 2) and pick an emoji (index 4 = 🚀).
    click(&mut rt, "channel-emoji-cat-2");
    assert_eq!(
        rt.state.channel_customize().map(|c| c.emoji_category),
        Some(2)
    );
    click(&mut rt, "channel-emoji-4");
    assert_eq!(
        rt.state.shared.prefs.channel_emoji(&account_id, GENERAL),
        Some("🚀")
    );
    // Sidebar now renders the representative emoji.
    assert!(has(&rt, "channel-3/header/open/channel-emoji"));
    assert!(!has(&rt, "channel-3/header/open/color"));
    assert!(has(&rt, "channel-emoji-clear"));

    // Clear the emoji -> only the name is left and the Clear button disappears.
    click(&mut rt, "channel-emoji-clear");
    assert_eq!(
        rt.state.shared.prefs.channel_emoji(&account_id, GENERAL),
        None
    );
    assert!(!has(&rt, "channel-3/header/open/channel-emoji"));
    assert!(!has(&rt, "channel-3/header/open/color"));
    assert!(!has(&rt, "channel-emoji-clear"));

    // Escape closes the popover and returns focus to the Channel's menu button.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert_eq!(rt.state.channel_customize(), None);
    assert!(
        focused(&rt).ends_with("channel-actions-3"),
        "{}",
        focused(&rt)
    );

    // A Channel whose color is outside the 24-color palette shows an extra selected swatch.
    if let Some(ch) = rt
        .state
        .sidebar
        .channels
        .iter_mut()
        .find(|c| c.id == GENERAL)
    {
        ch.color = Some("#123456".to_owned());
    }
    rt.state
        .open_overlay(crate::ActiveOverlay::ChannelCustomize(
            crate::ChannelCustomizeState {
                channel_id: GENERAL,
                emoji_category: 0,
            },
        ));
    settle(&mut rt);
    assert!(has(&rt, "channel-color-current"));
    assert!(has(&rt, "channel-color-current/check"));
    assert_eq!(
        element(&rt, "channel-color-current").label.as_deref(),
        Some("#123456")
    );
}

#[test]
fn channel_indicator_style_starts_plain_and_switches_to_dot_and_colored_name() {
    let app = demo_channels_app_state();
    let account_id = app.accounts[0].id.clone();
    let mut rt = sized(view_of(&app), TALL);

    // Default style is Plain: the name alone, in the color of other text.
    assert_eq!(
        rt.state.shared.prefs.channel_indicator_style,
        ChannelIndicatorStyle::Plain
    );
    let p = crate::theme::palette(crate::ThemePreset::Default, true);
    assert_eq!(markers(&rt, GENERAL), [""; 0]);
    assert_eq!(
        element(&rt, "channel-3/header/open/name").text_color,
        Some(p.text)
    );
    assert_eq!(
        element(&rt, "channel-3/header").effective_fill,
        Some(p.row_sidebar)
    );

    rt.state
        .open_settings_at(crate::settings::SettingsSection::Appearance);
    settle(&mut rt);
    assert!(checked(&rt, "Text only") && !checked(&rt, "Color dot"));
    click(&mut rt, "channel-indicator-dot");
    rt.state.close_settings();
    settle(&mut rt);
    assert_eq!(markers(&rt, GENERAL), ["color"]);
    let dot_color = crate::channel_list::channel_name_color(
        false,
        Some("#76ce90"),
        ChannelIndicatorStyle::Dot,
        &p,
    );
    assert_eq!(dot_color, p.text);

    // Open Settings -> Appearance and select Colored channel name.
    rt.state
        .open_settings_at(crate::settings::SettingsSection::Appearance);
    settle(&mut rt);
    click(&mut rt, "channel-indicator-colored-name");
    assert_eq!(
        rt.state.shared.prefs.channel_indicator_style,
        ChannelIndicatorStyle::ColoredName
    );
    rt.state.close_settings();
    settle(&mut rt);

    // Dot is gone in ColoredName mode and the Channel name color tints away from default text
    // while muted Channels remain subdued.
    assert!(!has(&rt, "channel-3/header/open/color"));
    assert!(!has(&rt, "channel-3/header/open/channel-emoji"));
    let colored = crate::channel_list::channel_name_color(
        false,
        Some("#76ce90"),
        ChannelIndicatorStyle::ColoredName,
        &p,
    );
    assert_ne!(colored, p.text);
    assert_eq!(
        crate::channel_list::channel_name_color(
            true,
            Some("#76ce90"),
            ChannelIndicatorStyle::ColoredName,
            &p,
        ),
        p.text_faint
    );
    assert_audit_clean(&rt, "colored channel name mode");

    // Adding a custom emoji still shows the emoji alongside the colored name.
    rt.state
        .set_channel_emoji(account_id, GENERAL, Some("🏠".to_owned()));
    settle(&mut rt);
    assert!(has(&rt, "channel-3/header/open/channel-emoji"));
    assert!(!has(&rt, "channel-3/header/open/color"));
    assert_audit_clean(&rt, "colored channel name mode with emoji");
}

#[test]
fn each_indicator_style_draws_its_marker_and_a_channel_can_override_it() {
    use ChannelIndicatorStyle::{Card, ColoredName, Dot, Plain, Square};
    let app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    for (style, drawn) in [
        (Plain, None),
        (Dot, Some("color")),
        (Square, Some("color-square")),
        (ColoredName, None),
        (Card, None),
    ] {
        for (marker, expected) in [
            (ChannelMarker::Default, drawn),
            (ChannelMarker::Dot, Some("color")),
            (ChannelMarker::Square, Some("color-square")),
            (ChannelMarker::Diamond, Some("color-diamond")),
            (ChannelMarker::Hash, Some("color-hash")),
            (ChannelMarker::None, None),
        ] {
            let what = format!("{style:?} {marker:?}");
            let mut v = in_style(&app, style);
            v.set_channel_marker(demo(), GENERAL, marker);
            show(&mut rt, v);
            assert_eq!(
                markers(&rt, GENERAL),
                Vec::from_iter(expected.map(str::to_owned)),
                "{what}"
            );
            // The override is for one Channel.
            assert_eq!(
                markers(&rt, DESIGN),
                Vec::from_iter(drawn.map(str::to_owned)),
                "{what}"
            );
            // The hash marker is not followed by another one.
            let name = element(&rt, "channel-3/header/open/name");
            let shown = if marker == ChannelMarker::Hash {
                "general"
            } else {
                "#general"
            };
            assert_eq!(name.text.as_deref(), Some(shown), "{what}");
            let label = element(&rt, "channel-3/header/open").label;
            assert!(
                label.is_some_and(|label| label.starts_with("#general")),
                "{what}"
            );
            if let Some(key) = expected {
                let shape = element(&rt, &format!("channel-3/header/open/{key}")).rect;
                assert!(
                    shape[0] + shape[2] <= name.rect[0],
                    "{what}: {shape:?} over {:?}",
                    name.rect
                );
            }
            assert_audit_clean(&rt, &what);
        }
        let mut v = in_style(&app, style);
        v.set_channel_emoji(demo(), GENERAL, Some("🏠".to_owned()));
        show(&mut rt, v);
        assert_eq!(markers(&rt, GENERAL), ["channel-emoji"], "{style:?}");
    }
}

#[test]
fn a_card_holds_the_channel_and_its_topics_collapsed_and_expanded() {
    let app = demo_channels_app_state();
    let mut rt = sized(in_style(&app, ChannelIndicatorStyle::Card), TALL);
    let p = palette(ThemePreset::Default, true);
    let color = |rt: &Window, id: ChannelId| {
        let channel = rt.state.sidebar.channels.iter().find(|c| c.id == id);
        channel.and_then(|c| parse_hex_color(c.color.as_deref()?))
    };
    let alpha = |rt: &Window, key: &str| element(rt, key).effective_fill.map_or(0.0, |c| c.a);

    // Away from the rows, which would be drawn hovered.
    rt.pointer_leave();
    settle(&mut rt);
    let card = ChannelCard::new(color(&rt, GENERAL), false, &p);
    let whole = element(&rt, "channel-3");
    assert!(whole.radius > 0.0 && whole.border_color.is_some());
    assert_eq!(whole.effective_fill, Some(card.fill));
    assert_eq!(
        element(&rt, "channel-3/header").effective_fill,
        Some(card.header.row_sidebar)
    );
    assert!(
        alpha(&rt, "channel-3/header") > alpha(&rt, "channel-3"),
        "the header is more opaque than what is behind the Topics"
    );
    let rows = topics(&rt, GENERAL);
    assert!(!rows.is_empty());
    for i in 0..rows.len() {
        let row = element(&rt, &format!("channel-3/topic-{i}"));
        assert!(within(row.rect, whole.rect), "{i}: {:?}", row.rect);
        let fill = row.effective_fill.map_or(0.0, |c| c.a);
        let active = rt
            .state
            .sidebar
            .channels
            .iter()
            .any(|c| c.id == GENERAL && c.topics.get(i).is_some_and(|topic| topic.active));
        // The card shows through every row but the active one.
        assert_eq!(fill, if active { 1.0 } else { 0.0 }, "{i}");
    }
    let next = element(&rt, "channel-9").rect;
    assert!(
        next[1] > whole.rect[1] + whole.rect[3],
        "the cards are apart"
    );
    assert_audit_clean(&rt, "expanded cards");

    // Collapsed, the card is only its header.
    click(&mut rt, "channel-3/header/toggle");
    rt.pointer_leave();
    settle(&mut rt);
    assert!(topics(&rt, GENERAL).is_empty());
    let (whole, header) = (element(&rt, "channel-3"), element(&rt, "channel-3/header"));
    assert!(within(header.rect, whole.rect));
    assert_eq!(whole.rect[3], header.rect[3] + 2.0, "the border around it");
    assert_eq!(header.effective_fill, Some(card.header.row_sidebar));
    assert_audit_clean(&rt, "a collapsed card");

    // A muted Channel has a fainter card and a fainter name.
    click(&mut rt, "muted-channels-toggle");
    rt.pointer_leave();
    settle(&mut rt);
    let full = ChannelCard::new(color(&rt, RANDOM), false, &p);
    assert!(alpha(&rt, "channel-21") < full.fill.a);
    assert!(alpha(&rt, "channel-21/header") < full.header.row_sidebar.a);
    let name = element(&rt, "channel-21/header/open/name").text_color;
    assert_ne!(name, Some(p.text));
    assert_audit_clean(&rt, "muted cards");
}

#[test]
fn hovered_and_active_rows_stand_out_on_a_card() {
    let mut app = demo_channels_app_state();
    let first = app.accounts[0].topics[&GENERAL][0].name.clone();
    app.accounts[0].set_active_view(Some(ActiveView::Conversation(topic(GENERAL, &first))));
    let mut rt = sized(in_style(&app, ChannelIndicatorStyle::Card), TALL);
    let p = palette(ThemePreset::Default, true);
    let active = element(&rt, "channel-3/topic-0");
    assert_eq!(active.effective_fill.map(|c| c.a), Some(1.0));
    assert!(active.border_color.is_some(), "the edge");
    assert_eq!(
        element(&rt, "channel-3/topic-0/name").text_color,
        Some(p.text)
    );
    for key in ["channel-3/topic-1", "channel-3/header/open"] {
        let [x, y, w, h] = element(&rt, key).rect;
        let row = key.trim_end_matches("/open");
        rt.pointer_leave();
        settle(&mut rt);
        let rest = element(&rt, row).effective_fill;
        rt.pointer_move(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        assert_ne!(element(&rt, row).effective_fill, rest, "{row}");
    }
}

#[test]
fn the_customize_popover_picks_a_shape_or_an_emoji() {
    let app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    click(&mut rt, "channel-actions-3");
    click(&mut rt, "channel-menu/customize-channel");
    let chosen = |rt: &Window| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.fill.a > 0.0)
            .filter_map(|e| e.key)
            .filter(|key| key.starts_with("channel-marker-"))
            .collect()
    };
    assert_eq!(chosen(&rt), ["channel-marker-default"]);
    for (key, marker, drawn) in [
        ("channel-marker-dot", ChannelMarker::Dot, "color"),
        (
            "channel-marker-square",
            ChannelMarker::Square,
            "color-square",
        ),
        (
            "channel-marker-diamond",
            ChannelMarker::Diamond,
            "color-diamond",
        ),
        ("channel-marker-hash", ChannelMarker::Hash, "color-hash"),
    ] {
        click(&mut rt, key);
        let prefs = &rt.state.shared.prefs;
        assert_eq!(prefs.channel_marker(&demo(), GENERAL), marker);
        assert_eq!(chosen(&rt), [key]);
        assert_eq!(markers(&rt, GENERAL), [drawn]);
    }
    // An emoji takes the place of the shape, and a shape that of the emoji.
    click(&mut rt, "channel-emoji-0");
    assert_eq!(chosen(&rt), [""; 0]);
    assert_eq!(markers(&rt, GENERAL), ["channel-emoji"]);
    assert!(rt.state.shared.prefs.channel_markers.is_empty());
    click(&mut rt, "channel-marker-none");
    assert_eq!(chosen(&rt), ["channel-marker-none"]);
    assert_eq!(markers(&rt, GENERAL), [""; 0]);
    assert!(rt.state.shared.prefs.channel_emojis.is_empty());
    click(&mut rt, "channel-emoji-0");
    click(&mut rt, "channel-marker-default");
    assert_eq!(chosen(&rt), ["channel-marker-default"]);
    assert!(rt.state.shared.prefs.channel_emojis.is_empty());
    assert!(rt.state.shared.prefs.channel_markers.is_empty());
}

#[test]
fn the_customize_popover_fits_in_every_locale() {
    let app = demo_channels_app_state();
    for size in [SHORT, TILED, (380.0, 508.0)] {
        let mut rt = sized(view_of(&app), size);
        for locale in translated_and_english_locales() {
            let mut v = in_locale(&app, locale);
            v.sidebar_open = Some(true);
            v.open_overlay(crate::ActiveOverlay::ChannelCustomize(
                ChannelCustomizeState {
                    channel_id: GENERAL,
                    emoji_category: 0,
                },
            ));
            show(&mut rt, v);
            let what = format!("{size:?} {locale}");
            let popover = element(&rt, "channel-customize").rect;
            assert!(
                within(popover, [0.0, 0.0, size.0, size.1]),
                "{what}: {popover:?}"
            );
            let parts = ["channel-customize-header", "channel-customize-body"];
            assert_apart(&rt, &what, popover, &parts);
            // The sections can be taller than the window leaves room for, and then they scroll.
            let column = [popover[0], -1000.0, popover[2], 3000.0];
            let sections = [
                "channel-color-section",
                "channel-marker-section",
                "channel-emoji-section",
            ];
            assert_apart(&rt, &what, column, &sections);
            let shapes = [
                "channel-marker-default",
                "channel-marker-dot",
                "channel-marker-square",
                "channel-marker-diamond",
                "channel-marker-hash",
                "channel-marker-none",
            ];
            assert_apart(&rt, &what, column, &shapes);
            assert_audit_clean(&rt, &what);
            let body = element(&rt, "channel-customize-body").rect;
            rt.wheel(body[0] + 20.0, body[1] + body[3] / 2.0, -10_000.0);
            settle(&mut rt);
            let last = element(&rt, "channel-emoji-grid").rect;
            assert!(within(last, body), "{what}: {last:?} in {body:?}");
            scroll_to_top(&mut rt, "channel-customize-body");
        }
    }
}
