//! The "New direct message" picker.

use rune::{A11yAuditOptions, ElementInfo, Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use zmodel::{AccountId, AppState, ConversationKey, UiAction, UserId, UserSummary};

use crate::a11y_tests::{assert_clean, in_locale};
use crate::tests::{Live, frames, runtime};
use crate::{
    ComposerMode, DM_PICKER_LIMIT, DmPickerState, PiluzViewState, demo_daily_driver_app_state,
};

const ME: UserId = UserId(10);
const IAGO: UserId = UserId(8);
const CORDELIA: UserId = UserId(9);
/// "Baco Conti": "co" is inside the first name, and the name sorts before "Cordelia Lear".
const BACO: UserId = UserId(30);
const SAM_A: UserId = UserId(31);
const SAM_B: UserId = UserId(32);
const DEACTIVATED: UserId = UserId(33);
const SYSTEM_BOT: UserId = UserId(34);

fn app() -> AppState {
    let mut app = demo_daily_driver_app_state();
    for (id, name, is_bot, is_active) in [
        (BACO, "Baco Conti", false, true),
        (SAM_A, "Sam Smith", false, true),
        (SAM_B, "Sam Smith", false, true),
        (DEACTIVATED, "Coral Gone", false, false),
        (SYSTEM_BOT, "Notification Bot", true, false),
    ] {
        app.accounts[0].users.insert(
            id,
            UserSummary {
                id,
                full_name: name.to_owned(),
                is_bot,
                is_active,
                avatar_url: None,
            },
        );
    }
    app
}

fn press(rt: &mut Runtime<PiluzViewState>, key: Key) {
    rt.key(KeyEvent::from(key));
    frames(rt, 1);
}

fn type_text(rt: &mut Runtime<PiluzViewState>, s: &str) {
    for c in s.chars() {
        press(rt, Key::Text(c.to_string()));
    }
}

/// The demo with the picker opened from the sidebar.
fn opened() -> Runtime<PiluzViewState> {
    let mut rt = runtime(PiluzViewState::from_app_state(&app()));
    rt.click("new-dm");
    frames(&mut rt, 3);
    assert!(rt.find("dm-picker").is_some());
    rt
}

fn rows(rt: &Runtime<PiluzViewState>) -> Vec<ElementInfo> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.contains("dm-picker-list/") && e.role == "checkbox")
        .collect()
}

fn names(rt: &Runtime<PiluzViewState>) -> Vec<String> {
    rows(rt).into_iter().filter_map(|e| e.label).collect()
}

fn opened_conversation(rt: &mut Runtime<PiluzViewState>) -> Vec<Vec<UserId>> {
    crate::intent::test_support::drain_ui_actions(&mut rt.state)
        .into_iter()
        .filter_map(|a| match a {
            UiAction::OpenConversation(ConversationKey::DirectMessage(users)) => Some(users),
            _ => None,
        })
        .collect()
}

#[test]
fn opens_from_the_sidebar_with_the_search_focused() {
    let mut rt = runtime(PiluzViewState::from_app_state(&app()));
    rt.click("composer/controls/emoji");
    assert!(rt.state.emoji_picker.is_some());
    rt.click("new-dm");
    frames(&mut rt, 3);
    assert!(rt.state.emoji_picker.is_none());
    type_text(&mut rt, "iago");
    let typed = rt.state.dm_picker().map(|p| p.search.text.clone());
    assert_eq!(typed.as_deref(), Some("iago"));

    let mut empty = runtime(PiluzViewState::from_app_state(&AppState::default()));
    assert!(empty.find("new-dm").is_none(), "no Organization");
    frames(&mut empty, 1);
}

