//! The view of a Channel: how it is opened from the sidebar and from a Topic, what it lists, and
//! what can be done from it.

use rune::{Cursor, Key, Runtime};
use zmodel::{
    ActiveView, AppState, ChannelId, ConnectionState, ConversationKey, UiAction, VisibilityPolicy,
};

use crate::channel_view::topic_key;
use crate::daily_driver_tests::{
    TALL, click, has, in_locale, sync, text_of, topic, topics, view_of,
};
use crate::i18n::translated_and_english_locales;
use crate::intent::test_support::drain_ui_actions;
use crate::layout_tests::{
    NARROW, SHORT, TILED, assert_audit_clean, element, press, resize, settle, show, sized,
    type_text, within,
};
use crate::state::MESSAGE_LIST;
use crate::theme::{COMPACT_TOPIC_NAME_DEFAULT, COMPACT_TOPIC_NAME_MIN_WIDTH, dark};
use crate::{
    ComposerMode, EmojiPickerTarget, PiluzViewState, demo_channel_view_app_state,
    demo_channels_app_state,
};

type Window = Runtime<PiluzViewState>;

const GENERAL: ChannelId = ChannelId(3);
const DESIGN: ChannelId = ChannelId(9);
/// The name of `GENERAL` in the header of one of its Topics.
const CRUMB: &str = "heading/crumbs/open-channel";

/// Opens `view` in the model, as the host does with what the window asked for.
fn open(app: &mut AppState, view: ActiveView) {
    app.accounts[0].set_active_view(Some(view));
}

/// The Topics listed in the main pane, top first.
fn listed(rt: &Window) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.ends_with("/open-topic/name"))
        .filter_map(|e| e.text)
        .collect()
}

