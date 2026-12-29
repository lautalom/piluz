//! The login form over an open window, a Conversation nobody has written in, people who share a
//! long name, and the Direct Message picker while its list gets shorter.

use rune::{Key, Runtime};
use zmodel::{
    AccountId, ActiveView, AppState, ChannelId, ConversationKey, HistoryLoaded, ModelInput,
    UiAction, UserId, UserSummary, reduce,
};

use crate::a11y_tests::in_locale;
use crate::i18n::{t, translated_and_english_locales};
use crate::layout_tests::{
    SHORT, TILED, assert_audit_clean, element, press, settle, show, sized, type_text, within,
};
use crate::tests::frames;
use crate::{
    DmPickerState, PiluzViewState, SignInPrompt, SignInReason, demo_daily_driver_app_state,
};

type Window = Runtime<PiluzViewState>;

const WIDE: (f32, f32) = (1280.0, 800.0);
const LISTS: &str = "sidebar-lists";

fn demo() -> PiluzViewState {
    PiluzViewState::from_app_state(&demo_daily_driver_app_state())
}

/// The demo after its server refused the saved sign-in.
fn signed_out() -> PiluzViewState {
    let mut v = demo();
    v.sign_in_required.insert(
        AccountId("demo".to_owned()),
        SignInPrompt {
            realm_url: "https://chat.zune.test/".to_owned(),
            reason: SignInReason::AuthRejected,
        },
    );
    v
}

fn add_people(app: &mut AppState, people: impl IntoIterator<Item = (u64, String)>) {
    for (id, full_name) in people {
        let id = UserId(id);
        let user = UserSummary {
            id,
            full_name,
            is_bot: false,
            is_active: true,
            avatar_url: None,
        };
        app.accounts[0].users.insert(id, user);
    }
}

fn has(rt: &Window, suffix: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(suffix))
}

/// Whether the control named `label` is checked, in the tree assistive technology reads.
fn checked(rt: &Window, label: &str) -> bool {
    let tree = rt.accessibility_tree();
    let named = |n: &&(_, rune::a11y::Node)| n.1.label() == Some(label);
    let Some((_, node)) = tree.nodes.iter().find(named) else {
        panic!("nothing is named {label:?}");
    };
    node.toggled() == Some(rune::a11y::Toggled::True)
}

// The login form

/// The heading of the login form, which is its accessible name too.
fn login_title(rt: &Window) -> String {
    let shown = element(rt, "intro/title").text.unwrap_or_default();
    assert_eq!(element(rt, "login-card").label.as_deref(), Some(&*shown));
    shown
}

/// Chooses "Add organization" in the switcher, opened by its shortcut: the login view has no
/// sidebar to click it in.
fn add_org(rt: &mut Window) {
    switcher(rt);
    rt.click("add-org");
    settle(rt);
}

fn switcher(rt: &mut Window) {
    rt.key(rune::KeyEvent {
        key: Key::Command('o'),
        mods: rune::Mods {
            ctrl: true,
            shift: true,
            ..rune::Mods::default()
        },
    });
    settle(rt);
}

#[test]
fn signing_in_again_does_not_offer_to_add_an_organization() {
    let mut rt = sized(signed_out(), WIDE);
    rt.click("signed-out/sign-in-again");
    settle(&mut rt);
    assert!(rt.state.login.open && rt.state.login.reauth);
    assert_eq!(login_title(&rt), "Sign in");
    assert_audit_clean(&rt, "signing in again");

    // The switcher turns the open form into the one that adds an Organization.
    add_org(&mut rt);
    assert_eq!(login_title(&rt), "Add an Organization");

    rt.click("cancel");
    settle(&mut rt);
    assert!(!rt.state.login.open && !rt.state.login.reauth);
    rt.click("signed-out/sign-in-again");
    settle(&mut rt);
    rt.click("cancel");
    assert!(
        !rt.state.login.reauth,
        "Cancel forgets what the form was for"
    );
    settle(&mut rt);
    add_org(&mut rt);
    assert_eq!(login_title(&rt), "Add an Organization");
}

#[test]
fn the_login_title_is_translated_for_both_uses() {
    for locale in ["en", "es", "it", "pt"] {
        let mut v = in_locale(signed_out(), locale);
        let tr = v.tr();
        v.open_login_for("https://chat.zune.test/");
        let rt = sized(v.clone(), WIDE);
        assert_eq!(login_title(&rt), t!(tr, "login.sign_in"), "{locale}");
        v.open_login();
        let rt = sized(v, WIDE);
        assert_eq!(login_title(&rt), t!(tr, "login.title"), "{locale}");
    }
}