#[test]
fn lists_active_people_and_the_current_user_with_prefix_matches_first() {
    let mut rt = opened();
    let all = names(&rt);
    assert!(all.contains(&"Ada Lovelace (you)".to_owned()), "{all:?}");
    assert!(all.contains(&"Baco Conti".to_owned()));
    for hidden in ["Coral Gone", "Notification Bot"] {
        assert!(!all.iter().any(|n| n.contains(hidden)), "{all:?}");
    }

    type_text(&mut rt, "CO");
    let found = names(&rt);
    let at = |name: &str| found.iter().position(|n| n == name);
    assert!(at("Cordelia Lear").is_some(), "{found:?}");
    assert!(at("Cordelia Lear") < at("Baco Conti"), "{found:?}");
    assert_eq!(found.last().map(String::as_str), Some("Baco Conti"));

    type_text(&mut rt, "zzz");
    assert!(rows(&rt).is_empty());
    assert!(rt.find("dm-picker-empty").is_some());
    press(&mut rt, Key::Enter);
    assert!(opened_conversation(&mut rt).is_empty());
    assert!(rt.state.dm_picker().is_some(), "nobody to message");
}

#[test]
fn the_current_user_is_listed_even_when_marked_inactive() {
    let mut app = app();
    if let Some(me) = app.accounts[0].users.get_mut(&ME) {
        me.is_active = false;
    }
    let v = PiluzViewState::from_app_state(&app);
    assert!(v.active_users.iter().any(|u| u.id == ME));
    assert!(!v.active_users.iter().any(|u| u.id == DEACTIVATED));
    assert!(!v.active_users.iter().any(|u| u.id == SYSTEM_BOT));
}

#[test]
fn long_lists_are_capped() {
    let mut app = app();
    for n in 100..160 {
        app.accounts[0].users.insert(
            UserId(n),
            UserSummary {
                id: UserId(n),
                full_name: format!("Person {n}"),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            },
        );
    }
    let mut rt = runtime(PiluzViewState::from_app_state(&app));
    rt.click("new-dm");
    frames(&mut rt, 3);
    assert_eq!(rows(&rt).len(), DM_PICKER_LIMIT);
}

#[test]
fn return_without_a_selection_opens_the_top_match() {
    let mut rt = opened();
    type_text(&mut rt, "co");
    press(&mut rt, Key::Enter);
    assert_eq!(opened_conversation(&mut rt), [vec![CORDELIA, ME]]);
    assert!(rt.state.dm_picker().is_none());
}

#[test]
fn one_person_or_oneself_opens_from_the_button() {
    let mut rt = opened();
    let start = |rt: &Runtime<PiluzViewState>| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("dm-picker-start"))
            .is_some_and(|e| !e.disabled)
    };
    assert!(!start(&rt), "disabled with nobody selected");
    rt.click("dm-picker-start");
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
    rt.click("dm-user-8");
    assert!(start(&rt));
    rt.click("dm-picker-start");
    assert_eq!(opened_conversation(&mut rt), [vec![IAGO, ME]]);

    let mut rt = opened();
    rt.click("dm-user-10");
    rt.click("dm-picker-start");
    assert_eq!(opened_conversation(&mut rt), [vec![ME]], "a self-DM");
}

#[test]
fn a_group_is_built_with_chips_and_people_can_be_taken_out() {
    let mut rt = opened();
    for key in ["dm-user-8", "dm-user-9", "dm-user-30"] {
        rt.click(key);
    }
    assert_eq!(
        rows(&rt).iter().filter(|r| r.role == "checkbox").count(),
        rows(&rt).len()
    );
    assert_eq!(rt.find_all_by_role("button", "Baco Conti, remove").len(), 1);
    rt.click("dm-chip-30");
    assert!(
        rt.state
            .dm_picker()
            .as_ref()
            .is_some_and(|p| p.selected == [IAGO, CORDELIA])
    );
    // Pressing the row again also takes the person out.
    rt.click("dm-user-30");
    rt.click("dm-user-30");
    rt.click("dm-picker-search");
    press(&mut rt, Key::Enter);
    assert_eq!(opened_conversation(&mut rt), [vec![IAGO, CORDELIA, ME]]);
}

