//! The profile picture in Settings.

use std::path::PathBuf;

use rune::{Key, Pixels, Runtime};
use zmodel::{
    AccountId, AccountState, AppState, AvatarCharacter, AvatarColor, AvatarError, AvatarShape,
    AvatarUpdateState, ConnectionState, PresetAvatar, UiAction,
};

use crate::demo::DEMO_REALM;
use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    SHORT, TILED, assert_apart, assert_audit_clean, element, press, settle, show, sized, within,
};
use crate::profile::PROFILE_AVATAR_SIZE;
use crate::{MediaSlot, PiluzViewState, demo_channels_app_state};

type Window = Runtime<PiluzViewState>;

const CHANGE: &str = "settings-change-picture";
const REMOVE: &str = "settings-remove-picture";
const PICTURE: &str = "/user_avatars/2/me-secret.png";

/// The demo Organization with a picture the user uploaded.
fn app() -> AppState {
    let mut app = demo_channels_app_state();
    set_picture(&mut app.accounts[0], Some(PICTURE));
    app
}

fn set_picture(acct: &mut AccountState, url: Option<&str>) {
    if let Some(me) = acct.user_id.and_then(|id| acct.users.get_mut(&id)) {
        me.avatar_url = url.map(str::to_owned);
    }
}

fn settings(app: &AppState) -> PiluzViewState {
    let mut v = PiluzViewState::from_app_state(app);
    v.open_settings();
    v
}

/// Settings after `change` to the Account.
fn window(change: impl FnOnce(&mut AccountState)) -> Window {
    let mut app = app();
    change(&mut app.accounts[0]);
    sized(settings(&app), SHORT)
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

fn note(rt: &Window) -> Option<String> {
    text(rt, "settings-picture/note")
}

fn error(rt: &Window) -> Option<String> {
    text(rt, "settings-picture/error")
}

fn click(rt: &mut Window, suffix: &str) {
    rt.click(suffix);
    settle(rt);
}

fn upload(account: AccountId, path: &str) -> UiAction {
    UiAction::UploadAvatar {
        account,
        path: PathBuf::from(path),
    }
}

#[test]
fn a_picked_file_is_uploaded_and_a_cancel_changes_nothing() {
    let mut rt = window(|_| {});
    let account = app().accounts[0].id.clone();
    assert_eq!((note(&rt), error(&rt)), (None, None));
    click(&mut rt, CHANGE);
    let Some(dialog) = rt.file_dialog() else {
        panic!("no file picker");
    };
    let shown = format!("{dialog:?}");
    for extension in ["png", "jpg", "jpeg", "gif", "webp"] {
        assert!(shown.contains(&format!("\"{extension}\"")), "{shown}");
    }
    assert!(rt.resolve_file_dialog(Some("/tmp/me.png".into())).is_ok());
    settle(&mut rt);
    let actions = crate::intent::test_support::drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [upload(account, "/tmp/me.png")]);

    click(&mut rt, CHANGE);
    assert!(rt.resolve_file_dialog(None).is_ok());
    settle(&mut rt);
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
    assert!(!rt.state.composer.file_dialog_open);
}

#[test]
fn one_file_picker_is_open_at_a_time() {
    // The composer's is open.
    let mut rt = window(|_| {});
    rt.state.composer.file_dialog_open = true;
    click(&mut rt, CHANGE);
    assert!(rt.file_dialog().is_none());

    // This one keeps the composer from opening another.
    rt.state.composer.file_dialog_open = false;
    click(&mut rt, CHANGE);
    assert!(rt.file_dialog().is_some() && rt.state.composer.file_dialog_open);
}

#[test]
fn a_file_picked_after_switching_organization_goes_to_the_first_one() {
    let mut app = app();
    let first = app.accounts[0].id.clone();
    let mut rt = sized(settings(&app), SHORT);
    click(&mut rt, CHANGE);
    app.active_account = Some(app.accounts[1].id.clone());
    rt.update(|s, _| s.sync_from_app_state(&app));
    settle(&mut rt);
    assert!(rt.resolve_file_dialog(Some("/tmp/me.png".into())).is_ok());
    settle(&mut rt);
    assert_eq!(
        crate::intent::test_support::ui_actions(&rt.state),
        [upload(first, "/tmp/me.png")]
    );
}

