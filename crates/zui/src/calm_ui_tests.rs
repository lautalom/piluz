//! The Organization switcher, the Channel menu, the message actions that show on demand, and the
//! quiet status bar whose connection and update items appear only on exception.

use rune::{Key, KeyEvent, Mods, Runtime, TextEdit};
use zmodel::{AccountId, ChannelId, ConnectionState, UiAction};

use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    NARROW, SHORT, TILED, assert_apart, assert_audit_clean, element, press, settle, show, sized,
    within,
};
use crate::settings::SettingsSection;
use crate::tests::{frames, runtime, tap};
use crate::{
    ChannelTopicFilterState, PiluzViewState, SettingsChange, SignInPrompt, SignInReason,
    UpdateFrequency, UpdateInstall, UpdateNotice,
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
    assert!(!rt.state.is_org_switcher_open());
    let at = focused(&rt);
    assert!(at.ends_with("org-switcher-trigger"), "{at}");

    chord(&mut rt, 'o', true);
    assert!(shown(&rt, "org-switcher"));
    chord(&mut rt, 'o', true);
    assert!(!rt.state.is_org_switcher_open());

    text_key(&mut rt, "o");
    assert!(shown(&rt, "org-switcher"));
    text_key(&mut rt, "o");
    assert!(!rt.state.is_org_switcher_open());

    rt.click("org-switcher-trigger");
    frames(&mut rt, 3);
    click_outside(&mut rt);
    assert!(!rt.state.is_org_switcher_open());
}

#[test]
fn the_chord_opens_the_switcher_from_a_text_field_and_a_dialog_but_o_does_not() {
    let mut rt = daily();
    rt.click("composer/body");
    text_key(&mut rt, "o");
    assert!(!rt.state.is_org_switcher_open(), "typed, not a command");
    assert!(rt.state.composer.body.text.ends_with('o'));
    chord(&mut rt, 'o', true);
    assert!(rt.state.is_org_switcher_open());
    press(&mut rt, Key::Escape);

    rt.click("open-settings");
    frames(&mut rt, 3);
    text_key(&mut rt, "o");
    assert!(!rt.state.is_org_switcher_open(), "a dialog is open");
    chord(&mut rt, 'o', true);
    assert!(rt.state.is_org_switcher_open());
    assert!(
        !rt.state.is_settings_open(),
        "the switcher replaces the dialog"
    );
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
    rt.state.drain_intents();
    text_key(&mut rt, " ");
    assert!(!rt.state.is_org_switcher_open());
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::SelectAccount(AccountId("labs".to_owned()))]
    );

    let mut rt = daily();
    chord(&mut rt, 'o', true);
    chord(&mut rt, '2', false);
    assert!(!rt.state.is_org_switcher_open());
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [UiAction::SelectAccount(AccountId("labs".to_owned()))]
    );
}

#[test]
fn the_button_beside_an_organization_asks_for_a_window() {
    let labs = AccountId("labs".to_owned());
    let mut rt = daily();
    rt.click("org-switcher-trigger");
    settle(&mut rt);
    let button = element(&rt, "org-switcher-new-window-labs");
    assert_eq!(button.rect[2..], [24.0, 24.0]);
    assert!(!button.path.contains("org-switcher-org-labs"), "a sibling");
    rt.state.drain_intents();
    rt.click("org-switcher-new-window-labs");
    frames(&mut rt, 3);
    assert_eq!(
        crate::intent::test_support::last_new_window(&rt.state),
        Some(labs.clone())
    );
    assert!(!rt.state.is_org_switcher_open());
    assert!(
        crate::intent::test_support::ui_actions(&rt.state).is_empty(),
        "it switches nothing"
    );

    // With the keyboard: Tab goes on to the button, and the arrows leave it for the next row.
    rt.state.drain_intents();
    chord(&mut rt, 'o', true);
    let at = |rt: &Window, key: &str| {
        let at = focused(rt);
        assert!(at.ends_with(key), "{at} is not {key}");
    };
    at(&rt, "org-switcher-org-demo");
    press(&mut rt, Key::Tab);
    at(&rt, "org-switcher-new-window-demo");
    press(&mut rt, Key::Down);
    at(&rt, "org-switcher-org-labs");
    press(&mut rt, Key::Tab);
    at(&rt, "org-switcher-new-window-labs");
    press(&mut rt, Key::Up);
    at(&rt, "org-switcher-org-demo");
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Tab);
    press(&mut rt, Key::Enter);
    frames(&mut rt, 3);
    assert_eq!(
        crate::intent::test_support::last_new_window(&rt.state),
        Some(labs)
    );
    rt.state.drain_intents();
    assert!(!rt.state.is_org_switcher_open());

    chord(&mut rt, 'o', true);
    press(&mut rt, Key::Tab);
    press(&mut rt, Key::Escape);
    frames(&mut rt, 3);
    assert!(!rt.state.is_org_switcher_open());
    at(&rt, "org-switcher-trigger");
    assert_eq!(
        crate::intent::test_support::last_new_window(&rt.state),
        None
    );
}

