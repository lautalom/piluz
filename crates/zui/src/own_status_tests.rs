//! The user's own presence and status: the sidebar's last row, its dialog, and Settings.

use rune::{Key, Runtime, TextEdit};
use zmodel::{
    AccountState, AppState, AvatarCharacter, AvatarColor, AvatarShape, ConnectionState,
    OwnUpdateError, OwnUpdateState, PresetAvatar, StatusEmoji, UiAction, UserStatus,
};

use crate::i18n::translated_and_english_locales;
use crate::intent::test_support::{drain_ui_actions, ui_actions};
use crate::layout_tests::{
    SHORT, TILED, assert_audit_clean, element, press, settle, show, sized, type_text, within,
};
use crate::own_status::{OWN_STATUS_HEADER_AVATAR, OWN_STATUS_ROW_AVATAR};
use crate::polish_tests::checked;
use crate::{PiluzViewState, demo_channels_app_state};

type Window = Runtime<PiluzViewState>;

const TRIGGER: &str = "/own-status";
const PANEL: &str = "/own-status-panel";

fn status(text: &str, emoji: Option<(&str, &str)>) -> UserStatus {
    UserStatus {
        text: text.to_owned(),
        emoji: emoji.map(|(name, code)| StatusEmoji {
            name: name.to_owned(),
            code: code.to_owned(),
            reaction_type: "unicode_emoji".to_owned(),
        }),
    }
}

fn app_with(change: impl FnOnce(&mut AccountState)) -> AppState {
    let mut app = demo_channels_app_state();
    change(&mut app.accounts[0]);
    app
}

fn window(app: &AppState) -> Window {
    sized(PiluzViewState::from_app_state(app), SHORT)
}

fn sync(rt: &mut Window, app: &AppState) {
    rt.update(|s, _| s.sync_from_app_state(app));
    settle(rt);
}

fn click(rt: &mut Window, suffix: &str) {
    rt.click(suffix.trim_start_matches('/'));
    settle(rt);
}

fn has(rt: &Window, suffix: &str) -> bool {
    let elements = rt.elements();
    elements
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(suffix))
}

fn text(rt: &Window, suffix: &str) -> Option<String> {
    has(rt, suffix).then(|| element(rt, suffix).text.unwrap_or_default())
}

fn label(rt: &Window, suffix: &str) -> String {
    element(rt, suffix).label.unwrap_or_default()
}

#[test]
fn the_sidebar_row_says_how_others_see_the_user() {
    let busy = || status("Busy", Some(("working_on_it", "1f6e0")));
    let name = |app: &AppState| {
        let v = PiluzViewState::from_app_state(app);
        v.profile.map(|p| p.name).unwrap_or_default()
    };
    type Change = fn(&mut AccountState);
    let cases: [(Change, &str); 4] = [
        (|_| {}, "Online"),
        (|a| a.user_presence_enabled = false, "Invisible"),
        (|a| a.connection = ConnectionState::Offline, "Offline"),
        (|a| a.presence_disabled = true, ""),
    ];
    for (change, shown) in cases {
        let app = app_with(change);
        let rt = window(&app);
        let expected = if shown.is_empty() {
            name(&app)
        } else {
            format!("{}, {shown}", name(&app))
        };
        assert_eq!(label(&rt, TRIGGER), expected);
        assert!(has(&rt, "/own-status/avatar"));
        let avatar_rect = element(&rt, "/own-status/avatar").rect;
        assert!(
            (avatar_rect[2] - OWN_STATUS_ROW_AVATAR).abs() < 0.5
                && (avatar_rect[3] - OWN_STATUS_ROW_AVATAR).abs() < 0.5,
            "sidebar avatar size {avatar_rect:?}"
        );
        assert_eq!(
            has(&rt, "/own-status/avatar/presence/dot"),
            !shown.is_empty()
        );

        let app = app_with(|a| {
            change(a);
            a.own_status = busy();
        });
        let rt = window(&app);
        assert_eq!(label(&rt, TRIGGER), format!("{expected}, \u{1f6e0} Busy"));
        let line = text(&rt, "/own-status/lines/status");
        assert_eq!(line.as_deref(), Some("\u{1f6e0} Busy"));
    }
}