/// Every text under the Topic `name` in the main pane.
fn under(rt: &Window, name: &str) -> String {
    let row = format!("/topic-rows/topic-{name}/");
    let texts = rt.elements().into_iter().filter(|e| e.path.contains(&row));
    texts.filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

fn opened(rt: &mut Window) -> Vec<ActiveView> {
    drain_ui_actions(&mut rt.state)
        .into_iter()
        .filter_map(|action| match action {
            UiAction::OpenView(view) => Some(view),
            UiAction::OpenConversation(key) => Some(ActiveView::for_conversation(key)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_channel_name_in_the_sidebar_opens_the_channel_and_the_chevron_folds_it() {
    let mut app = demo_channels_app_state();
    let mut rt = sized(view_of(&app), TALL);
    let before = topics(&rt, GENERAL);
    assert!(!before.is_empty());

    click(&mut rt, "channel-3/header/open");
    assert_eq!(opened(&mut rt), [ActiveView::Channel(GENERAL)]);
    assert_eq!(topics(&rt, GENERAL), before, "still unfolded");
    open(&mut app, ActiveView::Channel(GENERAL));
    sync(&mut rt, &app);
    assert_eq!(text_of(&rt, "heading/title"), "#general");
    assert_eq!(element(&rt, "channel-3/header").fill, dark().raised);
    assert_eq!(element(&rt, "channel-9/header").fill, dark().sidebar);

    click(&mut rt, "channel-3/header/toggle");
    assert!(topics(&rt, GENERAL).is_empty());
    assert!(opened(&mut rt).is_empty());
    assert_eq!(rt.state.active_view, Some(ActiveView::Channel(GENERAL)));
}

#[test]
fn the_channel_name_over_a_topic_goes_back_to_the_channel() {
    let mut app = demo_channel_view_app_state();
    open(
        &mut app,
        ActiveView::Conversation(topic(GENERAL, "metrics dashboard")),
    );
    let mut rt = sized(view_of(&app), SHORT);
    assert_eq!(text_of(&rt, &format!("{CRUMB}/name")), "#general");
    assert_eq!(text_of(&rt, "heading/crumbs/title"), "› metrics dashboard");
    click(&mut rt, CRUMB);
    assert_eq!(opened(&mut rt), [ActiveView::Channel(GENERAL)]);

    open(&mut app, ActiveView::Channel(GENERAL));
    sync(&mut rt, &app);
    assert!(!has(&rt, CRUMB));
    // As the host does after a poll.
    rt.update(|s, tx| {
        if let Some(row) = s.take_frame_commands().reveal_row {
            tx.scroll_into_view_in(MESSAGE_LIST, row);
        }
    });
    settle(&mut rt);
    // It ends up at the Topic that was read, below the ones that fill the window.
    let list = element(&rt, "/messages").rect;
    let came_from = element(&rt, "topic-metrics dashboard/open-topic").rect;
    assert!(within(came_from, list), "{came_from:?} in {list:?}");

    // Direct Messages have no Channel to go to, and neither has a Topic of one the user left.
    if let Some(channel) = app.accounts[0].channels.get_mut(&GENERAL) {
        channel.subscribed = false;
    }
    open(&mut app, ActiveView::Conversation(topic(GENERAL, "hiring")));
    sync(&mut rt, &app);
    assert!(!has(&rt, CRUMB));
    assert_eq!(text_of(&rt, "heading/title"), "#general › hiring");
}

#[test]
fn every_topic_is_listed_with_its_first_message() {
    let mut app = demo_channel_view_app_state();
    let mut rt = sized(view_of(&app), (1024.0, 4000.0));
    let names: Vec<String> = app.accounts[0].topics[&GENERAL]
        .iter()
        .map(|t| t.name.clone())
        .collect();
    assert!(names.len() > 5, "more than the sidebar previews");
    assert_eq!(listed(&rt), names, "in the order of the sidebar");
    let hiring = under(&rt, "hiring");
    assert!(hiring.contains("Two candidates this week."), "{hiring}");
    assert!(hiring.contains("Hamlet Prince"), "{hiring}");
    assert!(under(&rt, "travel").contains("No messages"));
    assert!(!has(&rt, "/composer"), "a reply needs a Topic");

    // A long message is cut, a short one is not padded to the same height.
    let start = |name: &str, rt: &Window| {
        let row = format!("/topic-{name}/");
        let found = rt
            .elements()
            .into_iter()
            .find(|e| e.path.contains(&row) && e.path.ends_with("/start"));
        found.map(|e| e.rect[3])
    };
    assert_eq!(start("release checklist", &rt), Some(240.0));
    assert!(start("hiring", &rt).is_some_and(|h| h < 60.0));

    click(&mut rt, "topic-hiring/open-topic");
    let hiring = ActiveView::Conversation(topic(GENERAL, "hiring"));
    assert_eq!(opened(&mut rt), [hiring]);

    // Clicking on the message preview or on an empty Topic's note opens the Topic too.
    let preview = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.contains("/topic-hiring/") && e.path.ends_with("/start"))
        .map(|e| e.path);
    assert!(preview.is_some());
    if let Some(path) = preview {
        click(&mut rt, &path);
        assert_eq!(
            opened(&mut rt),
            [ActiveView::Conversation(topic(GENERAL, "hiring"))]
        );
    }
    click(&mut rt, "topic-travel/start-note");
    assert_eq!(
        opened(&mut rt),
        [ActiveView::Conversation(topic(GENERAL, "travel"))]
    );

    // A muted Topic shows no count.
    let acct = &mut app.accounts[0];
    let unread = |rt: &Window| rt.state.conversation.topics.iter().map(|t| t.unread).sum();
    let before: usize = unread(&rt);
    assert!(before > 0);
    for name in &names {
        acct.unread
            .set_topic_policy(GENERAL, name, VisibilityPolicy::Muted);
    }
    sync(&mut rt, &app);
    assert_eq!(unread(&rt), 0);
}

#[test]
fn only_the_topics_on_screen_are_asked_for_and_none_is_marked_read() {
    let mut app = demo_channel_view_app_state();
    app.accounts[0].topic_starts = zmodel::TopicStarts::default();
    app.accounts[0].set_active_view(None);
    zmodel::reduce(
        &mut app,
        zmodel::ModelInput::Ui(UiAction::OpenView(ActiveView::Channel(GENERAL))),
    );
    let mut rt = sized(view_of(&app), (1024.0, 300.0));
    let wanted = |rt: &Window| match rt.state.topic_starts_wanted() {
        Some(UiAction::LoadTopicStarts { channel_id, topics }) => {
            assert_eq!(channel_id, GENERAL);
            topics
        }
        _ => Vec::new(),
    };
    let all = rt.state.conversation.topics.len();
    let first = wanted(&rt);
    assert!(!first.is_empty() && first.len() < all, "{first:?}");
    assert_eq!(first[0], rt.state.conversation.topics[0].topic);
    let shown = under(&rt, &first[0].to_lowercase());
    assert!(shown.contains("Loading"), "{shown}");

    let list = element(&rt, "/messages").rect;
    let (x, y) = (list[0] + list[2] / 2.0, list[1] + list[3] / 2.0);
    rt.pointer_move(x, y);
    for _ in 0..20 {
        rt.wheel(x, y, -120.0);
        settle(&mut rt);
    }
    let last = wanted(&rt);
    assert_eq!(
        last.last(),
        rt.state.conversation.topics.last().map(|t| &t.topic)
    );
    assert!(!last.contains(&first[0]), "{last:?}");
    assert!(rt.state.drain_seen_messages().is_empty());

    app.accounts[0].connection = ConnectionState::Offline;
    sync(&mut rt, &app);
    assert!(rt.state.topic_starts_wanted().is_none());
}

#[test]
fn a_loaded_first_message_is_not_marked_read() {
    let mut rt = sized(view_of(&demo_channel_view_app_state()), TALL);
    settle(&mut rt);
    assert!(rt.state.drain_seen_messages().is_empty());
}

#[test]
fn keys_move_between_topics_and_open_one() {
    let mut rt = sized(view_of(&demo_channel_view_app_state()), SHORT);
    let conversation = |rt: &Window| {
        let v = &rt.state;
        let at = v.selected_message_index?;
        Some(v.conversation.messages.get(at)?.conversation.clone())
    };
    press(&mut rt, Key::Text("j".to_owned()));
    settle(&mut rt);
    let first = conversation(&rt);
    assert!(first.is_some());
    press(&mut rt, Key::Text("j".to_owned()));
    settle(&mut rt);
    let Some(ConversationKey::ChannelTopic { channel_id, topic }) = conversation(&rt) else {
        panic!("no message is selected");
    };
    assert_ne!(first, conversation(&rt));
    let list = element(&rt, "/messages").rect;
    let row = element(&rt, &format!("topic-{topic}/open-topic")).rect;
    assert!(within(row, list), "{row:?} in {list:?}");

    press(&mut rt, Key::Text("r".to_owned()));
    let key = ConversationKey::ChannelTopic { channel_id, topic };
    assert_eq!(opened(&mut rt), [ActiveView::Conversation(key.clone())]);

    for open_key in [Key::Text("l".to_owned()), Key::Right, Key::Enter] {
        press(&mut rt, open_key.clone());
        assert_eq!(
            opened(&mut rt),
            [ActiveView::Conversation(key.clone())],
            "{open_key:?}"
        );
    }

    // Back to the Channel from inside a Topic, with `h` or Left arrow.
    let mut app = demo_channel_view_app_state();
    open(&mut app, ActiveView::Conversation(key.clone()));
    let mut rt = sized(view_of(&app), SHORT);
    for back_key in [Key::Text("h".to_owned()), Key::Left] {
        press(&mut rt, back_key.clone());
        assert_eq!(
            opened(&mut rt),
            [ActiveView::Channel(channel_id)],
            "{back_key:?}"
        );
    }

    // Returning to the Channel keeps that Topic selected so `l` re-opens it.
    open(&mut app, ActiveView::Channel(channel_id));
    sync(&mut rt, &app);
    press(&mut rt, Key::Text("l".to_owned()));
    assert_eq!(opened(&mut rt), [ActiveView::Conversation(key)]);

    // Leaving the Channel turns the shortcut off, like the breadcrumb.
    if let Some(channel) = app.accounts[0].channels.get_mut(&channel_id) {
        channel.subscribed = false;
    }
    sync(&mut rt, &app);
    press(&mut rt, Key::Text("h".to_owned()));
    press(&mut rt, Key::Left);
    assert!(opened(&mut rt).is_empty());
}

#[test]
fn the_header_starts_a_topic_and_marks_the_channel_read() {
    let mut app = demo_channel_view_app_state();
    let mut rt = sized(view_of(&app), SHORT);
    click(&mut rt, "conversation-header/mark-read");
    let read = UiAction::MarkChannelRead(GENERAL);
    assert_eq!(drain_ui_actions(&mut rt.state), [read]);

    click(&mut rt, "conversation-header/new-topic-here");
    assert!(matches!(
        rt.state.composer.mode,
        Some(ComposerMode::NewTopic { channel_id, .. }) if channel_id == GENERAL
    ));
    type_text(&mut rt, "launch");
    assert_eq!(rt.state.composer.new_topic.text, "launch");

    app.accounts[0].unread = Default::default();
    let mut rt = sized(view_of(&app), SHORT);
    assert!(!has(&rt, "conversation-header/mark-read"));
    press(&mut rt, Key::Text("c".to_owned()));
    settle(&mut rt);
    assert!(has(&rt, "composer/new-topic-row"));
}

#[test]
fn a_view_without_topics_says_why() {
    let mut app = demo_channel_view_app_state();
    app.accounts[0].topics.remove(&GENERAL);
    let mut rt = sized(view_of(&app), SHORT);
    assert!(has(&rt, "/channel-loading"));
    app.accounts[0].topics.insert(GENERAL, Vec::new());
    sync(&mut rt, &app);
    assert!(has(&rt, "/channel-empty"));
    assert_audit_clean(&rt, "no topics");
    if let Some(channel) = app.accounts[0].channels.get_mut(&GENERAL) {
        channel.subscribed = false;
    }
    sync(&mut rt, &app);
    assert!(has(&rt, "/channel-not-joined"));
    assert!(!has(&rt, "conversation-header/new-topic-here"));
}

#[test]
fn the_view_fits_small_windows_and_passes_the_audit_in_every_language() {
    let app = demo_channel_view_app_state();
    let mut in_topic = app.clone();
    open(
        &mut in_topic,
        ActiveView::Conversation(topic(
            DESIGN,
            "a topic with a rather long name, to be cut short",
        )),
    );
    for size in [SHORT, NARROW, TILED] {
        let mut rt = sized(view_of(&app), size);
        for locale in translated_and_english_locales() {
            for (app, what) in [(&app, "channel"), (&in_topic, "topic")] {
                show(&mut rt, in_locale(app, locale));
                let what = format!("{what} {locale} {size:?}");
                assert_audit_clean(&rt, &what);
                let window = [0.0, 0.0, size.0, size.1];
                for e in rt.elements() {
                    let shown = !e.exiting && e.path.contains("/heading/");
                    assert!(!shown || within(e.rect, window), "{what}: {}", e.path);
                }
            }
        }
    }
}

#[test]
fn the_compact_list_has_one_line_for_each_topic() {
    let mut app = demo_channel_view_app_state();
    open(&mut app, ActiveView::Channel(GENERAL));
    let mut rt = sized(view_of(&app), TALL);
    let row = "topic-rows/topic-metrics dashboard";
    let classic = element(&rt, row).rect[3];

    click(&mut rt, "compact-topics");
    assert!(rt.state.shared.prefs.compact_topics);
    assert_eq!(element(&rt, row).rect[3], 36.0);
    assert!(classic > 36.0, "{classic}");
    let line = text_of(&rt, "topic-metrics dashboard/preview");
    assert!(line.contains(": "), "who, then what: {line}");
    assert_audit_clean(&rt, "compact");

    click(&mut rt, row);
    assert_eq!(
        opened(&mut rt),
        [ActiveView::for_conversation(topic(
            GENERAL,
            "metrics dashboard"
        ))]
    );
    click(&mut rt, "compact-topics");
    assert_eq!(element(&rt, row).rect[3], classic);
}

/// The compact list of `GENERAL`, as the window has it after "Compact" is pressed.
fn compact(app: &mut AppState, size: (f32, f32)) -> Window {
    open(app, ActiveView::Channel(GENERAL));
    let mut rt = sized(view_of(app), size);
    click(&mut rt, "compact-topics");
    rt
}

#[test]
fn the_compact_list_shows_the_selection_and_acts_on_no_hidden_message() {
    let mut app = demo_channel_view_app_state();
    let mut rt = compact(&mut app, TALL);
    press(&mut rt, Key::Text("j".to_owned()));
    let at = rt.state.selected_message_index;
    let selected = at.and_then(|i| rt.state.conversation.messages.get(i));
    let Some(ConversationKey::ChannelTopic { topic: name, .. }) =
        selected.map(|m| m.conversation.clone())
    else {
        panic!("j selects a Topic");
    };
    let row = format!("topic-rows/{}", topic_key(&name));
    let other = "topic-rows/topic-hiring";
    assert_ne!(row, other);
    assert_ne!(
        element(&rt, &row).fill,
        element(&rt, other).fill,
        "highlighted"
    );
    drain_ui_actions(&mut rt.state);
    for key in ["s", "e", "+", ">"] {
        press(&mut rt, Key::Text(key.to_owned()));
    }
    assert!(drain_ui_actions(&mut rt.state).is_empty());
    assert!(rt.state.emoji_picker.is_none());
    press(&mut rt, Key::Text("l".to_owned()));
    assert_eq!(
        opened(&mut rt),
        [ActiveView::for_conversation(topic(GENERAL, &name))]
    );
}

#[test]
fn a_compact_preview_keeps_a_spoiler_closed() {
    let mut app = demo_channel_view_app_state();
    open(&mut app, ActiveView::Channel(GENERAL));
    let name = "metrics dashboard";
    let zmodel::TopicStart::Message(message) = app.accounts[0].topic_starts.get(GENERAL, name)
    else {
        panic!("the demo has its first message");
    };
    let mut message = message.clone();
    message.body = std::sync::Arc::new(zrender::parse_zulip_html(
        "<div class=\"spoiler-block\"><div class=\"spoiler-header\"><p>Ending</p></div>\
         <div class=\"spoiler-content\" aria-hidden=\"true\"><p>The butler did it</p></div></div>",
        "",
    ));
    app.accounts[0]
        .topic_starts
        .set(GENERAL, name, Some(message));
    let rt = compact(&mut app, TALL);
    let row = format!("topic-rows/topic-{name}");
    let line = text_of(&rt, &format!("topic-{name}/preview"));
    let label = element(&rt, &row).label.unwrap_or_default();
    assert!(line.ends_with(": Ending"), "{line}");
    assert!(
        label.contains("Ending") && !label.contains("butler"),
        "{label}"
    );
}

#[test]
fn switching_the_topic_list_keeps_its_place() {
    let mut app = demo_channel_view_app_state();
    let names = (0..80).map(|i| format!("ticket {i}"));
    let topics = names.zip(0u32..).map(|(name, i)| zmodel::TopicSummary {
        name,
        max_message_id: zmodel::MessageId(10_000 - u64::from(i)),
    });
    app.accounts[0].apply_topics(GENERAL, topics.collect());
    open(&mut app, ActiveView::Channel(GENERAL));
    let mut rt = sized(view_of(&app), SHORT);
    let list = element(&rt, "/messages").rect;
    let (x, y) = (list[0] + 50.0, list[1] + 50.0);
    rt.pointer_move(x, y);
    for _ in 0..10 {
        rt.wheel(x, y, -200.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    let first = |rt: &Window| {
        let shown = rt.state.visible_topics.as_ref();
        shown.map_or(0, |rows| rows.overlapping.start)
    };
    let was = first(&rt);
    assert!(was > 3, "scrolled: {was}");
    click(&mut rt, "compact-topics");
    assert!(first(&rt).abs_diff(was) <= 1, "{} then {was}", first(&rt));
    click(&mut rt, "compact-topics");
    assert!(first(&rt).abs_diff(was) <= 1, "{} then {was}", first(&rt));
}

#[test]
fn the_compact_list_drops_what_was_about_a_message_it_no_longer_draws() {
    let mut app = demo_channel_view_app_state();
    open(&mut app, ActiveView::Channel(GENERAL));
    let mut rt = sized(view_of(&app), TALL);
    let Some(id) = rt.state.conversation.messages.first().map(|m| m.id) else {
        panic!("the demo lists Topics");
    };
    rt.update(move |v, _| {
        v.edit_box.message_id = Some(id);
        v.confirm_delete = Some(id);
        v.open_emoji_picker(EmojiPickerTarget::Reaction(id));
    });
    assert!(rt.state.edit_box_shown());

    rt.update(|v, _| v.list_topics_compactly(true));
    settle(&mut rt);
    assert!(rt.state.emoji_picker.is_none() && rt.state.confirm_delete.is_none());
    assert!(!rt.state.edit_box_shown());
    assert_eq!(rt.state.edit_box.message_id, Some(id), "the edit is kept");
    press(&mut rt, Key::Text("j".to_owned()));
    assert!(rt.state.selected_message_index.is_some(), "keys still work");

    // Another window changed the setting.
    rt.update(move |v, _| {
        let prefs = v.shared.prefs.clone();
        v.shared.prefs.compact_topics = false;
        v.confirm_delete = Some(id);
        v.apply_preferences(&prefs, &[]);
    });
    assert!(rt.state.confirm_delete.is_none());
}

#[test]
fn the_compact_list_resizes_topic_name_and_body_columns() {
    let mut app = demo_channel_view_app_state();
    open(&mut app, ActiveView::Channel(GENERAL));
    let mut rt = sized(view_of(&app), TALL);
    assert!(rt.find("compact-topic-divider").is_none(), "classic view");

    click(&mut rt, "compact-topics");
    let handle_key = "compact-topic-divider/resize-handle";
    assert!(has(&rt, "compact-topic-divider"));
    assert!(has(&rt, handle_key));
    assert_audit_clean(&rt, "compact divider");

    let row_name = "topic-metrics dashboard/name";
    let row_preview = "topic-metrics dashboard/preview";
    let initial_name_w = element(&rt, row_name).rect[2];
    let initial_preview_w = element(&rt, row_preview).rect[2];
    assert_eq!(initial_name_w, COMPACT_TOPIC_NAME_DEFAULT);

    // Height stops at the last compact row when fewer rows than the viewport exist.
    let divider_rect = element(&rt, "compact-topic-divider").rect;
    let topic_count = rt.state.conversation.topics.len() as f32;
    assert_eq!(divider_rect[3], topic_count * 36.0);
    let name_rect = element(&rt, row_name).rect;
    assert_eq!(divider_rect[0], name_rect[0] + name_rect[2] + 6.0);

    // Dragging previews only the guide line; releasing updates columns and emits the setting.
    rt.state.drain_intents();
    let [hx, hy, hw, hh] = element(&rt, handle_key).rect;
    let (cx, cy) = (hx + hw / 2.0, hy + hh / 2.0);
    rt.pointer_move(cx, cy);
    crate::tests::frames(&mut rt, 1);
    assert_eq!(rt.cursor(), Cursor::ResizeColumn);
    rt.pointer_down(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx + 60.0, cy);
    crate::tests::frames(&mut rt, 1);
    assert_eq!(element(&rt, row_name).rect[2], initial_name_w);
    assert!(has(&rt, "compact-topic-divider/resize-guide"));
    rt.pointer_up(cx + 60.0, cy);
    settle(&mut rt);

    let wider = initial_name_w + 60.0;
    assert_eq!(element(&rt, row_name).rect[2], wider);
    assert_eq!(element(&rt, row_preview).rect[2], initial_preview_w - 60.0);
    assert_eq!(
        rt.state.shared.prefs.compact_topic_name_width,
        Some(wider as u16)
    );
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [crate::SettingsChange::CompactTopicNameWidth(Some(
            wider as u16
        ))]
    );
    assert_audit_clean(&rt, "compact divider resized");

    // Dragging to the left limit shows the rightward cursor; to the right limit, leftward.
    for (dx, limit_cursor, expected_w) in [
        (-240.0, Cursor::ResizeE, COMPACT_TOPIC_NAME_MIN_WIDTH),
        (600.0, Cursor::ResizeW, 480.0),
    ] {
        let [hx, hy, hw, hh] = element(&rt, handle_key).rect;
        let (cx, cy) = (hx + hw / 2.0, hy + hh / 2.0);
        rt.pointer_move(cx, cy);
        crate::tests::frames(&mut rt, 1);
        rt.pointer_down(cx, cy);
        crate::tests::frames(&mut rt, 1);
        rt.pointer_move(cx + dx, cy);
        crate::tests::frames(&mut rt, 1);
        assert_eq!(rt.cursor(), limit_cursor, "during drag {dx}");
        rt.pointer_up(cx + dx, cy);
        settle(&mut rt);
        assert_eq!(element(&rt, row_name).rect[2], expected_w);
        let [hx, hy, hw, hh] = element(&rt, handle_key).rect;
        rt.pointer_move(hx + hw / 2.0, hy + hh / 2.0);
        crate::tests::frames(&mut rt, 1);
        assert_eq!(rt.cursor(), limit_cursor, "at rest {dx}");
    }

    // Escape keeps the previous width.
    let before_escape = element(&rt, row_name).rect[2];
    let [hx, hy, hw, hh] = element(&rt, handle_key).rect;
    let (cx, cy) = (hx + hw / 2.0, hy + hh / 2.0);
    rt.pointer_move(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_down(cx, cy);
    crate::tests::frames(&mut rt, 1);
    rt.pointer_move(cx - 100.0, cy);
    crate::tests::frames(&mut rt, 1);
    press(&mut rt, Key::Escape);
    rt.pointer_up(cx - 100.0, cy);
    settle(&mut rt);
    assert_eq!(element(&rt, row_name).rect[2], before_escape);

    // Double-click resets to default (`None`).
    rt.state.drain_intents();
    crate::tests::frames(&mut rt, 120);
    for _ in 0..2 {
        let [hx, hy, hw, hh] = element(&rt, handle_key).rect;
        let (cx, cy) = (hx + hw / 2.0, hy + hh / 2.0);
        rt.pointer_move(cx, cy);
        crate::tests::frames(&mut rt, 1);
        rt.pointer_down(cx, cy);
        crate::tests::frames(&mut rt, 1);
        rt.pointer_up(cx, cy);
        crate::tests::frames(&mut rt, 1);
    }
    settle(&mut rt);
    assert_eq!(element(&rt, row_name).rect[2], COMPACT_TOPIC_NAME_DEFAULT);
    assert_eq!(rt.state.shared.prefs.compact_topic_name_width, None);

    // A narrow window clamps the column so the preview keeps room.
    rt.update(|v, _| v.shared.prefs.compact_topic_name_width = Some(480));
    resize(&mut rt, (700.0, 760.0));
    assert_audit_clean(&rt, "compact divider narrow");
    assert!(element(&rt, row_name).rect[2] < 480.0);
    assert!(element(&rt, row_preview).rect[2] > 0.0);

    // Mouse wheel events over the divider handle still scroll the compact Topic list.
    resize(&mut rt, (1280.0, 200.0));
    let before_y = element(&rt, row_name).rect[1];
    let [hx, hy, hw, hh] = element(&rt, handle_key).rect;
    let (cx, cy) = (hx + hw / 2.0, hy + hh / 2.0);
    rt.pointer_move(cx, cy);
    for _ in 0..10 {
        rt.wheel(cx, cy, -40.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    assert!(
        element(&rt, row_name).rect[1] < before_y,
        "wheel over divider should scroll the list"
    );
}

#[test]
fn the_combined_feed_shows_compact_rows_and_opens_their_conversation() {
    let mut app = demo_channel_view_app_state();
    let feed: Vec<_> = app.accounts[0].messages.iter().cloned().collect();
    assert!(!feed.is_empty(), "the demo has messages");
    app.accounts[0].feed_messages = feed;
    open(&mut app, ActiveView::CombinedFeed);
    let mut rt = sized(view_of(&app), TALL);
    assert!(rt.state.supports_compact_list());
    let Some(last) = rt.state.conversation.messages.last().cloned() else {
        panic!("the demo Combined Feed has messages");
    };
    let last_index = rt.state.conversation.messages.len() - 1;
    let row = format!("message-rows/m{}", last.id.0);
    let classic = element(&rt, &row).rect[3];

    click(&mut rt, "compact-topics");
    assert!(rt.state.lists_compactly());
    assert_eq!(element(&rt, &row).rect[3], 36.0);
    assert!(classic > 36.0, "{classic}");
    assert_eq!(
        text_of(&rt, &format!("m{}/name", last.id.0)),
        last.conversation_label
    );
    let preview = text_of(&rt, &format!("m{}/preview", last.id.0));
    assert!(preview.contains(": "), "who, then what: {preview}");
    assert_audit_clean(&rt, "compact-combined-feed");

    // Keyboard actions on hidden message content do nothing.
    rt.update(move |v, _| v.selected_message_index = Some(last_index));
    drain_ui_actions(&mut rt.state);
    for key in ["s", "e", "+", ">"] {
        press(&mut rt, Key::Text(key.to_owned()));
    }
    assert!(drain_ui_actions(&mut rt.state).is_empty());
    assert!(rt.state.emoji_picker.is_none());

    // Clicking a compact row opens the message's conversation.
    click(&mut rt, &row);
    assert_eq!(
        opened(&mut rt),
        [ActiveView::for_conversation(last.conversation.clone())]
    );

    click(&mut rt, "compact-topics");
    assert!(!rt.state.lists_compactly());
    assert_eq!(element(&rt, &row).rect[3], classic);
}

#[test]
fn compact_combined_feed_does_not_mark_unread_messages_read() {
    let mut app = demo_channel_view_app_state();
    let mut feed: Vec<_> = app.accounts[0].messages.iter().cloned().collect();
    for m in &mut feed {
        if let ConversationKey::ChannelTopic { channel_id, .. } = &m.conversation {
            m.conversation =
                ConversationKey::channel_topic(*channel_id, format!("topic {}", m.id.0));
        }
    }
    let Some(last) = feed.last().cloned() else {
        panic!("the demo has messages");
    };
    app.accounts[0].feed_messages = feed;
    if let ConversationKey::ChannelTopic { channel_id, topic } = &last.conversation {
        app.accounts[0]
            .unread
            .add_channel_message(last.id, *channel_id, topic);
    }
    open(&mut app, ActiveView::CombinedFeed);
    app.accounts[0].auto_mark_read = true;
    // Start in compact mode so the unread row is shown as a one-line snippet first.
    let mut v = view_of(&app);
    v.shared.prefs.compact_topics = true;
    let mut rt = sized(v, TALL);
    assert!(rt.state.lists_compactly());
    assert!(
        rt.state.drain_seen_messages().is_empty(),
        "compact snippet rows must not mark messages read"
    );
    // Calling record_visible_rows directly while compact clears on-screen media and queues nothing.
    let noted = rt.state.record_visible_rows(rune::VisibleRows {
        fully_visible: 0..20,
        overlapping: 0..20,
    });
    assert!(!noted.seen_queued);
    assert!(rt.state.drain_seen_messages().is_empty());

    // Combined Feed never marks unread messages read in classic mode either — even on toggle,
    // direct visible-row reporting, or recheck.
    click(&mut rt, "compact-topics");
    assert!(!rt.state.lists_compactly());
    assert!(
        rt.state.drain_seen_messages().is_empty(),
        "classic Combined Feed must not mark messages read"
    );
    let noted = rt.state.record_visible_rows(rune::VisibleRows {
        fully_visible: 0..20,
        overlapping: 0..20,
    });
    assert!(!noted.seen_queued);
    rt.state.recheck_visible_rows();
    assert!(rt.state.drain_seen_messages().is_empty());

    // Opening the Conversation itself allows visible unread rows to be marked read.
    let conv = last.conversation.clone();
    open(&mut app, ActiveView::for_conversation(conv.clone()));
    app.accounts[0].messages.reset(Some(conv));
    app.accounts[0]
        .messages
        .finish_resync(vec![last.clone()], true);
    let mut conv_rt = sized(view_of(&app), TALL);
    let _ = conv_rt.state.record_visible_rows(rune::VisibleRows {
        fully_visible: 0..5,
        overlapping: 0..5,
    });
    let seen = conv_rt.state.drain_seen_messages();
    assert!(
        seen.contains(&last.id),
        "opening the Conversation allows marking unread rows read: {seen:?}"
    );
}

#[test]
fn combined_feed_load_older_button_dispatches_load_older_feed() {
    let mut app = demo_channel_view_app_state();
    let feed: Vec<_> = app.accounts[0].messages.iter().cloned().collect();
    app.accounts[0].set_feed(feed);
    app.accounts[0].feed_found_oldest = false;
    open(&mut app, ActiveView::CombinedFeed);

    let mut rt = sized(view_of(&app), TALL);
    assert!(rt.state.conversation.has_older);
    assert_eq!(text_of(&rt, "older/button/text"), "Load older messages");
    click(&mut rt, "older/button");
    assert_eq!(drain_ui_actions(&mut rt.state), [UiAction::LoadOlderFeed]);

    // While loading older, the button shows loading text and ignores repeated presses.
    app.accounts[0].feed_loading_older = true;
    sync(&mut rt, &app);
    assert_eq!(text_of(&rt, "older/button/text"), "Loading...");
    click(&mut rt, "older/button");
    assert!(drain_ui_actions(&mut rt.state).is_empty());

    // Once the oldest page has been reached, the button disappears.
    app.accounts[0].feed_loading_older = false;
    app.accounts[0].feed_found_oldest = true;
    sync(&mut rt, &app);
    assert!(!rt.state.conversation.has_older);
    assert!(!has(&rt, "older/button"));
}

#[test]
fn combined_feed_shows_only_the_last_post_per_conversation() {
    let mut app = demo_channel_view_app_state();
    let Some(template) = app.accounts[0].messages.iter().next().cloned() else {
        panic!("the demo has messages");
    };
    let make = |id: u64, conversation: ConversationKey, body: &str| zmodel::MessageView {
        id: zmodel::MessageId(id),
        conversation,
        body: std::sync::Arc::new(zrender::parse_zulip_html(body, crate::DEMO_REALM)),
        ..template.clone()
    };
    let Some(me) = app.accounts[0].user_id else {
        panic!("the demo has a user");
    };
    let friend = zmodel::UserId(99);
    let dm = ConversationKey::direct_message([me, friend]);
    let feed = vec![
        make(1, topic(GENERAL, "Release"), "<p>alpha 1</p>"),
        make(2, topic(DESIGN, "Release"), "<p>design 1</p>"),
        make(3, dm.clone(), "<p>dm 1</p>"),
        make(4, topic(GENERAL, "release"), "<p>alpha 2</p>"),
        make(5, topic(GENERAL, "Standup"), "<p>standup 1</p>"),
        make(6, dm, "<p>dm 2</p>"),
    ];
    app.accounts[0].set_feed(feed);
    open(&mut app, ActiveView::CombinedFeed);

    // Classic Combined Feed keeps one row per Conversation (case-insensitive Topic matching),
    // showing the last post in ascending ID order.
    let mut rt = sized(view_of(&app), TALL);
    let ids = |rt: &Runtime<PiluzViewState>| -> Vec<u64> {
        rt.state
            .conversation
            .messages
            .iter()
            .map(|m| m.id.0)
            .collect()
    };
    assert_eq!(ids(&rt), [2, 4, 5, 6]);
    assert!(rt.find("message-rows/m1").is_none());
    assert!(rt.find("message-rows/m3").is_none());
    for id in [2, 4, 5, 6] {
        assert!(rt.find(&format!("message-rows/m{id}")).is_some(), "m{id}");
    }

    // Compact Combined Feed shows the exact same one-row-per-Conversation list.
    click(&mut rt, "compact-topics");
    assert!(rt.state.lists_compactly());
    assert_eq!(ids(&rt), [2, 4, 5, 6]);
    for id in [2, 4, 5, 6] {
        assert_eq!(element(&rt, &format!("message-rows/m{id}")).rect[3], 36.0);
    }

    // Deleting the latest post falls back to the earlier post in that Topic.
    app.accounts[0].feed_remove(zmodel::MessageId(4));
    let synced = app.clone();
    rt.update(move |v, _| v.sync_from_app_state(&synced));
    assert_eq!(ids(&rt), [1, 2, 5, 6]);

    // Other feed views keep every matching post.
    for view in [
        ActiveView::Starred,
        ActiveView::Mentions,
        ActiveView::Search {
            query: "alpha".to_owned(),
        },
    ] {
        open(&mut app, view.clone());
        let v = view_of(&app);
        let feed_ids: Vec<u64> = v.conversation.messages.iter().map(|m| m.id.0).collect();
        assert_eq!(feed_ids, [1, 2, 3, 5, 6], "{view:?}");
    }
}

#[test]
fn combined_feed_selection_and_open_edit_survive_a_newer_post() {
    let mut app = demo_channel_view_app_state();
    let Some(me) = app.accounts[0].user_id else {
        panic!("the demo has a user");
    };
    let Some(template) = app.accounts[0].messages.iter().next().cloned() else {
        panic!("the demo has messages");
    };
    let make = |id: u64, sender_id: zmodel::UserId, conv: ConversationKey, body: &str| {
        zmodel::MessageView {
            id: zmodel::MessageId(id),
            sender_id,
            conversation: conv,
            body: std::sync::Arc::new(zrender::parse_zulip_html(body, crate::DEMO_REALM)),
            ..template.clone()
        }
    };
    let friend = zmodel::UserId(99);
    app.accounts[0].set_feed(vec![
        make(1, me, topic(GENERAL, "Alpha"), "<p>alpha 1</p>"),
        make(2, friend, topic(GENERAL, "Beta"), "<p>beta 1</p>"),
        make(3, friend, topic(GENERAL, "Gamma"), "<p>gamma 1</p>"),
    ]);
    open(&mut app, ActiveView::CombinedFeed);

    // Select Alpha (index 0). When a newer post arrives in Alpha (with different case),
    // selection follows Alpha's new post instead of jumping to Beta.
    let mut rt = sized(view_of(&app), TALL);
    rt.update(|v, _| v.selected_message_index = Some(0));
    app.accounts[0].feed_upsert(make(4, friend, topic(GENERAL, "alpha"), "<p>alpha 2</p>"));
    let synced = app.clone();
    rt.update(move |v, _| v.sync_from_app_state(&synced));
    let selected = rt
        .state
        .selected_message_index
        .and_then(|i| rt.state.conversation.messages.get(i))
        .map(|m| m.id.0);
    assert_eq!(selected, Some(4));

    // When an inline edit is open on message 1, a newer post in Alpha keeps message 1 visible
    // so the edit box stays open until the edit ends.
    app.accounts[0].editing = Some(zmodel::EditMessageState {
        message_id: zmodel::MessageId(1),
        loading: false,
        loaded: true,
        saving: false,
        content: zmodel::DraftText("alpha 1 edited".to_owned()),
        error: None,
    });
    let synced = app.clone();
    rt.update(move |v, _| v.sync_from_app_state(&synced));
    let ids: Vec<u64> = rt
        .state
        .conversation
        .messages
        .iter()
        .map(|m| m.id.0)
        .collect();
    assert_eq!(ids, [1, 2, 3, 4]);
    assert!(rt.state.edit_box_shown());

    // While message 1 is pinned for editing, selecting the latest Alpha row (4) and receiving
    // an even newer Alpha post (5) moves selection to 5, not the pinned edit row (1).
    let latest_idx = ids.iter().position(|id| *id == 4);
    rt.update(move |v, _| v.selected_message_index = latest_idx);
    app.accounts[0].feed_upsert(make(5, friend, topic(GENERAL, "alpha"), "<p>alpha 3</p>"));
    let synced = app.clone();
    rt.update(move |v, _| v.sync_from_app_state(&synced));
    let selected = rt
        .state
        .selected_message_index
        .and_then(|i| rt.state.conversation.messages.get(i))
        .map(|m| m.id.0);
    assert_eq!(selected, Some(5));

    // Once the edit closes, message 1 collapses away again.
    app.accounts[0].editing = None;
    let synced = app.clone();
    rt.update(move |v, _| v.sync_from_app_state(&synced));
    let ids: Vec<u64> = rt
        .state
        .conversation
        .messages
        .iter()
        .map(|m| m.id.0)
        .collect();
    assert_eq!(ids, [2, 3, 5]);
    assert!(!rt.state.edit_box_shown());
}