#[test]
fn one_organization_alone_has_no_window_button() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.organizations.truncate(1);
    let mut rt = runtime(v);
    rt.click("org-switcher-trigger");
    frames(&mut rt, 3);
    assert!(shown(&rt, "org-switcher-org-demo"));
    assert!(!shown(&rt, "org-switcher-new-window-demo"));
}

#[test]
fn the_window_buttons_fit_and_are_named_in_every_locale() {
    let base = PiluzViewState::demo_daily_driver();
    let mut rt = sized(base.clone(), NARROW);
    for locale in translated_and_english_locales() {
        let mut v = base.clone();
        v.set_locale(locale);
        show(&mut rt, v);
        chord(&mut rt, 'o', true);
        settle(&mut rt);
        let list = element(&rt, "org-switcher/orgs").rect;
        let mut labels = Vec::new();
        for org in rt.state.organizations.clone() {
            let id = &org.account_id;
            let (choose, open) = (
                format!("org-switcher-org-{id}"),
                format!("org-switcher-new-window-{id}"),
            );
            assert_apart(&rt, locale, list, &[&choose, &open]);
            let label = element(&rt, &open).label.unwrap_or_default();
            assert!(label.contains(&org.name), "{locale}: {label}");
            labels.push(label);
        }
        labels.dedup();
        assert_eq!(labels.len(), 2, "{locale}: {labels:?}");
        assert_audit_clean(&rt, locale);
    }
}

#[test]
fn another_window_starts_with_the_settings_and_hands_back_what_it_changes() {
    let mut main = PiluzViewState::demo_daily_driver();
    main.set_locale("de");
    main.shared.prefs.notifications_muted = true;
    main.shared.prefs.sidebar_width = Some(300);
    main.open_settings();
    let mut other = main.for_new_window();
    assert_eq!(other.effective_locale(), "de");
    assert!(other.shared.prefs.notifications_muted && !other.is_settings_open());
    assert_eq!(other.shared.prefs.sidebar_width, Some(300));

    let change = SettingsChange::SidebarWidth(Some(250));
    other.push_intent(crate::HostIntent::Settings(change.clone()));
    other.push_intent(crate::HostIntent::Update(crate::UpdateIntent::OpenNotes));
    other.push_intent(crate::HostIntent::Update(
        crate::UpdateIntent::CancelDownload,
    ));
    other.push_intent(crate::HostIntent::Update(crate::UpdateIntent::CheckNow));
    other.push_intent(crate::HostIntent::Update(crate::UpdateIntent::DismissError));
    assert!(!other.hand_over_to_main(&mut main));
    assert!(
        crate::intent::test_support::has_update(&main, crate::UpdateIntent::CancelDownload)
            && !crate::intent::test_support::has_update(
                &other,
                crate::UpdateIntent::CancelDownload
            )
    );
    assert!(
        crate::intent::test_support::has_update(&main, crate::UpdateIntent::CheckNow)
            && !crate::intent::test_support::has_update(&other, crate::UpdateIntent::CheckNow)
    );
    assert!(
        crate::intent::test_support::has_update(&main, crate::UpdateIntent::DismissError)
            && !crate::intent::test_support::has_update(&other, crate::UpdateIntent::DismissError)
    );
    assert_eq!(
        crate::intent::test_support::settings_changes(&main),
        [change]
    );
    assert!(crate::intent::test_support::settings_changes(&other).is_empty());
    assert!(
        crate::intent::test_support::has_update(&main, crate::UpdateIntent::OpenNotes)
            && !crate::intent::test_support::has_update(&other, crate::UpdateIntent::OpenNotes)
    );

    // The form opens in the main window, but not over a sign-in that is under way there.
    other.open_login();
    assert!(other.hand_over_to_main(&mut main));
    assert!(main.login.open && !other.login.open);
    main.login.submitting = true;
    main.login.email = TextEdit::new("me@zune.test");
    other.open_login();
    assert!(other.hand_over_to_main(&mut main));
    assert_eq!(main.login.email.text, "me@zune.test");
    assert!(main.login.submitting && !other.login.open);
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
        assert_eq!(rt.state.channel_menu(), Some(id));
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
        assert_eq!(rt.state.channel_menu(), None);
        let at = focused(&rt);
        assert!(at.ends_with(&button), "{at}");

        rt.click(&button);
        frames(&mut rt, 3);
        click_outside(&mut rt);
        assert_eq!(rt.state.channel_menu(), None);
    }
}