#[test]
fn a_file_picker_that_cannot_open_says_so_until_the_next_try() {
    let mut rt = window(|_| {});
    click(&mut rt, CHANGE);
    rt.refuse_file_dialog("no portal");
    settle(&mut rt);
    let expected = "Could not open the file picker.";
    assert_eq!(error(&rt).as_deref(), Some(expected));
    click(&mut rt, CHANGE);
    assert_eq!(error(&rt), None);
}

#[test]
fn the_picture_error_is_about_whatever_happened_last() {
    let mut app = app();
    let mut rt = sized(settings(&app), SHORT);
    let mut update = |rt: &mut Window, state: AvatarUpdateState| {
        app.accounts[0].avatar_update_state = state;
        rt.update(|s, _| s.sync_from_app_state(&app));
        settle(rt);
        error(rt)
    };
    let refuse_picker = |rt: &mut Window| {
        click(rt, CHANGE);
        rt.refuse_file_dialog("no portal");
        settle(rt);
        error(rt)
    };
    let no_picker = Some("Could not open the file picker.".to_owned());
    let too_large = || AvatarUpdateState::Failed(AvatarError::TooLarge);

    assert_eq!(refuse_picker(&mut rt), no_picker);
    assert_eq!(update(&mut rt, AvatarUpdateState::Idle), no_picker);
    assert_eq!(update(&mut rt, AvatarUpdateState::Updating), None);
    let failed = update(&mut rt, too_large());
    assert!(failed.is_some() && failed != no_picker, "{failed:?}");

    assert_eq!(refuse_picker(&mut rt), no_picker);
    assert_eq!(update(&mut rt, too_large()), no_picker);
    assert_eq!(update(&mut rt, AvatarUpdateState::Updating), None);
    assert_eq!(update(&mut rt, AvatarUpdateState::Idle), None);
}

#[test]
fn only_an_uploaded_picture_can_be_removed() {
    let mut app = app();
    let mut rt = sized(settings(&app), SHORT);
    click(&mut rt, REMOVE);
    let actions = crate::intent::test_support::drain_ui_actions(&mut rt.state);
    assert_eq!(actions, [UiAction::ResetAvatar]);

    // The button goes away with the picture, and the dialog still takes the keyboard.
    set_picture(&mut app.accounts[0], None);
    rt.update(|s, _| s.sync_from_app_state(&app));
    settle(&mut rt);
    assert!(has(&rt, CHANGE) && !has(&rt, REMOVE));
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(!rt.state.is_settings_open());
}

#[test]
fn the_buttons_wait_while_a_change_runs() {
    let mut rt = window(|a| a.avatar_update_state = AvatarUpdateState::Updating);
    assert_eq!(note(&rt).as_deref(), Some("Updating picture..."));
    for button in [CHANGE, REMOVE] {
        assert!(element(&rt, button).disabled, "{button}");
        click(&mut rt, button);
    }
    assert!(rt.file_dialog().is_none());
    assert!(crate::intent::test_support::ui_actions(&rt.state).is_empty());
}

#[test]
fn offline_and_forbidden_changes_are_explained() {
    let mut rt = window(|a| {
        a.connection = ConnectionState::Offline;
        a.avatar_update_state = AvatarUpdateState::Failed(AvatarError::Offline);
    });
    let offline = "Offline. Connect to change your picture.";
    assert_eq!(note(&rt).as_deref(), Some(offline));
    assert_eq!(error(&rt), None, "said once");
    click(&mut rt, CHANGE);
    click(&mut rt, REMOVE);
    assert!(
        rt.file_dialog().is_none() && crate::intent::test_support::ui_actions(&rt.state).is_empty()
    );

    let rt = window(|a| a.avatar_changes_disabled = true);
    assert!(!has(&rt, CHANGE) && !has(&rt, REMOVE));
    let disabled = "This Organization does not allow changing profile pictures.";
    assert_eq!(note(&rt).as_deref(), Some(disabled));
}

