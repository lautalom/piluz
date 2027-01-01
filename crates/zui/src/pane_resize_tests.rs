//! Dragging the edges of the sidebar and of the Inbox's list, and their rows at the least width.

use rune::{Cursor, Key, Runtime, TextEdit};
use zmodel::{AppState, ChannelId, ConnectionState};

use crate::i18n::{supported_locales, translated_and_english_locales};
use crate::layout_tests::{
    SHORT, TILED, assert_apart, assert_audit_clean, element, press, resize, settle, show, sized,
    within,
};
use crate::tests::frames;
use crate::theme::{CONVERSATION_MIN_WIDTH, PANE_MIN_WIDTH, dark};
use crate::{
    ChannelTopicFilterState, PiluzViewState, SettingsChange, demo_daily_driver_app_state,
    demo_dm_inbox_app_state,
};

type Window = Runtime<PiluzViewState>;
/// Takes the sidebar away (`true`) or brings it back.
type Way<'a> = &'a dyn Fn(&mut Window, bool);

const SIDEBAR: &str = "sidebar-divider/resize-handle";
const DM_LIST: &str = "dm-inbox/divider/resize-handle";
const WIDE: (f32, f32) = (1400.0, 760.0);

fn width_of(rt: &Window, key: &str) -> f32 {
    element(rt, key).rect[2]
}

/// Every width in the window: what must not change while a handle is held.
fn widths(rt: &Window) -> Vec<(String, [f32; 4])> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.path.contains("resize-"))
        .map(|e| (e.path, e.rect))
        .collect()
}

/// Where the guide line would put the divider's left edge, while there is one. The line is two
/// points wide and starts with the divider.
fn guide(rt: &Window) -> Option<f32> {
    let mut lines = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.ends_with("resize-guide"));
    let line = lines.next();
    assert!(lines.next().is_none(), "one guide line at most");
    line.map(|e| {
        let panes = element(rt, "window/panes").rect;
        assert_eq!(
            (e.rect[2], e.rect[3]),
            (2.0, panes[3]),
            "from top to bottom"
        );
        assert_eq!(e.fill, dark().accent);
        e.rect[0]
    })
}

/// Presses the middle of `handle` and returns where.
fn grab(rt: &mut Window, handle: &str) -> (f32, f32) {
    let [x, y, w, h] = element(rt, handle).rect;
    let at = (x + w / 2.0, y + h / 2.0);
    rt.pointer_move(at.0, at.1);
    rt.pointer_down(at.0, at.1);
    frames(rt, 1);
    at
}

fn drag_to(rt: &mut Window, x: f32, y: f32) {
    rt.pointer_move(x, y);
    frames(rt, 1);
}

fn release(rt: &mut Window, x: f32, y: f32) {
    rt.pointer_up(x, y);
    frames(rt, 1);
}

/// Drags `handle` sideways by `dx` and lets go.
fn drag(rt: &mut Window, handle: &str, dx: f32) {
    let (x, y) = grab(rt, handle);
    drag_to(rt, x + dx / 2.0, y);
    drag_to(rt, x + dx, y);
    release(rt, x + dx, y);
}

fn inbox(locale: &str) -> PiluzViewState {
    let mut v = PiluzViewState::demo_dm_inbox();
    v.set_locale(locale);
    v
}

