//! The Organization switcher, the Channel menu, the message actions that show on demand, and the
//! status bar that is drawn only while something is wrong.

use rune::{Key, KeyEvent, Mods, Runtime};
use zmodel::{AccountId, ChannelId, ConnectionState, UiAction};

use crate::layout_tests::{NARROW, SHORT, TILED, element, press, settle, sized, within};
use crate::tests::{frames, runtime, tap};
use crate::{
    PiluzViewState, SettingsChange, SignInPrompt, SignInReason, UpdateFrequency, UpdateInstall,
    UpdateNotice,
};

type Window = Runtime<PiluzViewState>;

fn daily() -> Window {
    runtime(PiluzViewState::demo_daily_driver())
}

fn chord(rt: &mut Window, key: char, shift: bool) {
    rt.key(KeyEvent {
        key: Key::Command(key),
        mods: Mods {
            ctrl: true,
            shift,
            ..Mods::default()
        },
    });
    frames(rt, 3);
}

fn text_key(rt: &mut Window, t: &str) {
    press(rt, Key::Text(t.to_owned()));
    frames(rt, 2);
}

fn focused(rt: &Window) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .map(|e| e.path)
        .unwrap_or_default()
}

fn shown(rt: &Window, suffix: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(suffix))
}

/// A primary click on nothing in particular, far from any popover.
fn click_outside(rt: &mut Window) {
    let (x, y) = (900.0, 500.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 4);
}

#[test]
fn the_switcher_opens_by_click_chord_and_key_and_closes_by_each() {
    let mut rt = daily();
    assert!(!shown(&rt, "org-switcher"));

    rt.click("org-switcher-trigger");
    frames(&mut rt, 3);
    assert!(shown(&rt, "org-switcher"));
    assert_eq!(element(&rt, "org-switcher-trigger").expanded, Some(true));
    press(&mut rt, Key::Escape);
    frames(&mut rt, 3);
    assert!(!rt.state.show_org_switcher);
    let at = focused(&rt);
    assert!(at.ends_with("org-switcher-trigger"), "{at}");

    chord(&mut rt, 'o', true);
    assert!(shown(&rt, "org-switcher"));
    chord(&mut rt, 'o', true);
    assert!(!rt.state.show_org_switcher);

    text_key(&mut rt, "o");
    assert!(shown(&rt, "org-switcher"));
    text_key(&mut rt, "o");
    assert!(!rt.state.show_org_switcher);

    rt.click("org-switcher-trigger");
    frames(&mut rt, 3);
    click_outside(&mut rt);
    assert!(!rt.state.show_org_switcher);
}

#[test]
fn the_chord_opens_the_switcher_from_a_text_field_and_a_dialog_but_o_does_not() {
    let mut rt = daily();
    rt.click("composer/body");
    text_key(&mut rt, "o");
    assert!(!rt.state.show_org_switcher, "typed, not a command");
    assert!(rt.state.composer.body.text.ends_with('o'));
    chord(&mut rt, 'o', true);
    assert!(rt.state.show_org_switcher);
    press(&mut rt, Key::Escape);

    rt.click("open-settings");
    frames(&mut rt, 3);
    text_key(&mut rt, "o");
    assert!(!rt.state.show_org_switcher, "a dialog is open");
    chord(&mut rt, 'o', true);
    assert!(rt.state.show_org_switcher);
    assert!(!rt.state.show_settings, "the switcher replaces the dialog");
}

#[test]
fn arrows_and_j_k_move_through_the_switcher_and_a_number_switches() {
    let mut rt = daily();
    chord(&mut rt, 'o', true);
    let at = |rt: &Window, key: &str| {
        let at = focused(rt);
        assert!(at.ends_with(key), "{at} is not {key}");
    };
    at(&rt, "org-switcher-org-demo");
    text_key(&mut rt, "j");
    at(&rt, "org-switcher-org-labs");
    press(&mut rt, Key::Down);
    at(&rt, "add-org");
    press(&mut rt, Key::Down);
    at(&rt, "remove-org");
    press(&mut rt, Key::Down);
    at(&rt, "org-switcher-org-demo");
    text_key(&mut rt, "k");
    at(&rt, "remove-org");
    press(&mut rt, Key::Up);
    press(&mut rt, Key::Up);
    at(&rt, "org-switcher-org-labs");
    rt.state.pending_actions.clear();
    text_key(&mut rt, " ");
    assert!(!rt.state.show_org_switcher);
    assert_eq!(
        rt.state.pending_actions,
        [UiAction::SelectAccount(AccountId("labs".to_owned()))]
    );

    let mut rt = daily();
    chord(&mut rt, 'o', true);
    chord(&mut rt, '2', false);
    assert!(!rt.state.show_org_switcher);
    assert_eq!(
        rt.state.pending_actions,
        [UiAction::SelectAccount(AccountId("labs".to_owned()))]
    );
}