#[test]
fn every_failure_has_its_own_words() {
    for (reason, expected) in [
        (
            AvatarError::Offline,
            "Could not update the picture. Check your connection and try again.",
        ),
        (AvatarError::Unreadable, "Could not read the selected file."),
        (AvatarError::TooLarge, "The picture is larger than 5 MiB."),
        (
            AvatarError::Unsupported,
            "Choose a PNG, JPEG, GIF, or WebP picture.",
        ),
        (
            AvatarError::Request("HTTP 500".to_owned()),
            "Could not update the picture: HTTP 500",
        ),
    ] {
        let rt = window(|a| a.avatar_update_state = AvatarUpdateState::Failed(reason));
        assert_eq!(error(&rt).as_deref(), Some(expected));
        assert!(!element(&rt, CHANGE).disabled, "it can be tried again");
    }
}

#[test]
fn a_picture_that_is_too_large_names_the_limit_of_the_server() {
    let rt = window(|a| {
        a.max_avatar_file_size_mib = 2;
        a.avatar_update_state = AvatarUpdateState::Failed(AvatarError::TooLarge);
    });
    let expected = "The picture is larger than 2 MiB.";
    assert_eq!(error(&rt).as_deref(), Some(expected));
}

#[test]
fn own_avatar_url_is_requested_while_signed_in_unless_overridden_by_preset() {
    let mut app = app();
    let account = app.accounts[0].id.clone();
    let mut v = settings(&app);
    let url = format!("{}{PICTURE}", DEMO_REALM.trim_end_matches('/'));
    assert_eq!(v.shown_avatar_urls(), std::slice::from_ref(&url));
    assert!(v.referenced_media_urls().contains(&url));

    // Closing Settings still requests the user's own avatar because the sidebar footer displays it.
    v.close_settings();
    assert_eq!(v.shown_avatar_urls(), std::slice::from_ref(&url));
    assert!(v.referenced_media_urls().contains(&url));

    // When the user has no uploaded custom picture and picks a preset, no remote avatar is needed.
    set_picture(&mut app.accounts[0], None);
    v.sync_from_app_state(&app);
    v.shared.prefs.set_default_avatar(
        &account,
        Some(PresetAvatar {
            character: AvatarCharacter::Cat,
            color: AvatarColor::Teal,
            shape: AvatarShape::Circle,
        }),
    );
    assert!(v.shown_avatar_urls().is_empty());

    // Signed out requests no own avatar.
    app.accounts[0].user_id = None;
    v.sync_from_app_state(&app);
    assert!(v.shown_avatar_urls().is_empty());
}

#[test]
fn nobody_signed_in_has_no_picture_section() {
    let mut v = PiluzViewState::default();
    v.open_settings();
    assert!(!has(&sized(v, SHORT), "/settings-picture"));
    let rt = window(|a| a.user_id = None);
    assert!(!has(&rt, "/settings-picture"));
}

#[test]
fn debug_output_names_no_user_and_no_url() {
    let v = settings(&app());
    let Some(profile) = &v.profile else {
        panic!("no profile");
    };
    assert!(profile.has_custom_picture && !profile.name.is_empty());
    for text in [format!("{profile:?}"), format!("{v:?}")] {
        assert!(text.contains("has_avatar: true"), "{text}");
        assert!(!text.contains("me-secret"), "{text}");
    }
    assert!(!format!("{profile:?}").contains(&profile.name));
}

#[test]
fn the_picture_section_fits_in_every_locale() {
    let failed = AvatarUpdateState::Failed(AvatarError::Request("HTTP 500".to_owned()));
    let states = [
        (false, ConnectionState::Connected, failed),
        (
            false,
            ConnectionState::Connected,
            AvatarUpdateState::Updating,
        ),
        (false, ConnectionState::Offline, AvatarUpdateState::Idle),
        (true, ConnectionState::Connected, AvatarUpdateState::Idle),
    ];
    for size in [SHORT, TILED] {
        let mut rt = sized(settings(&app()), size);
        for locale in translated_and_english_locales() {
            for (disabled, connection, update) in &states {
                let mut app = app();
                let acct = &mut app.accounts[0];
                acct.avatar_changes_disabled = *disabled;
                acct.connection = *connection;
                acct.avatar_update_state = update.clone();
                let mut v = settings(&app);
                v.set_locale(locale);
                v.sync_from_app_state(&app);
                show(&mut rt, v);
                let what = format!("{size:?} {locale} {update:?}");
                let area = element(&rt, "/settings-picture").rect;
                for e in rt.elements() {
                    if !e.exiting && e.path.contains("/settings-picture/") {
                        assert!(within(e.rect, area), "{what}: {}", e.path);
                    }
                }
                assert_audit_clean(&rt, &what);
            }
        }
    }
}