/// Holds `handle`, moves it by `dx`, and checks that only the guide line goes there until the
/// release, when `pane` gets `dx` wider.
fn assert_previews_then_commits(pane: &str, handle: &str, dx: f32) {
    let what = format!("{pane} {dx}");
    let mut rt = sized(inbox("en"), WIDE);
    let before = width_of(&rt, pane);
    let [edge, ..] = element(&rt, handle.trim_end_matches("/resize-handle")).rect;
    let drawn = widths(&rt);
    assert_eq!(guide(&rt), None, "{what}");

    let (x, y) = grab(&mut rt, handle);
    assert_eq!(rt.cursor(), Cursor::ResizeColumn, "{what}");
    assert_eq!(guide(&rt), Some(edge), "{what}: held");
    for moved in [dx / 3.0, dx] {
        drag_to(&mut rt, x + moved.round(), y);
        assert_eq!(guide(&rt), Some(edge + moved.round()), "{what}");
        assert!(widths(&rt) == drawn, "{what}: nothing else moves");
        assert_eq!(rt.cursor(), Cursor::ResizeColumn, "{what}");
        assert!(
            crate::intent::test_support::settings_changes(&rt.state).is_empty(),
            "{what}"
        );
    }

    release(&mut rt, x + dx, y);
    assert_eq!(guide(&rt), None, "{what}: let go");
    let after = before + dx;
    assert_eq!(width_of(&rt, pane), after, "{what}: at once");
    let [now, ..] = element(&rt, handle.trim_end_matches("/resize-handle")).rect;
    assert_eq!(now, edge + dx, "{what}: the edge is where the line was");
    // The divider has the last point.
    let saved = Some((after + 1.0) as u16);
    let change = if handle == SIDEBAR {
        SettingsChange::SidebarWidth(saved)
    } else {
        SettingsChange::DmListWidth(saved)
    };
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [change],
        "{what}"
    );
}

#[test]
fn a_drag_moves_a_guide_line_and_the_release_resizes_the_pane() {
    for dx in [60.0, -48.0] {
        assert_previews_then_commits("panes/sidebar", SIDEBAR, dx);
        assert_previews_then_commits("dm-inbox/dm-list", DM_LIST, dx);
    }
}

#[test]
fn a_pane_stops_at_its_narrowest_and_widest() {
    for (handle, pane, widest) in [
        (SIDEBAR, "panes/sidebar", 480.0),
        // 1400, less the sidebar's 252 and 420 for the thread, is more than the most it gets.
        (DM_LIST, "dm-inbox/dm-list", 480.0),
    ] {
        let mut rt = sized(inbox("en"), WIDE);
        let [edge, ..] = element(&rt, handle.trim_end_matches("/resize-handle")).rect;
        let start = width_of(&rt, pane) + 1.0;
        for (dx, width, limit_cursor) in [
            (400.0, widest, Cursor::ResizeW),
            (-320.0, PANE_MIN_WIDTH, Cursor::ResizeE),
        ] {
            let (x, y) = grab(&mut rt, handle);
            drag_to(&mut rt, x + dx, y);
            let line = edge + (width - start);
            assert_eq!(guide(&rt), Some(line), "{pane} {dx}");
            assert_eq!(rt.cursor(), limit_cursor, "{pane} {dx} during drag");
            release(&mut rt, x + dx, y);
            assert_eq!(width_of(&rt, pane), width - 1.0, "{pane} {dx}");
            let [hx, hy, hw, hh] = element(&rt, handle).rect;
            rt.pointer_move(hx + hw / 2.0, hy + hh / 2.0);
            frames(&mut rt, 1);
            assert_eq!(rt.cursor(), limit_cursor, "{pane} {dx} at rest");
        }
    }
}

#[test]
fn the_resize_cursor_points_only_in_the_allowed_direction_at_narrow_window_limits() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.shared.prefs.sidebar_width = Some(u16::MAX);
    let mut rt = sized(v, (700.0, 680.0));
    let [hx, hy, hw, hh] = element(&rt, SIDEBAR).rect;
    rt.pointer_move(hx + hw / 2.0, hy + hh / 2.0);
    frames(&mut rt, 1);
    assert_eq!(rt.cursor(), Cursor::ResizeW);

    drag(&mut rt, SIDEBAR, -50.0);
    let [hx, hy, hw, hh] = element(&rt, SIDEBAR).rect;
    rt.pointer_move(hx + hw / 2.0, hy + hh / 2.0);
    frames(&mut rt, 1);
    assert_eq!(rt.cursor(), Cursor::ResizeColumn);
}

