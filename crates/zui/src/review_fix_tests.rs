//! Button surfaces, hidden Channel menus, focus after muting and after the remove question, and the
//! status bar in a narrow window.

use rune::{Color, Key, KeyEvent, Mods, Runtime};
use zmodel::{AccountId, ChannelId, ConnectionState, MessageId, UiAction};

use crate::all_org_search_tests::searched_view;
use crate::i18n::Tr;
use crate::layout_tests::{SHORT, TILED, element, press, resize, settle, show, sized, within};
use crate::shortcuts::modifier_name;
use crate::tests::{frames, runtime, switcher_click};
use crate::{
    EmojiPickerTarget, PiluzViewState, UpdateInstall, UpdateNotice, demo_daily_driver_app_state,
    supported_locales,
};

type Window = Runtime<PiluzViewState>;

fn focused(rt: &Window) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .map(|e| e.path)
        .unwrap_or_default()
}

fn command(rt: &mut Window, key: char, shift: bool) {
    rt.key(KeyEvent {
        key: Key::Command(key),
        mods: Mods {
            ctrl: true,
            cmd: true,
            shift,
            ..Mods::default()
        },
    });
    frames(rt, 3);
}

/// The fill of the nearest ancestor of the element at `suffix` that draws one.
fn surface_under(rt: &Window, suffix: &str) -> (Color, Color) {
    let elements = rt.elements();
    let found = element(rt, suffix);
    let mut up = found.parent;
    while let Some(i) = up {
        if elements[i].fill.a > 0.0 {
            return (found.fill, elements[i].fill);
        }
        up = elements[i].parent;
    }
    (found.fill, crate::theme::dark().content)
}

#[track_caller]
fn assert_stands_out(rt: &Window, suffix: &str) {
    let (fill, under) = surface_under(rt, suffix);
    assert!(fill.a > 0.0, "{suffix} has no fill");
    assert_ne!(fill, under, "{suffix} is drawn on its own colour");
}

#[test]
fn buttons_and_badges_differ_from_the_surface_under_them() {
    for selected in [false, true] {
        let mut v = PiluzViewState::demo_daily_driver();
        let with_widget = v
            .conversation
            .messages
            .iter()
            .position(|m| m.widget.is_some());
        let with_widget = with_widget.unwrap_or_else(|| panic!("the demo has a widget"));
        v.selected_message_index = selected.then_some(with_widget);
        let id = v.conversation.messages[with_widget].id.0;
        let rt = sized(v, (1100.0, 1600.0));
        let button = rt
            .elements()
            .into_iter()
            .find(|e| e.path.contains(&format!("/m{id}/")) && e.path.ends_with("/submit"));
        assert_stands_out(&rt, &button.unwrap_or_else(|| panic!("an Add button")).path);

        let mut v = PiluzViewState::demo_write();
        let last = v.conversation.messages.iter().rposition(|m| m.is_mine);
        let last = last.unwrap_or_else(|| panic!("the demo has an own message"));
        let id = v.conversation.messages[last].id;
        v.selected_message_index = selected.then_some(last);
        v.edit_box.message_id = Some(id);
        v.edit_box.loaded = true;
        let rt = sized(v, (1100.0, 1600.0));
        for button in ["save", "cancel"] {
            assert_stands_out(&rt, &format!("edit-actions/{button}"));
        }

        // The search of all Organizations, with another Organization's read-only rows.
        let mut v = searched_view();
        let foreign = v.conversation.messages.iter().rposition(|m| m.is_foreign());
        let foreign = foreign.unwrap_or_else(|| panic!("a row of another Organization"));
        v.selected_message_index = selected.then_some(foreign);
        let id = v.conversation.messages[foreign].id.0;
        let rt = sized(v, (1100.0, 1600.0));
        let badge = rt.elements().into_iter().find(|e| {
            e.path.contains(&format!("/m{id}@")) && e.path.ends_with("conversation-badge/open")
        });
        assert_stands_out(&rt, &badge.unwrap_or_else(|| panic!("a badge")).path);
    }
}