#[test]
fn picking_someone_clears_the_search_and_keeps_typing_in_it() {
    let picker = |rt: &Runtime<PiluzViewState>| match &rt.state.dm_picker() {
        Some(p) => (p.search.text.clone(), p.selected.clone()),
        None => panic!("the picker is open"),
    };
    let mut rt = opened();
    type_text(&mut rt, "iago");
    rt.click("dm-user-8");
    assert_eq!(picker(&rt), (String::new(), vec![IAGO]));
    type_text(&mut rt, " cordelia");
    assert_eq!(picker(&rt), (" cordelia".to_owned(), vec![IAGO]));
    assert_eq!(names(&rt), ["Cordelia Lear"]);
    rt.click("dm-user-9");
    assert_eq!(picker(&rt), (String::new(), vec![IAGO, CORDELIA]));

    // Taking someone out, by the row or the chip, keeps the search text.
    type_text(&mut rt, "cord");
    rt.click("dm-user-9");
    type_text(&mut rt, "e");
    assert_eq!(picker(&rt), ("corde".to_owned(), vec![IAGO]));
    rt.click("dm-chip-8");
    type_text(&mut rt, "l");
    assert_eq!(picker(&rt), ("cordel".to_owned(), vec![]));
}

#[test]
fn search_ignores_accents() {
    let mut app = app();
    for (id, name) in [
        (50, "Iván García"),
        (51, "Iva\u{301}n Garci\u{301}a"),
        (52, "Ñandú Pérez"),
    ] {
        app.accounts[0].users.insert(
            UserId(id),
            UserSummary {
                id: UserId(id),
                full_name: name.to_owned(),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            },
        );
    }
    for (query, ids) in [
        ("ivan garc", vec![50, 51]),
        ("iván garc", vec![50, 51]),
        ("IVA\u{301}N", vec![50, 51]),
        ("nandu", vec![52]),
        ("ñandú", vec![52]),
        ("perez", vec![52]),
    ] {
        let mut v = PiluzViewState::from_app_state(&app);
        v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState {
            search: TextEdit::new(query),
            selected: Vec::new(),
        }));
        let rt = runtime(v);
        let mut found: Vec<String> = rows(&rt).into_iter().filter_map(|r| r.key).collect();
        found.sort();
        let expected: Vec<String> = ids.iter().map(|id| format!("dm-user-{id}")).collect();
        assert_eq!(found, expected, "{query:?}");
    }
}

/// The picker's rows for `query`, from the top, in an Organization of only `people`.
fn found(people: &[(u64, &str)], query: &str) -> Vec<String> {
    let mut app = app();
    let users = &mut app.accounts[0].users;
    users.retain(|id, _| *id == ME);
    for (id, name) in people {
        let id = UserId(*id);
        let user = UserSummary {
            id,
            full_name: (*name).to_owned(),
            is_bot: false,
            is_active: true,
            avatar_url: None,
        };
        users.insert(id, user);
    }
    let mut v = PiluzViewState::from_app_state(&app);
    v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState {
        search: TextEdit::new(query),
        selected: Vec::new(),
    }));
    names(&runtime(v))
}

#[test]
fn close_matches_come_after_the_names_with_the_search_in_them() {
    // Each would come first by name.
    let people = [
        (60, "Karcis Two"),
        (61, "Gacria Swapped"),
        (62, "Mia García"),
        (63, "Garcia Plain"),
        (64, "García Accented"),
        (65, "Unrelated Person"),
    ];
    assert_eq!(
        found(&people, "garcía"),
        [
            "García Accented",
            "Garcia Plain",
            "Mia García",
            "Gacria Swapped",
            "Karcis Two",
        ]
    );
    assert_eq!(found(&people, "acn"), Vec::<String>::new());
    assert_eq!(found(&people, "xq"), Vec::<String>::new());
    assert_eq!(found(&people, "qwertyui"), Vec::<String>::new());
}

#[test]
fn a_typo_finds_namesakes_apart_and_return_opens_the_closest() {
    let people = [(70, "Sam Smith"), (71, "Sam Smith"), (72, "Sam Smythe")];
    for query in ["sam smiht", "smith sam"] {
        assert_eq!(
            found(&people, query),
            ["Sam Smith (#70)", "Sam Smith (#71)", "Sam Smythe"],
            "{query}"
        );
    }

    let mut rt = opened();
    type_text(&mut rt, "crodelia");
    assert_eq!(names(&rt), ["Cordelia Lear"]);
    press(&mut rt, Key::Enter);
    assert_eq!(opened_conversation(&mut rt), [vec![CORDELIA, ME]]);
}