#[test]
fn a_small_window_leaves_room_for_the_conversation() {
    // (window, what the sidebar gets at most)
    for (window, widest) in [(700.0, 280.0), (941.0, 423.0), (1024.0, 460.0)] {
        let mut v = PiluzViewState::demo_daily_driver();
        v.shared.prefs.sidebar_width = Some(u16::MAX);
        let mut rt = sized(v, (window, 680.0));
        assert_eq!(width_of(&rt, "panes/sidebar"), widest - 1.0, "{window}");
        assert!(width_of(&rt, "panes/conversation") >= CONVERSATION_MIN_WIDTH);
        assert_audit_clean(&rt, "widest sidebar");
        // A press alone keeps the width chosen for a bigger window.
        drag(&mut rt, SIDEBAR, 0.0);
        assert_eq!(rt.state.shared.prefs.sidebar_width, Some(u16::MAX));
        resize(&mut rt, WIDE);
        assert_eq!(width_of(&rt, "panes/sidebar"), 479.0);
    }

    let mut v = inbox("en");
    v.shared.prefs.dm_list_width = Some(u16::MAX);
    v.shared.prefs.sidebar_width = Some(0);
    let rt = sized(v, SHORT);
    assert_eq!(width_of(&rt, "panes/sidebar"), PANE_MIN_WIDTH - 1.0);
    assert_eq!(width_of(&rt, "dm-inbox/dm-thread"), CONVERSATION_MIN_WIDTH);
    assert_audit_clean(&rt, "widest list");
}

#[test]
fn escape_and_a_lost_press_keep_the_width() {
    for (handle, pane) in [(SIDEBAR, "panes/sidebar"), (DM_LIST, "dm-inbox/dm-list")] {
        let mut rt = sized(inbox("en"), WIDE);
        let drawn = widths(&rt);
        for escape in [true, false] {
            let (x, y) = grab(&mut rt, handle);
            drag_to(&mut rt, x + 80.0, y);
            assert!(guide(&rt).is_some(), "{pane}");
            if escape {
                press(&mut rt, Key::Escape);
            } else {
                rt.cancel_pointer();
                frames(&mut rt, 1);
            }
            assert_eq!(guide(&rt), None, "{pane} {escape}");
            drag_to(&mut rt, x + 90.0, y);
            release(&mut rt, x + 90.0, y);
            assert_eq!(guide(&rt), None, "{pane} {escape}");
            assert!(widths(&rt) == drawn, "{pane} {escape}");
            assert!(
                crate::intent::test_support::settings_changes(&rt.state).is_empty(),
                "{pane} {escape}"
            );
        }
    }
}