fn open_menu(rt: &mut Window, channel: ChannelId) {
    rt.click(&format!("channel-actions-{}", channel.0));
    frames(rt, 3);
    assert!(rt.find("channel-menu").is_some());
}

#[test]
fn a_hidden_channel_menu_does_not_come_back() {
    let app = demo_daily_driver_app_state();
    let mut rt = runtime(PiluzViewState::from_app_state(&app));
    let id = rt.state.sidebar.channels[0].id;

    open_menu(&mut rt, id);
    resize(&mut rt, TILED);
    resize(&mut rt, SHORT);
    assert_eq!(rt.state.channel_menu, None);
    assert!(rt.find("channel-menu").is_none());

    open_menu(&mut rt, id);
    let mut without = demo_daily_driver_app_state();
    for account in &mut without.accounts {
        account.channels.remove(&id);
    }
    rt.state.sync_from_app_state(&without);
    rt.state.sync_from_app_state(&app);
    settle(&mut rt);
    assert_eq!(rt.state.channel_menu, None);
}

#[test]
fn muting_a_channel_that_folds_away_focuses_the_muted_toggle() {
    let mut v = PiluzViewState::demo_daily_driver();
    let open = v.conversation.key.clone();
    let id = v
        .sidebar
        .channels
        .iter()
        .map(|c| c.id)
        .find(|id| !matches!(&open, Some(zmodel::ConversationKey::ChannelTopic { channel_id, .. }) if channel_id == id))
        .unwrap_or_else(|| panic!("a channel that is not open"));
    for c in &mut v.sidebar.channels {
        c.muted = false;
    }
    // With a muted Channel already, the section is there before and after.
    let already_muted = v.sidebar.channels.len() < 2;
    assert!(!already_muted);
    let mut rt = runtime(v);
    open_menu(&mut rt, id);
    rt.click("channel-menu/toggle-channel-mute");
    frames(&mut rt, 2);
    assert!(
        rt.state
            .pending_actions
            .contains(&UiAction::SetChannelMuted {
                channel_id: id,
                muted: true,
            })
    );
    for c in &mut rt.state.sidebar.channels {
        if c.id == id {
            c.muted = true;
        }
    }
    settle(&mut rt);
    let at = focused(&rt);
    assert!(at.ends_with("muted-channels-toggle"), "{at}");
}

fn ten_organizations() -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    let mut org = v.organizations[1].clone();
    org.active = false;
    v.organizations.truncate(1);
    v.organizations[0].active = false;
    for i in 2..=10 {
        org.account_id = AccountId(format!("extra-{i}"));
        v.organizations.push(org.clone());
    }
    v.organizations[9].active = true;
    v
}

#[test]
fn the_switcher_opens_with_the_active_row_in_view() {
    let mut rt = sized(ten_organizations(), TILED);
    command(&mut rt, 'o', true);
    settle(&mut rt);
    let row = element(&rt, "org-switcher-org-extra-10").rect;
    let list = element(&rt, "org-switcher/orgs").rect;
    assert!(within(row, list), "{row:?} outside {list:?}");
}

#[test]
fn o_leaves_an_open_picker_or_question_alone_and_the_chord_does_not() {
    let asking: [fn(&mut PiluzViewState); 3] = [
        |v| v.open_emoji_picker(EmojiPickerTarget::Composer),
        |v| v.confirm_delete = Some(MessageId(107)),
        |v| {
            v.confirm_remove = v
                .organizations
                .iter()
                .find(|o| o.active)
                .map(|o| o.account_id.clone())
        },
    ];
    for ask in asking {
        let mut v = PiluzViewState::demo_write();
        ask(&mut v);
        let mut rt = runtime(v);
        // Out of the picker's search field, where `o` would be typed.
        rt.update(|_, tx| tx.blur());
        frames(&mut rt, 2);
        press(&mut rt, Key::Text("o".to_owned()));
        assert!(!rt.state.show_org_switcher);
        command(&mut rt, 'o', true);
        assert!(rt.state.show_org_switcher);
    }
}