#[test]
fn return_opens_the_name_spelled_as_typed() {
    const IVAN_PLAIN: UserId = UserId(50);
    const IVAN_ACCENTED: UserId = UserId(51);
    let mut app = app();
    for (id, name) in [(IVAN_PLAIN, "Ivan Petrov"), (IVAN_ACCENTED, "Iván García")] {
        app.accounts[0].users.insert(
            id,
            UserSummary {
                id,
                full_name: name.to_owned(),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            },
        );
    }
    for (query, expected, order) in [
        ("iván", IVAN_ACCENTED, ["Iván García", "Ivan Petrov"]),
        ("ivan", IVAN_PLAIN, ["Ivan Petrov", "Iván García"]),
    ] {
        let mut rt = runtime(PiluzViewState::from_app_state(&app));
        rt.click("new-dm");
        frames(&mut rt, 3);
        type_text(&mut rt, query);
        assert_eq!(names(&rt), order, "{query}");
        press(&mut rt, Key::Enter);
        let opened = opened_conversation(&mut rt);
        assert!(
            matches!(opened.as_slice(), [users] if users.contains(&expected)),
            "{query}: {opened:?}"
        );
    }
}

#[test]
fn starting_a_conversation_leaves_a_new_topic_and_focuses_the_composer() {
    let mut live = Live::new(app());
    crate::tests::channel_menu_click(&mut live.rt, 3, "new-topic");
    assert!(matches!(
        live.rt.state.composer.mode,
        Some(ComposerMode::NewTopic { .. })
    ));
    live.rt.click("new-dm");
    frames(&mut live.rt, 3);
    type_text(&mut live.rt, "iago");
    press(&mut live.rt, Key::Enter);
    assert!(!matches!(
        live.rt.state.composer.mode,
        Some(ComposerMode::NewTopic { .. })
    ));
    let actions = crate::intent::test_support::drain_ui_actions(&mut live.rt.state);
    for a in actions {
        zmodel::reduce(&mut live.app, zmodel::ModelInput::Ui(a));
    }
    live.sync();
    assert_eq!(
        live.rt.state.conversation.key,
        Some(ConversationKey::direct_message([IAGO, ME]))
    );
    type_text(&mut live.rt, "hi");
    assert_eq!(live.rt.state.composer.body.text, "hi");
}

#[test]
fn escape_closes_the_picker_and_nothing_else() {
    let mut rt = opened();
    rt.state.search.replace_text("kept");
    rt.state.close_overlay();
    let messages = rt.state.conversation.messages.len();
    let draft = rt.state.composer.body.text.clone();
    press(&mut rt, Key::Escape);
    assert!(rt.state.dm_picker().is_none(), "with the search focused");
    assert_eq!(rt.state.search.text, "kept");
    assert_eq!(rt.state.conversation.messages.len(), messages);
    assert_eq!(rt.state.composer.body.text, draft);
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());

    // Also after picking someone, and by the close button.
    rt.click("new-dm");
    frames(&mut rt, 3);
    rt.click("dm-user-8");
    press(&mut rt, Key::Escape);
    assert!(rt.state.dm_picker().is_none(), "after picking someone");
    rt.click("new-dm");
    frames(&mut rt, 3);
    rt.click("dm-picker-close");
    assert!(rt.state.dm_picker().is_none());
    assert_eq!(rt.state.search.text, "kept");
}

#[test]
fn single_key_shortcuts_stay_off_while_the_picker_is_open() {
    let mut rt = opened();
    rt.click("dm-user-8");
    for key in ["i", "a", "s", "m", "j", "r", "/", "?", "M"] {
        press(&mut rt, Key::Text(key.to_owned()));
    }
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
    assert!(!rt.state.is_shortcuts_help_open());
    assert!(rt.state.dm_picker().is_some());
}