#[test]
fn nobody_signed_in_has_no_row_and_no_controls() {
    let rt = window(&app_with(|a| a.user_id = None));
    assert!(!has(&rt, TRIGGER));
    let mut v = PiluzViewState::default();
    v.open_settings();
    let rt = sized(v, SHORT);
    assert!(!has(&rt, TRIGGER) && !has(&rt, "/settings-status"));
}

#[test]
fn the_dialog_takes_the_keyboard_and_gives_it_back() {
    let mut rt = window(&app_with(|_| {}));
    click(&mut rt, TRIGGER);
    assert!(has(&rt, PANEL));
    // Typing starts in the text, and letters are not the window's shortcuts there.
    type_text(&mut rt, "using u");
    assert_eq!(rt.state.status_editor.text.text, "using u");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    let actions = drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [UiAction::SetStatus(status("using u", None))]);
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(!has(&rt, PANEL) && !rt.state.is_own_status_open());
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(has(&rt, PANEL), "focus went back to the row");
}

#[test]
fn a_choice_of_presence_is_sent_once_and_waits() {
    let mut app = app_with(|_| {});
    let mut rt = window(&app);
    click(&mut rt, TRIGGER);
    assert!(checked(&rt, "Online") && !checked(&rt, "Invisible"));
    click(&mut rt, "/go-invisible");
    let actions = drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [UiAction::SetPresenceEnabled(false)]);

    app.accounts[0].presence_update = OwnUpdateState::Updating(false);
    sync(&mut rt, &app);
    assert!(checked(&rt, "Online") && !checked(&rt, "Invisible"));
    assert!(element(&rt, "/go-invisible").disabled);
    let note = |rt: &Window| text(rt, "/settings-availability/note");
    assert_eq!(note(&rt).as_deref(), Some("Saving..."));

    app.accounts[0].presence_update = OwnUpdateState::Idle;
    app.accounts[0].user_presence_enabled = false;
    sync(&mut rt, &app);
    assert!(checked(&rt, "Invisible") && !checked(&rt, "Online"));
    assert_eq!(note(&rt).as_deref(), Some("Others see you as offline."));
    click(&mut rt, "/show-online");
    let actions = drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [UiAction::SetPresenceEnabled(true)]);

    app.accounts[0].presence_disabled = true;
    sync(&mut rt, &app);
    assert!(element(&rt, "/show-online").disabled);
    let why = "This Organization does not show who is online.";
    assert_eq!(note(&rt).as_deref(), Some(why));
}

#[test]
fn a_suggestion_fills_in_text_and_emoji_to_be_saved() {
    let mut app = app_with(|_| {});
    let mut rt = window(&app);
    click(&mut rt, TRIGGER);
    assert!(element(&rt, "/status-save").disabled, "nothing to save");
    assert!(!has(&rt, "/status-clear"), "nothing to clear");
    click(&mut rt, "/status-commuting");
    assert!(ui_actions(&rt.state).is_empty(), "not before Save");
    click(&mut rt, "/status-save");
    let commuting = status("Commuting", Some(("bus", "1f68c")));
    let actions = drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [UiAction::SetStatus(commuting.clone())]);

    app.accounts[0].status_update = OwnUpdateState::Updating(commuting.clone());
    sync(&mut rt, &app);
    for key in ["/status-save", "/status-busy", "/status-emoji"] {
        assert!(element(&rt, key).disabled, "{key}");
    }
    app.accounts[0].status_update = OwnUpdateState::Idle;
    app.accounts[0].own_status = commuting;
    sync(&mut rt, &app);
    assert!(element(&rt, "/status-save").disabled);
    click(&mut rt, "/status-clear");
    let actions = drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [UiAction::SetStatus(UserStatus::default())]);
}

#[test]
fn an_emoji_is_searched_picked_and_taken_away() {
    let mut rt = window(&app_with(|_| {}));
    click(&mut rt, TRIGGER);
    click(&mut rt, "/status-emoji");
    assert!(!has(&rt, "/status-no-emoji"), "there is none yet");
    type_text(&mut rt, "pizz");
    assert!(has(&rt, "/status-emoji-pizza") && !has(&rt, "/status-emoji-beer"));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(!has(&rt, "/status-emoji-picker"));
    let pizza = status("", Some(("pizza", "1f355"))).emoji;
    assert_eq!(rt.state.status_editor.emoji, pizza);
    assert_eq!(label(&rt, "/status-emoji"), "pizza, Choose a status emoji");

    // Escape closes only the picker.
    click(&mut rt, "/status-emoji");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(!has(&rt, "/status-emoji-picker") && has(&rt, PANEL));

    click(&mut rt, "/status-emoji");
    click(&mut rt, "/status-no-emoji");
    assert_eq!(rt.state.status_editor.emoji, None);
    assert!(element(&rt, "/status-save").disabled);
}