#[test]
fn the_login_view_keeps_settings_in_reach_and_has_no_sidebar_to_toggle() {
    for size in [WIDE, SHORT, TILED] {
        let mut rt = sized(demo(), size);
        add_org(&mut rt);
        assert!(rt.state.login.open);
        assert!(!has(&rt, "toggle-sidebar"), "nothing to toggle");
        let [x, y, w, h] = element(&rt, "open-settings").rect;
        assert_eq!((w, h), (28.0, 28.0));
        assert!(x + w <= size.0 && x > size.0 - 64.0 && y < 32.0, "{x} {y}");
        rt.click("open-settings");
        assert!(rt.state.show_settings);
    }
}

/// The demo with its sidebar scrolled down, and how far.
fn scrolled_sidebar() -> (Window, f64) {
    let mut rt = sized(demo(), SHORT);
    let [x, y, w, h] = element(&rt, LISTS).rect;
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_move(x, y);
    for _ in 0..3 {
        rt.wheel(x, y, -40.0);
        frames(&mut rt, 2);
    }
    settle(&mut rt);
    let offset = sidebar_offset(&rt);
    assert!(offset >= 40.0, "scrolled to {offset}");
    (rt, offset)
}

fn sidebar_offset(rt: &Window) -> f64 {
    rt.scroll_offset_f64(LISTS).map_or(0.0, |(_, y)| y)
}

type Leave = fn(&mut Window);

#[test]
fn leaving_the_login_form_goes_back_to_where_the_sidebar_was_scrolled() {
    let ways: [(&str, Leave); 3] = [
        ("Cancel", |rt| rt.click("cancel")),
        ("Escape", |rt| press(rt, Key::Escape)),
        ("Escape in a field", |rt| {
            rt.click("server-url/input-box/input");
            type_text(rt, "chat");
            press(rt, Key::Escape);
        }),
    ];
    for (how, leave) in ways {
        let (mut rt, before) = scrolled_sidebar();
        let row = element(&rt, "sidebar-lists/new-dm").rect;
        add_org(&mut rt);
        assert!(rt.state.login.open, "{how}");
        leave(&mut rt);
        settle(&mut rt);
        assert!(!rt.state.login.open, "{how}");
        assert_eq!(sidebar_offset(&rt), before, "{how}");
        assert_eq!(element(&rt, "sidebar-lists/new-dm").rect, row, "{how}");
    }
}

/// The sidebar kept behind the login form takes no room, no focus, and no part in the
/// accessibility tree.
#[test]
fn the_sidebar_is_out_of_reach_while_the_login_form_is_open() {
    for size in [WIDE, SHORT] {
        let (mut rt, _) = scrolled_sidebar();
        rt.set_viewport(size, 1.0);
        settle(&mut rt);
        let new_dm = "+ New direct message";
        assert_eq!(rt.find_all_by_role("button", new_dm).len(), 1);
        add_org(&mut rt);
        assert_eq!(rt.find_all_by_role("button", new_dm).len(), 0);
        assert_eq!(
            rt.find_all_by_role("navigation", "Channels and Direct Messages")
                .len(),
            0
        );
        let login = element(&rt, "panes/login").rect;
        assert_eq!(
            (login[0], login[2]),
            (0.0, size.0),
            "the form has the window"
        );
        for e in rt.elements() {
            if e.path.contains("/sidebar/") || e.path.ends_with("/sidebar") {
                assert_eq!(e.rect[2..], [0.0, 0.0], "{}", e.path);
            }
        }
        let mut seen = 0;
        for _ in 0..40 {
            press(&mut rt, Key::Tab);
            let focused = rt.elements().into_iter().find(|e| e.focused && !e.exiting);
            if let Some(e) = focused {
                assert!(!e.path.contains("/sidebar"), "{}", e.path);
                seen += 1;
            }
        }
        assert!(seen > 20, "Tab walks the form");
        assert_audit_clean(&rt, "login over a sidebar");

        switcher(&mut rt);
        rt.click("org-switcher-org-labs");
        settle(&mut rt);
        assert!(!rt.state.login.open, "a switcher row closes the form");
        assert!(matches!(
            rt.state.pending_actions.last(),
            Some(UiAction::SelectAccount(id)) if id.0 == "labs"
        ));
    }
}

#[test]
fn escape_keeps_the_login_form_without_an_organization_to_go_back_to() {
    let mut v = PiluzViewState::from_app_state(&AppState::default());
    v.open_login_if_empty();
    let mut rt = sized(v, WIDE);
    press(&mut rt, Key::Escape);
    assert!(rt.state.login.open);
}