#[test]
fn switching_organizations_and_signing_in_close_the_picker() {
    let mut rt = opened();
    rt.key(KeyEvent {
        key: Key::Command('2'),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    frames(&mut rt, 1);
    assert!(rt.state.dm_picker().is_none());
    assert!(matches!(
        crate::intent::test_support::ui_actions(&rt.state).as_slice(),
        [UiAction::SelectAccount(AccountId(id))] if id == "labs"
    ));

    // A switch that starts elsewhere, such as a clicked notification.
    let mut live = Live::new(app());
    live.rt
        .state
        .open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState::new()));
    live.app.active_account = Some(AccountId("labs".to_owned()));
    live.sync();
    assert!(live.rt.state.dm_picker().is_none());
    assert!(
        live.rt
            .state
            .active_users
            .iter()
            .any(|u| u.id == UserId(20))
    );

    let mut v = PiluzViewState::from_app_state(&app());
    v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState::new()));
    v.open_login();
    assert!(v.login.open && v.dm_picker().is_none());
}

#[test]
fn someone_deactivated_while_selected_leaves_the_selection() {
    let mut live = Live::new(app());
    live.rt
        .state
        .open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState {
            selected: vec![IAGO, BACO],
            ..DmPickerState::new()
        }));
    live.change(|acct| {
        if let Some(u) = acct.users.get_mut(&BACO) {
            u.is_active = false;
        }
    });
    assert!(
        live.rt
            .state
            .dm_picker()
            .as_ref()
            .is_some_and(|p| p.selected == [IAGO])
    );
}

#[test]
fn people_with_the_same_name_are_told_apart() {
    let mut rt = opened();
    type_text(&mut rt, "sam");
    assert_eq!(names(&rt), ["Sam Smith (#31)", "Sam Smith (#32)"]);
    rt.click("dm-user-32");
    press(&mut rt, Key::Escape);
    let mut rt = opened();
    rt.click("dm-user-32");
    assert_eq!(
        rt.find_all_by_role("button", "Sam Smith (#32), remove")
            .len(),
        1
    );
    rt.click("dm-picker-start");
    assert_eq!(opened_conversation(&mut rt), [vec![ME, SAM_B]]);
}

#[test]
fn everything_is_reachable_in_a_short_window() {
    let mut v = PiluzViewState::from_app_state(&app());
    v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState {
        selected: vec![IAGO, CORDELIA, BACO, SAM_A, SAM_B, ME],
        ..DmPickerState::new()
    }));
    let mut rt = Runtime::new(v, crate::view, (941.0, 508.0), Env::new(true, 1.0));
    for _ in 0..6 {
        rt.settle_all();
        frames(&mut rt, 1);
    }
    let rect = |key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .map(|e| e.rect)
            .unwrap_or_else(|| panic!("no element {key:?}"))
    };
    let [x, y, w, h] = rect("dm-picker");
    assert!(y >= 0.0 && y + h <= 508.0, "{y} {h}");
    assert!((x + w / 2.0 - 941.0 / 2.0).abs() < 1.0, "centered: {x} {w}");
    let mut bottom = y;
    for key in [
        "dm-picker-close",
        "dm-picker-selected",
        "dm-picker-search",
        "dm-picker-list",
        "dm-picker-start",
    ] {
        let [_, ky, _, kh] = rect(key);
        assert!(ky >= bottom, "{key} overlaps the control above it");
        assert!(ky + kh <= y + h, "{key} is cut off");
        bottom = ky + kh;
    }
    assert!(rect("dm-picker-list")[3] >= 56.0, "two rows show");
    rt.click("dm-picker-start");
    assert_eq!(opened_conversation(&mut rt).len(), 1);
}