#[test]
fn the_profile_picture_preview_is_enlarged_and_beside_user_controls() {
    for has_image in [false, true] {
        for size in [SHORT, TILED] {
            let v = if has_image {
                PiluzViewState::demo_settings()
            } else {
                let mut app = app();
                set_picture(&mut app.accounts[0], None);
                settings(&app)
            };
            let rt = sized(v, size);
            let what = format!("has_image={has_image} {size:?}");
            let area = element(&rt, "/settings-picture").rect;
            let avatar = element(&rt, "settings-picture/profile/avatar").rect;
            assert!(
                avatar[2] >= 64.0 && (avatar[2] - PROFILE_AVATAR_SIZE).abs() < 0.5,
                "{what}: {avatar:?}"
            );
            assert!(
                (avatar[2] - avatar[3]).abs() < 0.5,
                "{what}: avatar should stay square {avatar:?}"
            );
            let who = element(&rt, "settings-picture/profile/who").rect;
            assert!(
                who[0] >= avatar[0] + avatar[2] - 0.5,
                "{what}: who {who:?} should sit beside avatar {avatar:?}"
            );
            if has_image {
                assert_apart(
                    &rt,
                    &what,
                    area,
                    &[
                        "settings-picture/profile/avatar/img",
                        "settings-picture/profile/who/user",
                        CHANGE,
                        REMOVE,
                    ],
                );
            } else {
                assert!(has(&rt, "settings-picture/profile/avatar/face/initials"));
                assert_apart(
                    &rt,
                    &what,
                    area,
                    &[
                        "settings-picture/profile/avatar/face",
                        "settings-picture/profile/who/user",
                        CHANGE,
                    ],
                );
            }
            assert_audit_clean(&rt, &what);
        }
    }
}

#[test]
fn avatar_decode_slot_covers_profile_preview_size() {
    let slot = MediaSlot::Avatar.max_pt();
    assert!(
        slot[0] >= PROFILE_AVATAR_SIZE && slot[1] >= PROFILE_AVATAR_SIZE,
        "MediaSlot::Avatar {slot:?} should cover PROFILE_AVATAR_SIZE ({PROFILE_AVATAR_SIZE})"
    );
}