#[test]
fn a_text_over_the_limit_cannot_be_saved() {
    let mut rt = window(&app_with(|_| {}));
    click(&mut rt, TRIGGER);
    let note = "/settings-status/note";
    let limit = zmodel::MAX_STATUS_TEXT_CHARS;
    for (chars, too_long) in [(limit, false), (limit + 1, true)] {
        rt.update(|s, _| s.status_editor.text = TextEdit::new("ä".repeat(chars)));
        settle(&mut rt);
        assert_eq!(element(&rt, "/status-save").disabled, too_long, "{chars}");
        assert_eq!(has(&rt, note), too_long);
    }
    assert_eq!(
        text(&rt, note).as_deref(),
        Some("Use at most 60 characters.")
    );
    click(&mut rt, "/status-text");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(ui_actions(&rt.state).is_empty());
}

#[test]
fn what_the_user_is_writing_outlives_events_and_failures() {
    let mut app = app_with(|a| a.own_status = status("lunch", None));
    let mut rt = window(&app);
    click(&mut rt, TRIGGER);
    // An event before the user has typed shows in the field.
    app.accounts[0].own_status = status("back soon", None);
    sync(&mut rt, &app);
    assert_eq!(rt.state.status_editor.text.text, "back soon");

    rt.update(|s, _| s.status_editor.text = TextEdit::new("my draft"));
    app.accounts[0].own_status = status("from my phone", None);
    sync(&mut rt, &app);
    assert_eq!(rt.state.status_editor.text.text, "my draft");

    app.accounts[0].status_update = OwnUpdateState::Updating(status("my draft", None));
    sync(&mut rt, &app);
    let refused = OwnUpdateError::Request("HTTP 500".to_owned());
    app.accounts[0].status_update = OwnUpdateState::Failed(refused);
    sync(&mut rt, &app);
    let error = text(&rt, "/settings-status/error");
    assert_eq!(error.as_deref(), Some("Could not save: HTTP 500"));
    assert_eq!(rt.state.status_editor.text.text, "my draft");
    // It can be tried again, after a look elsewhere too.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    click(&mut rt, TRIGGER);
    assert_eq!(rt.state.status_editor.text.text, "my draft");
    assert!(!element(&rt, "/status-save").disabled);
}

#[test]
fn a_draft_is_compared_with_the_status_the_server_has_now() {
    let mut app = app_with(|a| a.own_status = status("lunch", None));
    let mut rt = window(&app);
    click(&mut rt, TRIGGER);
    click(&mut rt, "/status-emoji");
    let pizza = status("", Some(("pizza", "1f355"))).emoji;
    rt.update(|s, _| {
        s.status_editor.text = TextEdit::new("my draft");
        s.status_editor.emoji = pizza.clone();
    });
    app.accounts[0].own_status = status("from my phone", None);
    sync(&mut rt, &app);
    let editor = &rt.state.status_editor;
    assert_eq!(editor.text.text, "my draft");
    assert_eq!(editor.emoji, pizza);
    assert!(editor.picker.is_some(), "the picker stays open");

    // What the server had when the user began is a change by now, and what it has now is none.
    for (text, same) in [("lunch", false), ("from my phone", true)] {
        rt.update(|s, _| {
            s.status_editor.text = TextEdit::new(text);
            s.status_editor.emoji = None;
        });
        settle(&mut rt);
        assert_eq!(element(&rt, "/status-save").disabled, same, "{text}");
    }

    // Clearing it, which may fail, goes back to what the server has.
    rt.update(|s, _| {
        s.status_editor.text = TextEdit::new("my draft");
        s.status_editor.picker = None;
    });
    settle(&mut rt);
    click(&mut rt, "/status-clear");
    assert_eq!(rt.state.status_editor.text.text, "from my phone");
}