/// A full list may not squeeze the controls above and below it, with or without chips.
#[test]
fn a_full_list_leaves_the_search_field_its_height() {
    let mut app = app();
    for n in 0..DM_PICKER_LIMIT as u64 + 6 {
        let id = UserId(500 + n);
        app.accounts[0].users.insert(
            id,
            UserSummary {
                id,
                full_name: format!("Person With A Longer Name {n:02}"),
                is_bot: false,
                is_active: true,
                avatar_url: None,
            },
        );
    }
    for (width, height) in [(941.0, 508.0), (461.0, 508.0)] {
        for count in 0..=3 {
            let case = format!("{width}x{height} with {count} selected");
            let mut v = PiluzViewState::from_app_state(&app);
            v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState {
                selected: (0..count).map(|n| UserId(500 + n)).collect(),
                ..DmPickerState::new()
            }));
            let mut rt = Runtime::new(v, crate::view, (width, height), Env::new(true, 1.0));
            for _ in 0..6 {
                rt.settle_all();
                frames(&mut rt, 1);
            }
            let rect = |rt: &Runtime<PiluzViewState>, key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .map(|e| e.rect)
                    .unwrap_or_else(|| panic!("{case}: no element {key:?}"))
            };
            assert_eq!(rows(&rt).len(), DM_PICKER_LIMIT, "{case}");

            let [x, y, w, h] = rect(&rt, "dm-picker");
            assert!(x >= 8.0 && x + w <= width - 8.0, "{case}: {x} {w}");
            assert!(y >= 8.0 && y + h <= height - 8.0, "{case}: {y} {h}");
            assert!((x + w / 2.0 - width / 2.0).abs() < 1.0, "{case}: {x} {w}");

            let search = rect(&rt, "dm-picker-search");
            assert!(search[3] >= 29.5, "{case}: search field {search:?}");
            assert!(rect(&rt, "dm-picker-start")[3] >= 31.5, "{case}");
            if count > 0 {
                assert!(rect(&rt, "dm-picker-selected")[3] >= 25.5, "{case}");
            }

            // The list takes what is left and scrolls to its last person.
            let list = rect(&rt, "dm-picker-list");
            assert!(list[3] >= 56.0, "{case}: list {list:?}");
            let last = |rt: &Runtime<PiluzViewState>| {
                let bottom = rows(rt).last().map(|row| row.rect[1] + row.rect[3]);
                bottom.unwrap_or_else(|| panic!("{case}: no rows"))
            };
            assert!(last(&rt) > list[1] + list[3], "{case}: nothing to scroll");
            let (cx, cy) = (list[0] + list[2] / 2.0, list[1] + list[3] / 2.0);
            rt.pointer_move(cx, cy);
            for _ in 0..20 {
                rt.wheel(cx, cy, -120.0);
                frames(&mut rt, 2);
            }
            assert!(
                last(&rt) <= list[1] + list[3] + 1.0,
                "{case}: {}",
                last(&rt)
            );

            let audit = rt.a11y_audit_with(&A11yAuditOptions::all());
            assert!(audit.is_empty(), "{case}: {audit:#?}");
        }
    }
}

#[test]
fn debug_prints_neither_the_search_nor_the_people() {
    let mut v = PiluzViewState::from_app_state(&app());
    let mut picker = DmPickerState::new();
    picker.search.replace_text("secret search");
    picker.selected = vec![UserId(987_654)];
    v.open_overlay(crate::ActiveOverlay::DmPicker(picker));
    let shown = format!("{v:?}");
    for secret in ["secret search", "987654", "Baco Conti"] {
        assert!(!shown.contains(secret), "{secret}");
    }
    assert!(shown.contains("selected_count: 1"));
}

#[test]
fn the_open_picker_passes_the_audit() {
    for locale in ["en", "es", "it", "pt"] {
        let mut v = in_locale(PiluzViewState::from_app_state(&app()), locale);
        v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState::new()));
        assert_clean(&format!("picker {locale}"), v.clone());
        v.open_overlay(crate::ActiveOverlay::DmPicker(DmPickerState {
            selected: vec![IAGO, SAM_A, SAM_B, ME],
            ..DmPickerState::new()
        }));
        assert_clean(&format!("picker with chips {locale}"), v.clone());
        let mut empty = DmPickerState::new();
        empty.search.replace_text("zzz");
        v.open_overlay(crate::ActiveOverlay::DmPicker(empty));
        assert_clean(&format!("picker without matches {locale}"), v);
    }
}