#[test]
fn preset_avatar_renders_without_custom_photo_and_uploaded_photo_wins() {
    let mut app = app();
    let account = app.accounts[0].id.clone();
    let url = format!("{}{PICTURE}", DEMO_REALM.trim_end_matches('/'));

    // Without an uploaded custom picture, selecting a preset renders the character portrait.
    set_picture(&mut app.accounts[0], None);
    let mut rt = sized(settings(&app), SHORT);
    assert!(has(&rt, "settings-picture/profile/avatar/face/initials"));
    assert!(!has(&rt, "settings-avatar/uploaded-note"));

    click(&mut rt, "settings-avatar-char-fox");
    click(&mut rt, "settings-avatar-color-coral");
    click(&mut rt, "settings-avatar-shape-rounded-square");
    let fox = PresetAvatar {
        character: AvatarCharacter::Fox,
        color: AvatarColor::Coral,
        shape: AvatarShape::RoundedSquare,
    };
    assert_eq!(rt.state.shared.prefs.default_avatar(&account), Some(fox));
    assert!(has(&rt, "settings-picture/profile/avatar/preset/character"));
    assert!(!has(&rt, "settings-picture/profile/avatar/face/initials"));

    // When an uploaded custom picture exists on the server, before its pixels are decoded the
    // preset is still what renders, so the "uploaded picture is shown" note stays hidden.
    set_picture(&mut app.accounts[0], Some(PICTURE));
    rt.update(|s, _| s.sync_from_app_state(&app));
    settle(&mut rt);
    assert!(has(&rt, "settings-picture/profile/avatar/preset/character"));
    assert!(!has(&rt, "settings-avatar/uploaded-note"));

    // Once the uploaded custom picture pixels are decoded, the uploaded photo wins and Settings
    // notes that the uploaded picture is shown instead.
    rt.update(|s, _| {
        s.insert_media(url.clone(), Pixels::new(), 16);
    });
    settle(&mut rt);
    assert!(has(&rt, "settings-picture/profile/avatar/img"));
    assert!(!has(&rt, "settings-picture/profile/avatar/preset"));
    assert!(has(&rt, "settings-avatar/uploaded-note"));

    // Removing the uploaded photo immediately reveals the saved preset character.
    set_picture(&mut app.accounts[0], None);
    rt.update(|s, _| s.sync_from_app_state(&app));
    settle(&mut rt);
    assert!(has(&rt, "settings-picture/profile/avatar/preset/character"));

    // Pressing Enter on "Reset to initials" clears the preset and moves keyboard focus to the
    // Initials tile rather than dropping focus to the dialog.
    rt.update(|_, tx| tx.focus_when_shown("settings-avatar-reset", true));
    settle(&mut rt);
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(rt.state.shared.prefs.default_avatar(&account), None);
    assert!(has(&rt, "settings-picture/profile/avatar/face/initials"));
    let focused = rt
        .elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .map(|e| e.path);
    assert!(
        focused
            .as_deref()
            .is_some_and(|p| p.ends_with("/settings-avatar-char-initials")),
        "expected focus on initials tile, got {focused:?}"
    );
}

#[test]
fn preset_avatar_picker_works_offline_and_when_avatar_changes_disabled() {
    let mut rt = window(|a| {
        set_picture(a, None);
        a.connection = ConnectionState::Offline;
        a.avatar_changes_disabled = true;
    });
    let account = app().accounts[0].id.clone();
    assert!(!has(&rt, CHANGE) && !has(&rt, REMOVE));

    click(&mut rt, "settings-avatar-char-penguin");
    click(&mut rt, "settings-avatar-color-ocean");
    click(&mut rt, "settings-avatar-shape-rounded-square");
    assert_eq!(
        rt.state.shared.prefs.default_avatar(&account),
        Some(PresetAvatar {
            character: AvatarCharacter::Penguin,
            color: AvatarColor::Ocean,
            shape: AvatarShape::RoundedSquare,
        })
    );
    assert!(has(&rt, "settings-picture/profile/avatar/preset/character"));

    // Clicking the Initials tile resets the preset back to None.
    click(&mut rt, "settings-avatar-char-initials");
    assert_eq!(rt.state.shared.prefs.default_avatar(&account), None);
    assert!(has(&rt, "settings-picture/profile/avatar/face/initials"));
}

#[test]
fn preset_avatar_settings_fits_narrow_and_150_zoom_in_every_locale() {
    let narrow_380 = (380.0, 508.0);
    for (size, zoom) in [(TILED, None), (narrow_380, Some(150))] {
        let mut rt = sized(PiluzViewState::default(), size);
        for locale in translated_and_english_locales() {
            let mut app = app();
            set_picture(&mut app.accounts[0], None);
            let account = app.accounts[0].id.clone();
            let mut v = settings(&app);
            v.set_locale(locale);
            v.shared.prefs.font_size_percent = zoom;
            v.shared.prefs.set_default_avatar(
                &account,
                Some(PresetAvatar {
                    character: AvatarCharacter::Sprout,
                    color: AvatarColor::Forest,
                    shape: AvatarShape::RoundedSquare,
                }),
            );
            v.sync_from_app_state(&app);
            show(&mut rt, v);
            let what = format!("{size:?} zoom={zoom:?} {locale}");
            let area = element(&rt, "/settings-picture").rect;
            for e in rt.elements() {
                if !e.exiting && e.path.contains("/settings-picture/") {
                    assert!(within(e.rect, area), "{what}: {}", e.path);
                }
            }
            assert_audit_clean(&rt, &what);
        }
    }
}