#[test]
fn the_dot_says_only_that_another_organization_has_unread_messages() {
    let mut v = PiluzViewState::demo_daily_driver();
    assert!(v.organizations.iter().any(|o| !o.active && o.unread > 0));
    let rt = runtime(v.clone());
    let dot = element(&rt, "org-switcher-trigger/other-unread");
    assert_eq!(dot.rect[2..], [6.0, 6.0]);
    let label = element(&rt, "org-switcher-trigger")
        .label
        .unwrap_or_default();
    assert!(label.contains("unread"), "{label}");

    for org in &mut v.organizations {
        if !org.active {
            org.unread = 0;
        }
    }
    let mut rt = runtime(v);
    assert!(!shown(&rt, "other-unread"), "its own unreads are not news");
    rt.click("org-switcher-trigger");
    frames(&mut rt, 3);
    assert!(shown(&rt, "org-switcher-org-demo/unread"));
    assert!(!shown(&rt, "org-switcher-org-labs/unread"));
}

#[test]
fn the_switcher_opens_at_the_top_left_without_a_sidebar() {
    let mut rt = sized(PiluzViewState::demo_daily_driver(), TILED);
    assert!(!shown(&rt, "org-switcher-trigger"));
    chord(&mut rt, 'o', true);
    settle(&mut rt);
    let card = element(&rt, "org-switcher").rect;
    assert_eq!((card[0], card[1]), (16.0, 48.0));
    assert!(within(card, [0.0, 0.0, TILED.0, TILED.1]));
}

/// Two unmuted Channels of `v`: the first with unread messages, the second made to have none.
fn channels(v: &mut PiluzViewState) -> (ChannelId, ChannelId) {
    let mut unmuted = v.sidebar.channels.iter_mut().filter(|c| !c.muted);
    let (Some(first), Some(second)) = (unmuted.next(), unmuted.next()) else {
        panic!("the demo has two Channels");
    };
    first.unread = 3;
    second.unread = 0;
    (first.id, second.id)
}

#[test]
fn the_channel_menu_offers_what_applies_under_its_own_button() {
    let mut v = PiluzViewState::demo_daily_driver();
    let (unread, read) = channels(&mut v);
    v.sidebar_open = None;
    for (id, has_unread) in [(unread, true), (read, false)] {
        let mut rt = runtime(v.clone());
        let button = format!("channel-actions-{}", id.0);
        rt.click(&button);
        frames(&mut rt, 3);
        assert_eq!(rt.state.channel_menu, Some(id));
        assert!(shown(&rt, "channel-menu/new-topic"));
        assert!(shown(&rt, "channel-menu/toggle-channel-mute"));
        assert_eq!(shown(&rt, "channel-menu/mark-read"), has_unread);
        let anchor = element(&rt, &button).rect;
        let menu = element(&rt, "channel-menu").rect;
        assert_eq!(menu[1], anchor[1] + anchor[3] + 4.0, "{menu:?} {anchor:?}");

        let at = focused(&rt);
        assert!(at.ends_with("channel-menu/new-topic"), "{at}");
        press(&mut rt, Key::Up);
        let at = focused(&rt);
        assert!(at.ends_with("toggle-channel-mute"), "{at}");

        press(&mut rt, Key::Escape);
        frames(&mut rt, 3);
        assert_eq!(rt.state.channel_menu, None);
        let at = focused(&rt);
        assert!(at.ends_with(&button), "{at}");

        rt.click(&button);
        frames(&mut rt, 3);
        click_outside(&mut rt);
        assert_eq!(rt.state.channel_menu, None);
    }
}