#[test]
fn a_handle_that_goes_away_while_held_leaves_no_guide_line() {
    let hide = |rt: &mut Window, hidden: bool| {
        rt.update(|s, _| s.sidebar_open = hidden.then_some(false));
        settle(rt);
    };
    let narrow = |rt: &mut Window, narrow: bool| resize(rt, if narrow { TILED } else { WIDE });
    let ways: [(&str, Way<'_>); 2] = [("hidden", &hide), ("narrow", &narrow)];
    for (what, go) in ways {
        // The release comes while the handle is gone, or after it is back.
        for released_after in [false, true] {
            let mut rt = sized(inbox("en"), WIDE);
            let (x, y) = grab(&mut rt, SIDEBAR);
            drag_to(&mut rt, x + 40.0, y);
            go(&mut rt, true);
            assert!(rt.find("sidebar-divider").is_none(), "{what}");
            if !released_after {
                release(&mut rt, x + 40.0, y);
            }
            go(&mut rt, false);
            assert_eq!(guide(&rt), None, "{what} {released_after}");
            release(&mut rt, x + 40.0, y);
            assert_eq!(width_of(&rt, "panes/sidebar"), 251.0, "{what}");
            assert!(
                crate::intent::test_support::settings_changes(&rt.state).is_empty(),
                "{what}"
            );
        }
    }
}

#[test]
fn a_double_click_goes_back_to_the_default_width() {
    for (handle, pane, default) in [
        (SIDEBAR, "panes/sidebar", 251.0),
        (DM_LIST, "dm-inbox/dm-list", 259.0),
    ] {
        let mut rt = sized(inbox("en"), WIDE);
        drag(&mut rt, handle, 70.0);
        assert_eq!(width_of(&rt, pane), default + 70.0);
        rt.state.drain_intents();
        // Long enough ago not to be the first click of the two.
        frames(&mut rt, 120);
        drag(&mut rt, handle, 0.0);
        assert_eq!(width_of(&rt, pane), default + 70.0, "one click");
        drag(&mut rt, handle, 0.0);
        assert_eq!(width_of(&rt, pane), default, "two clicks");
        assert_eq!(
            crate::intent::test_support::settings_changes(&rt.state).len(),
            1
        );
        assert_eq!(
            (
                rt.state.shared.prefs.sidebar_width,
                rt.state.shared.prefs.dm_list_width
            ),
            (None, None)
        );
    }
}

#[test]
fn the_handles_take_no_room_and_only_show_beside_another_pane() {
    let mut rt = sized(inbox("en"), WIDE);
    for handle in [SIDEBAR, DM_LIST] {
        let line = element(&rt, handle.trim_end_matches("/resize-handle")).rect;
        assert_eq!(line[2], 1.0);
        let [x, y, w, h] = element(&rt, handle).rect;
        assert_eq!([x, y, w, h], [line[0] - 3.0, line[1], 7.0, line[3]]);
        // Both edges of the target take the pointer, over the panes on either side.
        for at in [x + 0.5, x + w - 0.5] {
            rt.pointer_move(at, y + h / 2.0);
            frames(&mut rt, 1);
            assert_eq!(rt.cursor(), Cursor::ResizeColumn, "{handle} at {at}");
        }
    }
    let [sidebar, list, thread] =
        ["panes/sidebar", "dm-inbox/dm-list", "dm-inbox/dm-thread"].map(|k| element(&rt, k).rect);
    assert_eq!(sidebar[0] + sidebar[2] + 1.0, list[0]);
    assert_eq!(list[0] + list[2] + 1.0, thread[0]);

    resize(&mut rt, TILED);
    rt.click("toggle-sidebar");
    settle(&mut rt);
    assert_eq!(width_of(&rt, "panes/sidebar"), TILED.0);
    assert!(rt.find("resize-handle").is_none());
}

/// Names too long for any row, one of them on two lines, and a Channel that did not load.
fn long_names(mut app: AppState) -> AppState {
    let long = "Wolfeschlegelsteinhausenbergerdorff of the Venetian Arsenal\nand Cyprus";
    let acct = &mut app.accounts[0];
    acct.realm_name = long.to_owned();
    acct.connection = ConnectionState::Connected;
    acct.topics_errors
        .insert(ChannelId(3), "HTTP 502".to_owned());
    for user in acct.users.values_mut() {
        user.full_name = long.to_owned();
    }
    for channel in acct.channels.values_mut() {
        channel.name = long.to_owned();
    }
    app
}

fn long_view(app: &AppState, locale: &str) -> PiluzViewState {
    let mut v = PiluzViewState::from_app_state(app);
    v.set_locale(locale);
    v.sync_from_app_state(app);
    v.shared.prefs.sidebar_width = Some(PANE_MIN_WIDTH as u16);
    v.shared.prefs.dm_list_width = Some(PANE_MIN_WIDTH as u16);
    v
}

/// Fails if a text in `pane` wraps, takes more than one line, or draws outside the pane.
fn assert_single_lines(rt: &Window, what: &str, pane: &str) {
    let area = element(rt, pane).rect;
    let inside = format!("{pane}/");
    let mut texts = 0;
    for e in rt.elements() {
        if e.exiting || !e.path.contains(&inside) || e.path.contains("resize-") {
            continue;
        }
        let [x, _, w, _] = e.rect;
        assert!(
            x >= area[0] - 0.5 && x + w <= area[0] + area[2] + 0.5,
            "{what}: {} {:?} leaves {area:?}",
            e.path,
            e.rect
        );
        let Some(([_, height], style)) = e.text_size.zip(e.text_style) else {
            continue;
        };
        texts += 1;
        assert!(!e.wrap, "{what}: {} wraps", e.path);
        assert!(
            height < style.size * 2.0,
            "{what}: {} is {height} high at {} points",
            e.path,
            style.size
        );
    }
    assert!(texts > 2, "{what}: {texts} texts");
}

/// The heights of the rows in `pane`, by key path.
fn row_heights(rt: &Window, pane: &str) -> Vec<(String, f32)> {
    let inside = format!("{pane}/");
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "button" && e.path.contains(&inside))
        .map(|e| (e.path, e.rect[3]))
        .collect()
}

#[test]
fn rows_stay_on_one_line_at_the_least_width_in_every_locale() {
    let daily = long_names(demo_daily_driver_app_state());
    let dms = long_names(demo_dm_inbox_app_state());
    // Tall, so that every row of the sidebar is laid out in view.
    let size = (WIDE.0, 1600.0);
    let mut rt = sized(PiluzViewState::default(), size);
    for locale in supported_locales() {
        let mut states = vec![
            ("channels", long_view(&daily, locale)),
            ("inbox", long_view(&dms, locale)),
            ("skeleton", long_view(&AppState::default(), locale)),
        ];
        let mut collapsed = long_view(&daily, locale);
        collapsed.set_all_channels_expanded(false);
        states.push(("collapsed", collapsed));
        let mut scoped = long_view(&daily, locale);
        scoped.sidebar_channel_filter = TextEdit::new("#Wolfeschlegelsteinhausen > e");
        states.push(("scoped filter", scoped));
        for (state, query) in [("topic filter", ""), ("no topics match", "zzzzzzzz")] {
            let mut topics = long_view(&daily, locale);
            topics.channel_topic_filter = Some(ChannelTopicFilterState {
                channel_id: ChannelId(3),
                query: TextEdit::new(query),
            });
            states.push((state, topics));
        }
        let mut open = long_view(&daily, locale);
        open.sidebar_channel_filter_open = true;
        states.push(("empty filter", open));
        let mut nothing = long_view(&dms, locale);
        nothing.sidebar_channel_filter = TextEdit::new("nothing is called this");
        nothing.dm_inbox_search = TextEdit::new("nobody is called this");
        nothing.refresh_dm_inbox();
        states.push(("no match", nothing));
        let mut unread = long_view(&dms, locale);
        unread.dm_inbox_unread_only = true;
        unread.sidebar.people.clear();
        unread.sidebar.channels.clear();
        unread.sidebar.direct_messages.clear();
        unread.refresh_dm_inbox();
        states.push(("no rows", unread));
        for (state, v) in states {
            let what = format!("{locale} {state}");
            let list = matches!(state, "inbox" | "no match" | "no rows");
            show(&mut rt, v);
            assert_eq!(width_of(&rt, "panes/sidebar"), PANE_MIN_WIDTH - 1.0);
            assert_single_lines(&rt, &what, "panes/sidebar");
            let header = element(&rt, "sidebar-header").rect;
            assert_apart(
                &rt,
                &what,
                header,
                &[
                    "sidebar-header/switcher",
                    "sidebar-header/mute-notifications",
                    "sidebar-header/open-settings",
                    "sidebar-header/toggle-sidebar",
                ],
            );
            assert!(within(element(&rt, "org-switcher-trigger").rect, header));
            if !list && state != "skeleton" {
                let heading = element(&rt, "channels-header").rect;
                let parts = [
                    "channels-label",
                    "toggle-channel-filter",
                    "toggle-all-channels",
                ];
                assert_apart(&rt, &what, heading, &parts);
                for key in &parts[1..] {
                    let button = element(&rt, key);
                    assert_eq!(button.rect[2..], [24.0, 24.0], "{what}");
                    assert_eq!(button.help, button.label, "{what}");
                }
            }
            if matches!(state, "topic filter" | "no topics match") {
                let header = element(&rt, "channel-3/header").rect;
                let parts = ["header/toggle", "channel-filter-3", "channel-actions-3"];
                assert_apart(&rt, &what, header, &parts);
                let row = element(&rt, "channel-topic-filter").rect;
                let parts = ["channel-topic-filter-input", "channel-topic-filter-clear"];
                assert_apart(&rt, &what, row, &parts);
                let none = rt.find("channel-topics-no-matches").is_some();
                assert_eq!(none, state == "no topics match", "{what}");
            }
            if list {
                assert_eq!(width_of(&rt, "dm-inbox/dm-list"), PANE_MIN_WIDTH - 1.0);
                assert_single_lines(&rt, &what, "dm-inbox/dm-list");
                assert_apart(
                    &rt,
                    &what,
                    element(&rt, "dm-inbox/dm-list").rect,
                    &[
                        "dm-list/header/dm-inbox-new",
                        "dm-list/header/title",
                        "dm-list/header/dm-inbox-filter",
                        "search/dm-inbox-search",
                        "dm-list/dm-inbox-list",
                    ],
                );
            }
            assert_audit_clean(&rt, &what);

            if state == "no match" {
                for key in ["channels-no-matches", "dm-inbox-no-rows"] {
                    let label = element(&rt, key);
                    assert!(label.text.is_some(), "{what}: {key}");
                    assert_eq!(label.help, label.text, "{what}: the tooltip has all of it");
                }
            }

            // As high as in the widest panes.
            let panes: &[&str] = if list {
                &["panes/sidebar", "dm-inbox/dm-list"]
            } else {
                &["panes/sidebar"]
            };
            let narrow: Vec<_> = panes.iter().map(|pane| row_heights(&rt, pane)).collect();
            rt.update(|s, _| {
                (s.shared.prefs.sidebar_width, s.shared.prefs.dm_list_width) =
                    (Some(480), Some(480))
            });
            settle(&mut rt);
            let wide: Vec<_> = panes.iter().map(|pane| row_heights(&rt, pane)).collect();
            assert_eq!(narrow, wide, "{what}");
        }
    }
}

#[test]
fn the_question_about_removing_an_organization_can_be_read_at_the_least_width() {
    let base = PiluzViewState::demo_daily_driver();
    let mut rt = sized(base.clone(), WIDE);
    for locale in translated_and_english_locales() {
        let mut v = base.clone();
        v.set_locale(locale);
        v.shared.prefs.sidebar_width = Some(PANE_MIN_WIDTH as u16);
        v.confirm_remove = v
            .organizations
            .iter()
            .find(|o| o.active)
            .map(|o| o.account_id.clone());
        show(&mut rt, v);
        let panel = element(&rt, "confirm-remove").rect;
        assert!(
            within(panel, element(&rt, "panes/sidebar").rect),
            "{locale}"
        );
        for key in ["question", "body"] {
            assert!(!element(&rt, &format!("confirm-remove/{key}")).text_cut);
        }
        for key in ["confirm-remove-org", "cancel-remove"] {
            let button = element(&rt, key).rect;
            assert!(within(button, panel), "{locale}: {key} {button:?}");
            let text = element(&rt, &format!("{key}/text")).rect;
            assert!(within(text, button), "{locale}: {text:?} in {button:?}");
        }
        assert_audit_clean(&rt, locale);
    }
}