#[test]
fn a_draft_is_dropped_on_closing_and_on_switching_organization() {
    let mut app = app_with(|a| a.own_status = status("lunch", None));
    let mut rt = window(&app);
    click(&mut rt, TRIGGER);
    type_text(&mut rt, "!");
    assert_ne!(rt.state.status_editor.text.text, "lunch");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    click(&mut rt, TRIGGER);
    assert_eq!(rt.state.status_editor.text.text, "lunch");

    type_text(&mut rt, "!");
    app.active_account = Some(app.accounts[1].id.clone());
    sync(&mut rt, &app);
    assert!(!rt.state.is_own_status_open());
    assert_eq!(rt.state.status_editor.text.text, "");
}

#[test]
fn offline_controls_wait_and_say_so_once() {
    let app = app_with(|a| {
        a.connection = ConnectionState::Offline;
        a.own_status = status("lunch", None);
        a.status_update = OwnUpdateState::Failed(OwnUpdateError::Offline);
        a.presence_update = OwnUpdateState::Failed(OwnUpdateError::Offline);
    });
    let mut v = PiluzViewState::from_app_state(&app);
    v.open_settings();
    let mut rt = sized(v, SHORT);
    for section in ["/settings-availability", "/settings-status"] {
        let note = text(&rt, &format!("{section}/note"));
        assert_eq!(note.as_deref(), Some("Offline. Connect to change this."));
        assert!(!has(&rt, &format!("{section}/error")), "said once");
    }
    for key in ["/go-invisible", "/status-save", "/status-clear"] {
        assert!(element(&rt, key).disabled, "{key}");
    }
    rt.update(|s, _| s.status_editor.text = TextEdit::new("away"));
    settle(&mut rt);
    click(&mut rt, "/status-text");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(ui_actions(&rt.state).is_empty());
}

#[test]
fn debug_output_has_nothing_of_the_status() {
    let app = app_with(|a| a.own_status = status("at an interview", Some(("secret", "1f4a3"))));
    let out = format!("{:?}", PiluzViewState::from_app_state(&app));
    assert!(out.contains("status_editor"), "{out}");
    for hidden in ["interview", "\"secret\"", "1f4a3"] {
        assert!(!out.contains(hidden), "{hidden}: {out}");
    }
}

/// The button draws a word, a character or the `:name:` of an image.
#[test]
fn the_emoji_button_is_named_after_what_it_draws() {
    let mut image = status("lunch", Some(("party_parrot", "7")));
    if let Some(emoji) = &mut image.emoji {
        emoji.reaction_type = "realm_emoji".to_owned();
    }
    for (own, drawn, name) in [
        (status("lunch", None), "Emoji", "Emoji"),
        (
            status("lunch", Some(("pizza", "1f355"))),
            "\u{1f355}",
            "pizza",
        ),
        (image, ":party_parrot:", "party_parrot"),
    ] {
        let mut rt = window(&app_with(|a| a.own_status = own));
        click(&mut rt, TRIGGER);
        assert_eq!(
            text(&rt, "/status-emoji/glyph").as_deref(),
            Some(drawn),
            "{name}"
        );
        assert_eq!(
            label(&rt, "/status-emoji"),
            format!("{name}, Choose a status emoji")
        );
        assert_audit_clean(&rt, name);
    }
}

#[test]
fn the_controls_fit_in_every_locale() {
    let refused = || OwnUpdateError::Request("HTTP 500".to_owned());
    for size in [SHORT, TILED] {
        let mut rt = sized(PiluzViewState::default(), size);
        for locale in translated_and_english_locales() {
            for in_settings in [false, true] {
                let app = app_with(|a| {
                    a.own_status = status("lunch", Some(("pizza", "1f355")));
                    a.status_update = OwnUpdateState::Failed(refused());
                    a.presence_update = OwnUpdateState::Failed(refused());
                });
                let mut v = PiluzViewState::from_app_state(&app);
                v.set_locale(locale);
                v.sync_from_app_state(&app);
                v.status_editor.picker = Some(TextEdit::default());
                if in_settings {
                    v.open_settings();
                    v.status_editor.picker = Some(TextEdit::default());
                } else {
                    v.open_overlay(crate::overlay::ActiveOverlay::OwnStatus);
                }
                show(&mut rt, v);
                let what = format!("{size:?} {locale} settings={in_settings}");
                for section in ["/settings-availability", "/settings-status"] {
                    let area = element(&rt, section).rect;
                    for e in rt.elements() {
                        let inside = e.path.contains(&format!("{section}/"))
                            && !e.path.contains("/status-emoji-scroll/");
                        if !e.exiting && inside {
                            assert!(within(e.rect, area), "{what}: {}", e.path);
                        }
                    }
                }
                if !in_settings {
                    let card = element(&rt, PANEL).rect;
                    let window = [0.0, 0.0, size.0, size.1];
                    assert!(within(card, window), "{what}: {card:?}");
                }
                assert_audit_clean(&rt, &what);
            }
        }
    }
}