/// Settings, with the menu of the update frequency open in it.
fn frequency_menu() -> Window {
    let mut v = PiluzViewState::demo_daily_driver();
    v.show_settings = true;
    let mut rt = runtime(v);
    open_frequency_menu(&mut rt);
    rt
}

fn open_frequency_menu(rt: &mut Window) {
    rt.click("update-frequency");
    frames(rt, 3);
    assert!(shown(rt, "update-frequency-menu"));
}

#[test]
fn the_update_frequency_is_a_menu_of_three_intervals() {
    let mut rt = frequency_menu();
    let rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "menuitemradio")
        .filter_map(|e| e.label)
        .collect();
    assert_eq!(rows, ["1 day", "3 days", "7 days"]);
    let button = element(&rt, "update-frequency");
    assert_eq!(button.role, "button");
    assert_eq!(button.label.as_deref(), Some("1 day, How often to check"));
    assert_eq!(button.expanded, Some(true));
    let menu = element(&rt, "update-frequency-menu");
    assert_eq!(menu.role, "menu");
    let (above, below) = (button.rect[1] - 4.0, button.rect[1] + button.rect[3] + 4.0);
    let [_, top, _, height] = menu.rect;
    assert!(
        top == below || (top + height - above).abs() < 0.5,
        "{:?} {:?}",
        menu.rect,
        button.rect
    );

    rt.click("updates-three-days");
    frames(&mut rt, 3);
    assert!(!shown(&rt, "update-frequency-menu"));
    assert!(rt.state.show_settings);
    let button = element(&rt, "update-frequency");
    assert_eq!(button.label.as_deref(), Some("3 days, How often to check"));
    assert_eq!(button.expanded, Some(false));
    assert_eq!(
        element(&rt, "update-frequency/name").text.as_deref(),
        Some("3 days")
    );
    assert_eq!(
        rt.state.pending_settings,
        [SettingsChange::UpdateFrequency(UpdateFrequency::ThreeDays)]
    );

    // The menu opens at the value in use.
    open_frequency_menu(&mut rt);
    let at = focused(&rt);
    assert!(at.ends_with("updates-three-days"), "{at}");
    assert!(shown(&rt, "updates-three-days/check"));
    assert!(!shown(&rt, "updates-one-day/check"));
}

#[test]
fn the_keyboard_picks_an_update_frequency() {
    let mut rt = frequency_menu();
    for (key, row) in [
        (Key::Down, "updates-three-days"),
        (Key::Down, "updates-seven-days"),
        (Key::Down, "updates-one-day"),
        (Key::Up, "updates-seven-days"),
    ] {
        press(&mut rt, key);
        frames(&mut rt, 2);
        let at = focused(&rt);
        assert!(at.ends_with(row), "{at}, not {row}");
    }
    assert!(rt.state.pending_settings.is_empty(), "moving picks nothing");
    press(&mut rt, Key::Enter);
    frames(&mut rt, 3);
    assert_eq!(rt.state.update_frequency, UpdateFrequency::SevenDays);
    assert!(rt.state.show_settings && !rt.state.update_frequency_menu);
    let at = focused(&rt);
    assert!(at.ends_with("update-frequency"), "{at}");
}

#[test]
fn closing_the_update_frequency_menu_leaves_settings_open() {
    let mut rt = frequency_menu();
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Escape);
    frames(&mut rt, 3);
    assert!(!shown(&rt, "update-frequency-menu"));
    assert!(rt.state.show_settings, "one Escape closes one thing");
    let at = focused(&rt);
    assert!(at.ends_with("update-frequency"), "{at}");

    open_frequency_menu(&mut rt);
    click_outside(&mut rt);
    assert!(!rt.state.update_frequency_menu);
    assert!(rt.state.show_settings);
    assert!(rt.state.pending_settings.is_empty());
    assert_eq!(rt.state.update_frequency, UpdateFrequency::OneDay);

    press(&mut rt, Key::Escape);
    assert!(!rt.state.show_settings);
}