#[test]
fn a_number_chord_switches_from_the_shortcuts_help() {
    let mut v = PiluzViewState::demo_daily_driver();
    v.show_shortcuts_help = true;
    let second = v.organizations[1].account_id.clone();
    let mut rt = runtime(v);
    command(&mut rt, '2', false);
    assert!(
        rt.state
            .pending_actions
            .contains(&UiAction::SelectAccount(second))
    );
}

#[test]
fn the_modifier_is_named_for_the_platform() {
    assert_eq!(modifier_name(Tr::new("de"), true), "Cmd");
    assert_eq!(modifier_name(Tr::new("de"), false), "Strg");
    assert_eq!(modifier_name(Tr::new("en"), false), "Ctrl");
}

#[test]
fn a_narrow_status_bar_keeps_the_connection_text_whole_beside_an_update() {
    let mut rt = sized(PiluzViewState::demo_daily_driver(), TILED);
    for locale in supported_locales() {
        for install in [
            UpdateInstall::Manual,
            UpdateInstall::Available,
            UpdateInstall::Downloading,
            UpdateInstall::Ready,
            UpdateInstall::Restarting,
            UpdateInstall::Failed,
            UpdateInstall::RolledBack,
        ] {
            for connection in [
                ConnectionState::Offline,
                ConnectionState::Connecting,
                ConnectionState::Backoff {
                    attempt: 3,
                    retry_in_ms: 30_000,
                },
            ] {
                let mut v = PiluzViewState::demo_daily_driver();
                v.set_locale(locale);
                v.status.connection = connection;
                v.available_update = Some(UpdateNotice {
                    version: "0.2.0".to_owned(),
                    notes_url: Some("https://example.com/notes".to_owned()),
                    install,
                });
                show(&mut rt, v);
                let at = format!("{locale} {install:?} {connection:?}");
                let label = element(&rt, "status-bar/connection/label");
                assert!(!label.text_cut, "{at}");
                let window = [0.0, 0.0, TILED.0, TILED.1];
                let bar = element(&rt, "status-bar").rect;
                assert!(within(bar, window), "{at}: {bar:?}");
                for e in rt.elements() {
                    if !e.exiting && e.path.contains("status-bar/") {
                        assert!(within(e.rect, bar), "{at}: {} {:?}", e.path, e.rect);
                    }
                }
            }
        }
    }
}

#[test]
fn closing_the_remove_question_puts_the_sidebar_back() {
    let active = |v: &PiluzViewState| {
        let org = v.organizations.iter().find(|o| o.active);
        org.unwrap_or_else(|| panic!("an active Organization"))
            .account_id
            .clone()
    };
    for (size, before) in [(TILED, None), (SHORT, Some(false))] {
        for close in ["cancel-remove", "escape", "confirm-remove-org"] {
            let mut v = PiluzViewState::demo_daily_driver();
            v.sidebar_open = before;
            let id = active(&v);
            let mut rt = sized(v, size);
            command(&mut rt, 'o', true);
            rt.click("remove-org");
            settle(&mut rt);
            assert_eq!(rt.state.confirm_remove, Some(id), "{close}");
            if close == "escape" {
                press(&mut rt, Key::Escape);
            } else {
                rt.click(close);
            }
            settle(&mut rt);
            assert_eq!(rt.state.confirm_remove, None, "{close}");
            assert_eq!(rt.state.sidebar_open, before, "{close}");
            if close != "confirm-remove-org" {
                let at = focused(&rt);
                assert!(at.ends_with("toggle-sidebar"), "{close}: {at}");
            }
        }
    }
    // A sidebar that was showing stays, and Cancel goes back to the switcher's button.
    let mut rt = runtime(PiluzViewState::demo_daily_driver());
    switcher_click(&mut rt, "remove-org");
    settle(&mut rt);
    rt.click("cancel-remove");
    settle(&mut rt);
    let at = focused(&rt);
    assert!(at.ends_with("org-switcher-trigger"), "{at}");
}