#[test]
fn escape_closes_settings_opened_from_login_without_closing_login() {
    let mut rt = sized(demo(), WIDE);
    add_org(&mut rt);
    rt.click("server-url/input-box/input");
    type_text(&mut rt, "chat.example.test");
    rt.click("open-settings");
    assert!(rt.state.show_settings && rt.state.login.open);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.show_settings && rt.state.login.open);
    assert_eq!(rt.state.login.realm_url.text, "chat.example.test");
    press(&mut rt, Key::Escape);
    assert!(!rt.state.login.open);

    let mut empty = PiluzViewState::from_app_state(&AppState::default());
    empty.open_login_if_empty();
    let mut rt = sized(empty, WIDE);
    rt.click("server-url/input-box/input");
    type_text(&mut rt, "first.example.test");
    rt.click("open-settings");
    assert!(rt.state.show_settings && rt.state.login.open);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.show_settings && rt.state.login.open);
    assert_eq!(rt.state.login.realm_url.text, "first.example.test");
    press(&mut rt, Key::Escape);
    assert!(rt.state.login.open);
}

// An empty Conversation

/// A Direct Message with someone nobody has written to.
fn new_dm() -> ConversationKey {
    let me = demo_daily_driver_app_state().accounts[0].user_id;
    ConversationKey::direct_message([UserId(77)].into_iter().chain(me))
}

fn new_topic() -> ConversationKey {
    ConversationKey::channel_topic(ChannelId(3), "nothing here")
}

/// The demo just after `conversation` was opened.
fn opened(conversation: &ConversationKey) -> AppState {
    let mut app = demo_daily_driver_app_state();
    add_people(&mut app, [(77, "Portia Belmont".to_owned())]);
    let open = UiAction::OpenConversation(conversation.clone());
    reduce(&mut app, ModelInput::Ui(open));
    app
}

fn load_nothing(app: &mut AppState, conversation: ConversationKey) {
    let account = app.accounts[0].id.clone();
    reduce(
        app,
        ModelInput::HistoryLoaded(HistoryLoaded {
            account,
            conversation,
            messages: Vec::new(),
            before_id: None,
            found_oldest: true,
            found_newest: true,
        }),
    );
}

#[test]
fn an_empty_conversation_asks_for_a_message_once_it_has_loaded() {
    for key in [new_dm(), new_topic()] {
        let mut app = opened(&key);
        let v = PiluzViewState::from_app_state(&app);
        assert!(!v.conversation.found_oldest);
        let mut rt = sized(v, WIDE);
        let shown = |rt: &Window| {
            let text = |key| element(rt, key).text.unwrap_or_default();
            (text("empty-state/title"), text("empty-state/body"))
        };
        let title = "No messages yet".to_owned();
        let loading = "Messages appear here once they load from the server or the local copy.";
        assert_eq!(shown(&rt), (title.clone(), loading.to_owned()));

        load_nothing(&mut app, key);
        let loaded = PiluzViewState::from_app_state(&app).conversation;
        assert!(loaded.found_oldest && loaded.messages.is_empty());
        rt.update(move |v, _| v.sync_from_app_state(&app));
        settle(&mut rt);
        let first = "Send a message below to start the conversation.";
        assert_eq!(shown(&rt), (title, first.to_owned()));
        assert_audit_clean(&rt, "an empty Conversation");
    }
}

/// A window that still belongs to another Conversation says nothing about the open one.
#[test]
fn the_window_of_another_conversation_does_not_count_as_loaded() {
    let mut app = opened(&new_topic());
    load_nothing(&mut app, new_topic());
    assert!(
        PiluzViewState::from_app_state(&app)
            .conversation
            .found_oldest
    );
    app.accounts[0].active_conversation = Some(new_dm());
    let v = PiluzViewState::from_app_state(&app);
    assert_eq!(v.conversation.key, Some(new_dm()));
    assert!(!v.conversation.found_oldest);
}