#[test]
fn own_status_header_preview_and_inline_avatar_picker_work() {
    let app = app_with(|_| {});
    let account = app.accounts[0].id.clone();
    let mut rt = window(&app);

    // Sidebar footer starts with initials avatar.
    assert!(has(&rt, "/own-status/avatar/face/initials"));
    click(&mut rt, TRIGGER);
    assert!(has(&rt, PANEL));

    // Dialog header shows enlarged preview avatar (48x48) with presence overlay and customize button.
    let header_avatar = element(&rt, "/own-status-profile/summary/avatar").rect;
    assert!(
        (header_avatar[2] - OWN_STATUS_HEADER_AVATAR).abs() < 0.5
            && (header_avatar[3] - OWN_STATUS_HEADER_AVATAR).abs() < 0.5,
        "header avatar {header_avatar:?}"
    );
    assert!(has(&rt, "/own-status-profile/summary/avatar/presence/dot"));
    assert!(!has(&rt, "/own-status-avatar"));

    // Expand inline avatar picker and customize character, color, and shape.
    click(&mut rt, "/own-status-avatar-toggle");
    assert!(has(&rt, "/own-status-avatar"));
    click(&mut rt, "/own-status-avatar-char-robot");
    click(&mut rt, "/own-status-avatar-color-teal");
    click(&mut rt, "/own-status-avatar-shape-rounded-square");

    let expected = PresetAvatar {
        character: AvatarCharacter::Robot,
        color: AvatarColor::Teal,
        shape: AvatarShape::RoundedSquare,
    };
    assert_eq!(
        rt.state.shared.prefs.default_avatar(&account),
        Some(expected)
    );
    assert!(has(&rt, "/own-status/avatar/preset/character"));
    assert!(has(
        &rt,
        "/own-status-profile/summary/avatar/preset/character"
    ));

    // Reset back to initials clears the preset in both dialog and sidebar.
    click(&mut rt, "/own-status-avatar-reset");
    assert_eq!(rt.state.shared.prefs.default_avatar(&account), None);
    assert!(has(&rt, "/own-status/avatar/face/initials"));
    assert!(has(&rt, "/own-status-profile/summary/avatar/face/initials"));
}

#[test]
fn own_status_inline_avatar_picker_fits_narrow_and_150_zoom_in_every_locale() {
    let narrow_380 = (380.0, 508.0);
    for (size, zoom) in [(TILED, None), (narrow_380, Some(150))] {
        let mut rt = sized(PiluzViewState::default(), size);
        for locale in translated_and_english_locales() {
            let app = app_with(|_| {});
            let account = app.accounts[0].id.clone();
            let mut v = PiluzViewState::from_app_state(&app);
            v.set_locale(locale);
            v.shared.prefs.font_size_percent = zoom;
            v.shared.prefs.set_default_avatar(
                &account,
                Some(PresetAvatar {
                    character: AvatarCharacter::Octopus,
                    color: AvatarColor::Plum,
                    shape: AvatarShape::RoundedSquare,
                }),
            );
            v.sync_from_app_state(&app);
            v.open_overlay(crate::overlay::ActiveOverlay::OwnStatus);
            v.avatar_picker_open = true;
            show(&mut rt, v);
            let what = format!("{size:?} zoom={zoom:?} {locale}");
            let card = element(&rt, PANEL).rect;
            let win = [0.0, 0.0, size.0, size.1];
            assert!(within(card, win), "{what}: {card:?}");
            assert_audit_clean(&rt, &what);
        }
    }
}