#[test]
fn the_update_frequency_menu_closes_with_settings() {
    let mut rt = frequency_menu();
    // Another Organization closes every dialog.
    chord(&mut rt, '2', false);
    assert!(!rt.state.show_settings && !rt.state.update_frequency_menu);
    assert!(!shown(&rt, "update-frequency-menu"));
    rt.click("open-settings");
    frames(&mut rt, 3);
    assert!(shown(&rt, "update-frequency"));
    assert!(!shown(&rt, "update-frequency-menu"));
}

#[test]
fn the_channel_button_shows_on_hover_and_always_without_hover() {
    let mut v = PiluzViewState::demo_daily_driver();
    let (id, _) = channels(&mut v);
    let mut rt = runtime(v.clone());
    let button = format!("channel-actions-{}", id.0);
    assert_eq!(element(&rt, &button).opacity, 0.0);
    let header = element(&rt, &format!("channel-{}/header", id.0)).rect;
    rt.pointer_move(header[0] + 20.0, header[1] + header[3] / 2.0);
    settle(&mut rt);
    assert_eq!(element(&rt, &button).opacity, 1.0);

    let mut rt = runtime(v);
    rt.set_touch_controls(true);
    settle(&mut rt);
    assert_eq!(element(&rt, &button).opacity, 1.0);
}

/// The opacity of the newest message's row of actions.
fn actions_opacity(rt: &Window) -> f32 {
    element(rt, "m107/meta/actions").opacity
}

#[test]
fn message_actions_show_on_hover_keyboard_selection_and_touch() {
    let mut rt = daily();
    assert_eq!(actions_opacity(&rt), 0.0);
    let row = element(&rt, "m107/meta/sender").rect;
    rt.pointer_move(row[0] + 2.0, row[1] + 2.0);
    settle(&mut rt);
    assert_eq!(actions_opacity(&rt), 1.0, "hovered");

    let mut rt = daily();
    rt.click("conversation-header/heading");
    text_key(&mut rt, "k");
    settle(&mut rt);
    assert_eq!(actions_opacity(&rt), 1.0, "selected by key");

    let mut rt = daily();
    rt.set_touch_controls(true);
    settle(&mut rt);
    assert_eq!(actions_opacity(&rt), 1.0, "no hover to wait for");

    let mut rt = daily();
    tap(&mut rt, "m107/meta/actions/star");
    assert!(matches!(
        rt.state.pending_actions.last(),
        Some(UiAction::ToggleStar(_))
    ));
}

#[test]
fn a_healthy_window_has_no_status_bar_and_each_exception_draws_one() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.status.connection = ConnectionState::Connected;
    for size in [SHORT, NARROW, TILED] {
        assert!(!shown(&sized(v.clone(), size), "status-bar"), "{size:?}");
    }

    for (connection, label) in [
        (ConnectionState::Offline, "Offline"),
        (ConnectionState::Connecting, "Connecting…"),
        (
            ConnectionState::Backoff {
                retry_in_ms: 4_200,
                attempt: 2,
            },
            "Reconnecting in 5 s",
        ),
    ] {
        let mut v = v.clone();
        v.status.connection = connection;
        let rt = runtime(v);
        let text = element(&rt, "status-bar/connection/label").text;
        assert_eq!(text.as_deref(), Some(label));
        assert!(!shown(&rt, "composer/offline"), "said once");
    }

    v.available_update = Some(UpdateNotice {
        version: "1.4.0".to_owned(),
        notes_url: None,
        install: UpdateInstall::Ready,
    });
    let rt = runtime(v.clone());
    assert!(shown(&rt, "status-bar/status-right/update-available"));
    assert!(!shown(&rt, "status-bar/connection"));

    // A refused sign-in has its banner. The bar keeps to the update.
    v.status.connection = ConnectionState::Offline;
    let account = AccountId("demo".to_owned());
    v.sign_in_required.insert(
        account,
        SignInPrompt {
            realm_url: "https://chat.zune.test/".to_owned(),
            reason: SignInReason::AuthRejected,
        },
    );
    let rt = runtime(v);
    assert!(shown(&rt, "signed-out"));
    assert!(shown(&rt, "status-bar/status-right/update-available"));
    assert!(!shown(&rt, "status-bar/connection"));
}