#[test]
fn the_first_message_hint_fits_in_every_locale() {
    let mut app = opened(&new_topic());
    load_nothing(&mut app, new_topic());
    let english = "Send a message below to start the conversation.";
    let mut translated = 0;
    let base = PiluzViewState::from_app_state(&app);
    let mut windows = [SHORT, TILED].map(|size| (size, sized(base.clone(), size)));
    for locale in translated_and_english_locales() {
        let mut v = base.clone();
        v.set_locale(locale);
        let hint = t!(v.tr(), "empty.no_messages_loaded_body");
        translated += usize::from(hint != english);
        for (size, rt) in &mut windows {
            show(rt, v.clone());
            let body = element(rt, "empty-state/body");
            assert_eq!(body.text.as_deref(), Some(hint), "{locale}");
            assert!(!body.text_cut, "{locale} {size:?}");
            let pane = element(rt, "panes/conversation").rect;
            assert!(within(body.rect, pane), "{locale} {size:?}");
        }
    }
    assert_eq!(
        translated, 3,
        "all but English and the untranslated locales"
    );
}

// People who share a long name

const NAMESAKES: [u64; 2] = [9_001, 9_002];

fn namesakes() -> (AppState, String) {
    let name = "Maximiliana Wolfeschlegelsteinhausenbergerdorff-Featherstone".to_owned();
    assert_eq!(name.chars().count(), 60);
    let mut app = demo_daily_driver_app_state();
    add_people(&mut app, NAMESAKES.map(|id| (id, name.clone())));
    // Someone else with a long name, who needs no number.
    add_people(&mut app, [(9_003, format!("{name} II"))]);
    (app, name)
}

/// Checks the row whose key path ends with `row`: the name is cut short, its number is not.
fn assert_told_apart(rt: &Window, row: &str, id: u64) {
    let within_row = element(rt, row).rect;
    let name = element(rt, &format!("{row}/full-name/name"));
    let number = element(rt, &format!("{row}/full-name/disambiguator"));
    assert_eq!(number.text, Some(format!("(#{id})")), "{row}");
    assert!(name.text_cut, "{row}: the name is too long to fit");
    assert!(!number.text_cut, "{row}: {:?}", number.rect);
    assert!(name.rect[2] > 40.0, "{row}: {:?}", name.rect);
    assert!(number.rect[2] > 30.0, "{row}: {:?}", number.rect);
    assert!(
        within(number.rect, within_row),
        "{row}: {:?} in {within_row:?}",
        number.rect
    );
    let apart = if rt.state.is_rtl() {
        number.rect[0] + number.rect[2] <= name.rect[0] + 0.5
    } else {
        name.rect[0] + name.rect[2] <= number.rect[0] + 0.5
    };
    assert!(apart, "{row}: {:?} {:?}", name.rect, number.rect);
}

#[test]
fn people_who_share_a_long_name_keep_their_numbers_in_sight() {
    let (app, name) = namesakes();
    for locale in ["en", "ar"] {
        for size in [WIDE, TILED] {
            let mut v = PiluzViewState::from_app_state(&app);
            v.set_locale(locale);
            v.sidebar_open = Some(true);
            v.list_all_people(true);
            // An unread count takes room from the name, too.
            for person in &mut v.sidebar.people {
                person.unread = 120;
            }
            let rt = sized(v.clone(), size);
            for id in NAMESAKES {
                assert_told_apart(&rt, &format!("sidebar-lists/person-{id}"), id);
                let label = element(&rt, &format!("person-{id}")).label;
                let full = format!("{name} (#{id})");
                assert!(label.is_some_and(|l| l.starts_with(&full)), "{full}");
            }
            assert!(!has(&rt, "person-9003/full-name/disambiguator"));
            if locale == "en" {
                assert_audit_clean(&rt, "the sidebar");
            }

            v.sidebar_open = None;
            v.dm_picker = Some(DmPickerState {
                selected: NAMESAKES.map(UserId).to_vec(),
                search: rune::TextEdit::new("maxi"),
            });
            let rt = sized(v, size);
            for id in NAMESAKES {
                assert_told_apart(&rt, &format!("dm-picker-list/dm-user-{id}"), id);
                assert_told_apart(&rt, &format!("dm-picker-selected/dm-chip-{id}"), id);
                let label = element(&rt, &format!("dm-user-{id}")).label;
                assert_eq!(label, Some(format!("{name} (#{id})")));
            }
            assert!(!has(&rt, "dm-user-9003/full-name/disambiguator"));
            assert_audit_clean(&rt, "the picker");
        }
    }
}