/// Settings, with the menu of the update frequency open in it.
fn frequency_menu() -> Window {
    let mut v = PiluzViewState::demo_daily_driver();
    v.open_settings();
    v.open_settings_at(SettingsSection::About);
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
    assert!(rt.state.is_settings_open());
    let button = element(&rt, "update-frequency");
    assert_eq!(button.label.as_deref(), Some("3 days, How often to check"));
    assert_eq!(button.expanded, Some(false));
    assert_eq!(
        element(&rt, "update-frequency/name").text.as_deref(),
        Some("3 days")
    );
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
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
    assert!(
        crate::intent::test_support::settings_changes(&rt.state).is_empty(),
        "moving picks nothing"
    );
    press(&mut rt, Key::Enter);
    frames(&mut rt, 3);
    assert_eq!(
        rt.state.shared.prefs.update_frequency,
        UpdateFrequency::SevenDays
    );
    assert!(
        rt.state.is_settings_open()
            && !rt
                .state
                .settings_overlay()
                .is_some_and(|s| s.menu == Some(crate::SettingsMenu::UpdateFrequency))
    );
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
    assert!(rt.state.is_settings_open(), "one Escape closes one thing");
    let at = focused(&rt);
    assert!(at.ends_with("update-frequency"), "{at}");

    open_frequency_menu(&mut rt);
    click_outside(&mut rt);
    assert!(
        !rt.state
            .settings_overlay()
            .is_some_and(|s| s.menu == Some(crate::SettingsMenu::UpdateFrequency))
    );
    assert!(rt.state.is_settings_open());
    assert!(crate::intent::test_support::settings_changes(&rt.state).is_empty());
    assert_eq!(
        rt.state.shared.prefs.update_frequency,
        UpdateFrequency::OneDay
    );

    press(&mut rt, Key::Escape);
    assert!(!rt.state.is_settings_open());
}

#[test]
fn the_update_frequency_menu_closes_with_settings() {
    let mut rt = frequency_menu();
    // Another Organization closes every dialog.
    chord(&mut rt, '2', false);
    assert!(
        !rt.state.is_settings_open()
            && !rt
                .state
                .settings_overlay()
                .is_some_and(|s| s.menu == Some(crate::SettingsMenu::UpdateFrequency))
    );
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
    let buttons = [
        format!("channel-actions-{}", id.0),
        format!("channel-filter-{}", id.0),
    ];
    let opacities = |rt: &Window| buttons.each_ref().map(|key| element(rt, key).opacity);
    assert_eq!(opacities(&rt), [0.0, 0.0]);
    let header = element(&rt, &format!("channel-{}/header", id.0)).rect;
    rt.pointer_move(header[0] + 20.0, header[1] + header[3] / 2.0);
    settle(&mut rt);
    assert_eq!(opacities(&rt), [1.0, 1.0]);

    let mut rt = runtime(v.clone());
    rt.set_touch_controls(true);
    settle(&mut rt);
    assert_eq!(opacities(&rt), [1.0, 1.0]);

    v.open_overlay(crate::ActiveOverlay::ChannelMenu(id));
    let mut rt = runtime(v.clone());
    settle(&mut rt);
    assert_eq!(opacities(&rt), [1.0, 1.0], "beside the open menu");
    v.close_overlay();

    v.channel_topic_filter = Some(ChannelTopicFilterState {
        channel_id: id,
        query: TextEdit::default(),
    });
    let mut rt = runtime(v);
    settle(&mut rt);
    assert_eq!(opacities(&rt), [0.0, 1.0], "while it filters the Topics");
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
        crate::intent::test_support::ui_actions(&rt.state)
            .last()
            .cloned(),
        Some(UiAction::ToggleStar(_))
    ));
}

#[test]
fn a_healthy_window_shows_only_the_quiet_mcp_indicator_and_each_exception_draws_in_the_bar() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.status.connection = ConnectionState::Connected;
    for size in [SHORT, NARROW, TILED] {
        let rt = sized(v.clone(), size);
        assert!(shown(&rt, "status-bar/mcp-indicator"), "{size:?}");
        assert!(!shown(&rt, "status-bar/connection"), "{size:?}");
        assert!(
            !shown(&rt, "status-bar/status-right/update-available"),
            "{size:?}"
        );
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

    v.shared.available_update = Some(UpdateNotice {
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
    v.shared.sign_in_required.insert(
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

#[test]
fn the_settings_chord_opens_settings_from_anywhere_and_keeps_the_draft() {
    let mut rt = daily();
    chord(&mut rt, ',', true);
    assert!(!rt.state.is_settings_open(), "Shift makes it another chord");

    rt.click("composer/body");
    text_key(&mut rt, "x");
    let draft = rt.state.composer.body.text.clone();
    chord(&mut rt, ',', false);
    assert!(shown(&rt, "settings"));
    assert_eq!(rt.state.composer.body.text, draft);
    chord(&mut rt, ',', false);
    assert!(rt.state.is_settings_open(), "a second press keeps it open");
    press(&mut rt, Key::Escape);
    frames(&mut rt, 3);
    assert!(!rt.state.is_settings_open());
    assert!(focused(&rt).ends_with("composer/body"), "{}", focused(&rt));

    chord(&mut rt, 'o', true);
    assert!(shown(&rt, "org-switcher"));
    chord(&mut rt, ',', false);
    assert!(rt.state.is_settings_open() && !rt.state.is_org_switcher_open());
    press(&mut rt, Key::Escape);
    frames(&mut rt, 3);

    rt.state.open_shortcuts_help();
    frames(&mut rt, 3);
    chord(&mut rt, ',', false);
    assert!(rt.state.is_settings_open() && !rt.state.is_shortcuts_help_open());
}