#[test]
fn the_inbox_keeps_the_numbers_of_namesakes_in_sight() {
    let (mut app, name) = namesakes();
    let inbox = UiAction::OpenView(ActiveView::Inbox { selected: None });
    reduce(&mut app, ModelInput::Ui(inbox));
    for locale in ["en", "ar"] {
        for size in [WIDE, TILED] {
            let mut v = PiluzViewState::from_app_state(&app);
            v.set_locale(locale);
            v.dm_inbox_search = rune::TextEdit::new("maxi");
            v.refresh_dm_inbox();
            let rt = sized(v, size);
            for id in NAMESAKES {
                let row = format!("dm-inbox-rows/dm-inbox-person-{id}");
                let text = format!("{row}/text");
                assert_told_apart(&rt, &text, id);
                let label = element(&rt, &row).label.unwrap_or_default();
                assert!(label.starts_with(&format!("{name} (#{id})")), "{label}");
            }
            assert_audit_clean(&rt, "the Inbox");
        }
    }
}

/// A name that fits is followed by its number at once, not by a gap.
#[test]
fn the_number_follows_a_short_name() {
    let mut app = demo_daily_driver_app_state();
    add_people(&mut app, [31, 32].map(|id| (id, "Sam Smith".to_owned())));
    let mut v = PiluzViewState::from_app_state(&app);
    v.list_all_people(true);
    let rt = sized(v, WIDE);
    let name = element(&rt, "person-31/full-name/name");
    let number = element(&rt, "person-31/full-name/disambiguator");
    assert_eq!(name.text.as_deref(), Some("Sam Smith"));
    assert!(!name.text_cut);
    let gap = number.rect[0] - (name.rect[0] + name.rect[2]);
    assert!((0.0..=6.0).contains(&gap), "{gap}");
}

// The Direct Message picker

#[test]
fn the_picker_stays_in_place_while_its_list_gets_shorter() {
    let mut app = demo_daily_driver_app_state();
    let people = (0..20).map(|n| (500 + n, format!("Quentin Number{n:02}")));
    add_people(&mut app, people);
    for size in [WIDE, SHORT, TILED] {
        let mut rt = sized(PiluzViewState::from_app_state(&app), size);
        rt.update(crate::dm_picker::open_picker);
        settle(&mut rt);
        rt.click("dm-picker-search");
        let rows = |rt: &Window| {
            let people = rt.elements().into_iter().filter(|e| {
                !e.exiting && e.role == "checkbox" && e.path.contains("/dm-picker-list/dm-user-")
            });
            people.count()
        };
        type_text(&mut rt, "quentin number");
        settle(&mut rt);
        assert_eq!(rows(&rt), 20);
        let dialog = element(&rt, "dm-picker").rect;
        let start = element(&rt, "dm-picker-start").rect;
        assert!(dialog[1] >= 8.0 && dialog[1] + dialog[3] <= size.1 - 8.0);
        assert_eq!(element(&rt, "dm-picker-list").rect[3], 280.0, "{size:?}");
        for (typed, found) in [("07", 1), ("zz", 0)] {
            type_text(&mut rt, typed);
            settle(&mut rt);
            assert_eq!(rows(&rt), found);
            assert_eq!(has(&rt, "dm-picker/dm-picker-empty"), found == 0);
            assert_eq!(element(&rt, "dm-picker").rect, dialog, "{size:?}, {found}");
            assert_eq!(element(&rt, "dm-picker-start").rect, start, "{size:?}");
        }

        // Chips leave the top where it is.
        rt.update(|v, _| {
            if let Some(picker) = &mut v.dm_picker {
                picker.selected = (500..506).map(UserId).collect();
            }
        });
        settle(&mut rt);
        assert!(has(&rt, "dm-picker-selected/dm-chip-505"));
        assert_eq!(element(&rt, "dm-picker").rect[1], dialog[1], "{size:?}");
    }
}

#[test]
fn the_picker_draws_check_boxes() {
    let p = crate::theme::dark();
    let mut v = demo();
    v.dm_picker = Some(DmPickerState {
        selected: vec![UserId(8)],
        ..DmPickerState::new()
    });
    let rt = sized(v, WIDE);
    let on = element(&rt, "dm-user-8/box");
    let off = element(&rt, "dm-user-9/box");
    for (what, square) in [("on", &on), ("off", &off)] {
        assert_eq!(square.rect[2..], [16.0, 16.0], "{what}");
        assert_eq!(square.radius, 4.0, "{what}");
        assert_eq!(square.text, None, "{what}");
    }
    assert_eq!((on.fill, on.border_color), (p.accent, None));
    assert_eq!(off.border_color, Some(p.text_faint));
    assert!(has(&rt, "dm-user-8/box/check") && !has(&rt, "dm-user-9/box/check"));
    // The row is the check box for assistive technology.
    assert!(checked(&rt, "Iago") && !checked(&rt, "Cordelia Lear"));
    assert_audit_clean(&rt, "check boxes");
}
