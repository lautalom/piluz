//! The browser sign-in controls, the `zulip://` opt-in, the update notice, and redaction of
//! the new state in `Debug`.

use rune::{Runtime, TextEdit};

use crate::tests::{frames, runtime, tap};
use crate::{
    LoginFormState, PendingSsoCheck, PendingSsoStart, PiluzViewState, SsoMethodItem, UpdateInstall,
    UpdateNotice, UrlSchemeAction,
};

const SECRET_QUERY: &str = "otp=s3cr3t-token";
const EMAIL: &str = "owner@zune.test";
const API_KEY: &str = "abcdEFGH1234ijklMNOP5678qrstUVWX";

fn disabled(rt: &Runtime<PiluzViewState>, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(key))
        .unwrap_or_else(|| panic!("no element {key:?}"))
        .disabled
}

#[test]
fn check_server_queues_a_check_and_guards_a_blank_url() {
    let mut v = PiluzViewState::from_app_state(&zmodel::AppState::default());
    v.open_login_if_empty();
    let mut rt = runtime(v);
    rt.click("check-server");
    assert!(rt.state.pending_sso_check.is_none());
    assert!(
        rt.state.login.sso_error.is_some(),
        "a blank URL explains itself"
    );
    assert!(!rt.state.login.sso_checking);

    rt.state.login.realm_url = TextEdit::new("  https://chat.example.org ");
    rt.frame(0.0);
    rt.click("check-server");
    assert_eq!(
        rt.state.pending_sso_check,
        Some(PendingSsoCheck {
            realm_url: "https://chat.example.org".to_owned()
        })
    );
    assert!(rt.state.login.sso_checking);
    assert!(rt.state.login.sso_error.is_none());
    rt.frame(0.0);
    assert!(disabled(&rt, "check-server"), "disabled while checking");

    rt.state.pending_sso_check = None;
    rt.click("check-server");
    assert!(
        rt.state.pending_sso_check.is_none(),
        "no second check in flight"
    );
}

#[test]
fn check_server_is_disabled_while_signing_in() {
    let mut v = PiluzViewState::demo_login_sso();
    v.login.submitting = true;
    let rt = runtime(v.clone());
    assert!(disabled(&rt, "check-server"));
    v.login.submitting = false;
    v.login.zulip_scheme_opted_in = true;
    v.login.sso_in_progress = Some("GitHub".to_owned());
    let rt = runtime(v);
    assert!(disabled(&rt, "check-server"));
}

#[test]
fn sso_buttons_wait_for_the_zulip_scheme_opt_in() {
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    assert!(rt.find("zulip-sso-opt-in").is_some());
    assert!(rt.find("zulip-sso-restore").is_none());
    for key in [
        "sso-method-0",
        "sso-method-1",
        "sso-method-2",
        "sso-method-3",
    ] {
        assert!(disabled(&rt, key), "{key} enabled before the opt-in");
    }
    rt.click("sso-method-0");
    assert!(rt.state.pending_sso_start.is_none());
    assert!(rt.state.login.sso_in_progress.is_none());
    assert!(
        rt.state.pending_url_scheme_action.is_none(),
        "zulip:// is never claimed without asking"
    );

    rt.click("zulip-sso-opt-in");
    assert_eq!(
        rt.state.pending_url_scheme_action,
        Some(UrlSchemeAction::OptInZulipSso)
    );
}

/// The icons the frame draws under the login form's buttons, by button.
fn drawn_icons(rt: &mut Runtime<PiluzViewState>) -> Vec<(String, String)> {
    let paint = rt.frame_snapshot(1.0 / 60.0).snapshot.commands;
    let elements = rt.elements();
    paint
        .into_iter()
        .filter_map(|command| match command {
            rune::PaintCommand::Icon {
                element_index: Some(i),
                name,
                rect,
                ..
            } => {
                let path = elements[i].path.strip_suffix("/icon")?;
                let button = path.rsplit('/').next()?;
                if !button.starts_with("sso-method-") {
                    return None;
                }
                assert_eq!((rect[2], rect[3]), (16.0, 16.0), "{name}");
                Some((button.to_owned(), name.into_owned()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn every_sso_button_draws_its_provider_beside_the_label() {
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    let expected = ["google", "github", "microsoft", "key"];
    let expected: Vec<_> = expected
        .iter()
        .enumerate()
        .map(|(i, name)| (format!("sso-method-{i}"), format!("piluz-sso-{name}")))
        .collect();
    assert_eq!(drawn_icons(&mut rt), expected);
    let find = |suffix: String| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with(&suffix))
            .unwrap_or_else(|| panic!("no element {suffix:?}"))
    };
    for i in 0..expected.len() {
        let icon = find(format!("sso-method-{i}/icon"));
        let text = find(format!("sso-method-{i}/text"));
        let button = find(format!("sso-method-{i}"));
        let gap = text.rect[0] - (icon.rect[0] + icon.rect[2]);
        assert!((gap - 8.0).abs() < 0.6, "button {i}: {gap}");
        // The two are centred together.
        let left = icon.rect[0] - button.rect[0];
        let right = button.rect[0] + button.rect[2] - (text.rect[0] + text.rect[2]);
        assert!((left - right).abs() < 1.5, "button {i}: {left} {right}");
        // A screen reader hears the label alone.
        assert!(icon.label.is_none(), "button {i}");
        assert_eq!(button.label, text.text, "button {i}");
    }
}

#[test]
fn restore_button_gives_the_scheme_back() {
    let mut v = PiluzViewState::demo_login_sso();
    v.login.zulip_scheme_opted_in = true;
    let mut rt = runtime(v);
    assert!(rt.find("zulip-sso-opt-in").is_none());
    rt.click("zulip-sso-restore");
    assert_eq!(
        rt.state.pending_url_scheme_action,
        Some(UrlSchemeAction::RestoreZulipSso)
    );
}

#[test]
fn an_enabled_method_starts_and_cancels_browser_sign_in() {
    let mut v = PiluzViewState::demo_login_sso();
    v.login.zulip_scheme_opted_in = true;
    let mut rt = runtime(v);
    assert!(!disabled(&rt, "sso-method-3"));
    tap(&mut rt, "sso-method-3");
    assert_eq!(
        rt.state.pending_sso_start,
        Some(PendingSsoStart {
            realm_url: "chat.example.org".to_owned(),
            method_name: "saml:okta".to_owned(),
            login_url: "https://chat.example.org/accounts/login/social/saml/okta".to_owned(),
        })
    );
    assert_eq!(rt.state.login.sso_in_progress.as_deref(), Some("SAML SSO"));
    rt.frame(0.0);
    assert!(disabled(&rt, "sso-method-0"), "one sign-in at a time");
    assert!(rt.find("sso-waiting").is_some());

    rt.click("sso-cancel");
    assert!(rt.state.pending_sso_cancel);
    assert!(rt.state.login.sso_in_progress.is_none());
    rt.frame(0.0);
    assert!(rt.find("sso-cancel").is_none());
    assert!(!disabled(&rt, "sso-method-0"));
}

#[test]
fn update_notice_shows_only_with_an_update_and_queues_opening() {
    let rt = runtime(PiluzViewState::demo_rich());
    assert!(rt.find("update-available").is_none());

    let mut v = PiluzViewState::demo_rich();
    v.available_update = Some(UpdateNotice {
        version: "0.2.0".to_owned(),
        notes_url: Some(format!("https://piluz.zune.test/notes?{SECRET_QUERY}")),
        install: UpdateInstall::Manual,
    });
    let mut rt = runtime(v);
    assert!(rt.find("update-available").is_some());
    let label = rt
        .elements()
        .into_iter()
        .find(|e| e.path.ends_with("update-available"))
        .and_then(|e| e.label)
        .unwrap_or_default();
    assert!(label.starts_with("Update 0.2.0"), "{label:?}");
    rt.click("update-available");
    assert!(rt.state.pending_open_update);
    assert!(
        rt.state.pending_open_urls.is_empty(),
        "the unchecked URL stays with the notice"
    );
}

fn update_label(rt: &Runtime<PiluzViewState>) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.path.ends_with("update-available"))
        .and_then(|e| e.label)
        .unwrap_or_default()
}

fn with_update(install: UpdateInstall, notes: bool) -> Runtime<PiluzViewState> {
    let mut v = PiluzViewState::demo_rich();
    v.available_update = Some(UpdateNotice {
        version: "0.2.0".to_owned(),
        notes_url: notes.then(|| format!("https://piluz.zune.test/notes?{SECRET_QUERY}")),
        install,
    });
    runtime(v)
}

#[test]
fn an_installable_update_is_installed_from_the_notice() {
    for (install, shown) in [
        (UpdateInstall::Available, "Install update"),
        (UpdateInstall::Ready, "Restart to update"),
        (UpdateInstall::Failed, "Install update"),
    ] {
        let mut rt = with_update(install, true);
        assert_eq!(update_label(&rt), format!("{shown}, Update 0.2.0"));
        assert!(!disabled(&rt, "update-available"), "{install:?}");
        rt.click("update-available");
        assert!(rt.state.pending_install_update, "{install:?}");
        assert!(!rt.state.pending_open_update, "{install:?}");

        // The release notes stay one click away.
        rt.state.pending_install_update = false;
        rt.click("update-notes");
        assert!(rt.state.pending_open_update, "{install:?}");
        assert!(!rt.state.pending_install_update, "{install:?}");
        assert!(rt.state.pending_open_urls.is_empty(), "{install:?}");
    }
    for (install, shown) in [
        (UpdateInstall::Downloading, "Downloading update..."),
        (UpdateInstall::Restarting, "Restart to update"),
    ] {
        let mut rt = with_update(install, true);
        assert_eq!(update_label(&rt), format!("{shown}, Update 0.2.0"));
        assert!(disabled(&rt, "update-available"), "{install:?}");
        rt.click("update-available");
        assert!(!rt.state.pending_install_update, "{install:?}");
        assert!(rt.find("update-notes").is_some(), "{install:?}");
    }
    // Nothing to link, and nothing but the notes to offer.
    assert!(
        with_update(UpdateInstall::Available, false)
            .find("update-notes")
            .is_none()
    );
    assert!(
        with_update(UpdateInstall::Manual, true)
            .find("update-notes")
            .is_none()
    );
}

fn role_of(rt: &Runtime<PiluzViewState>, key: &str) -> &'static str {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(key))
        .map(|e| e.role)
        .unwrap_or_default()
}

#[test]
fn a_manual_update_is_a_button_only_with_release_notes() {
    let mut rt = with_update(UpdateInstall::Manual, true);
    assert_eq!(update_label(&rt), "Update 0.2.0, open the release notes");
    assert_eq!(role_of(&rt, "update-available"), "button");
    rt.click("update-available");
    assert!(rt.state.pending_open_update);

    let mut rt = with_update(UpdateInstall::Manual, false);
    assert_eq!(update_label(&rt), "Update 0.2.0");
    assert_eq!(role_of(&rt, "update-available"), "note");
    rt.click("update-available");
    assert!(!rt.state.pending_open_update);
    assert!(!rt.state.pending_install_update);
    assert!(rt.find("update-notes").is_none());
}

#[test]
fn a_rolled_back_update_is_explained_and_not_offered() {
    let mut rt = with_update(UpdateInstall::RolledBack, false);
    assert!(rt.find("update-notes").is_none());
    rt.click("update-available");
    assert!(!rt.state.pending_install_update && !rt.state.pending_open_update);

    let mut rt = with_update(UpdateInstall::RolledBack, true);
    assert_eq!(update_label(&rt), "Update 0.2.0 skipped");
    assert_eq!(role_of(&rt, "update-available"), "note");
    rt.click("update-available");
    assert!(!rt.state.pending_install_update && !rt.state.pending_open_update);
    rt.click("update-notes");
    assert!(rt.state.pending_open_update);

    let message = |rt: &Runtime<PiluzViewState>| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with("update-error/text"))
            .and_then(|e| e.text)
    };
    assert_eq!(
        message(&rt).as_deref(),
        Some("Update 0.2.0 did not start last time and was rolled back.")
    );
    rt.click("update-error/dismiss");
    frames(&mut rt, 30);
    assert_eq!(message(&rt), None);
    // The release stays skipped, also when a later check finds it again.
    let notice = rt.state.available_update.clone();
    assert_eq!(
        notice.as_ref().map(|u| u.install),
        Some(UpdateInstall::RolledBack)
    );
    rt.update(|v, _| v.available_update = None);
    frames(&mut rt, 30);
    assert!(rt.find("update-available").is_none());
    rt.update(|v, _| v.available_update = notice);
    frames(&mut rt, 2);
    assert_eq!(update_label(&rt), "Update 0.2.0 skipped");
    assert_eq!(message(&rt), None);

    // Another release that fails gets its own banner.
    rt.update(|v, _| {
        if let Some(update) = &mut v.available_update {
            update.version = "0.3.0".to_owned();
        }
    });
    frames(&mut rt, 2);
    assert!(message(&rt).is_some_and(|m| m.contains("0.3.0")));
}

#[test]
fn a_failed_install_shows_a_banner_until_dismissed() {
    for install in [
        UpdateInstall::Manual,
        UpdateInstall::Available,
        UpdateInstall::Downloading,
        UpdateInstall::Ready,
        UpdateInstall::Restarting,
    ] {
        assert!(with_update(install, true).find("update-error").is_none());
    }
    let mut rt = with_update(UpdateInstall::Failed, true);
    assert!(rt.find("update-error/text").is_some());
    rt.click("update-error/dismiss");
    let install = rt.state.available_update.as_ref().map(|u| u.install);
    assert_eq!(install, Some(UpdateInstall::Available));
    assert!(!rt.state.pending_install_update);
    frames(&mut rt, 30);
    assert!(rt.find("update-error/text").is_none());
}

#[test]
fn debug_never_prints_sso_or_update_secrets() {
    let method = SsoMethodItem {
        name: "github".to_owned(),
        display_name: "GitHub".to_owned(),
        login_url: format!("https://user:pw@chat.example.org/login/github?{SECRET_QUERY}#frag"),
    };
    let dbg = format!("{method:?}");
    assert!(dbg.contains("chat.example.org"), "{dbg}");
    for leak in [SECRET_QUERY, "user:pw", "#frag", "/login/github"] {
        assert!(!dbg.contains(leak), "{leak:?} leaked: {dbg}");
    }

    let check = PendingSsoCheck {
        realm_url: format!("https://{EMAIL}@chat.example.org/?{SECRET_QUERY}"),
    };
    let start = PendingSsoStart {
        realm_url: format!("https://chat.example.org/#{SECRET_QUERY}"),
        method_name: "github".to_owned(),
        login_url: method.login_url.clone(),
    };
    let notice = UpdateNotice {
        version: "0.2.0".to_owned(),
        notes_url: Some(format!("https://piluz.zune.test/notes?{SECRET_QUERY}")),
        install: UpdateInstall::Manual,
    };
    let mut login = LoginFormState {
        open: true,
        realm_url: TextEdit::new(format!("https://chat.example.org/?{SECRET_QUERY}")),
        email: TextEdit::new(EMAIL),
        sso_methods: vec![method],
        sso_in_progress: Some("GitHub".to_owned()),
        sso_error: Some(format!("{EMAIL} has no account")),
        zulip_scheme_status: Some(format!("failed for {EMAIL}")),
        ..LoginFormState::default()
    };
    login.api_key.replace_text(API_KEY);
    let mut view = PiluzViewState::demo_rich();
    view.login = login.clone();
    view.pending_sso_check = Some(check.clone());
    view.pending_sso_start = Some(start.clone());
    view.available_update = Some(notice.clone());
    view.pending_url_scheme_action = Some(UrlSchemeAction::OptInZulipSso);

    for dbg in [
        format!("{check:?}"),
        format!("{start:?}"),
        format!("{notice:?}"),
        format!("{login:?}"),
        format!("{view:?}"),
    ] {
        for leak in [
            SECRET_QUERY,
            EMAIL,
            API_KEY,
            "user:pw",
            "piluz.zune.test/notes",
        ] {
            assert!(!dbg.contains(leak), "{leak:?} leaked: {dbg}");
        }
    }
    assert!(format!("{notice:?}").contains("has_notes_url: true"));
    assert!(format!("{view:?}").contains("OptInZulipSso"));
}

/// The SSO demo with `zulip://` allowed, so its methods are usable.
fn opted_in() -> PiluzViewState {
    let mut v = PiluzViewState::demo_login_sso();
    v.login.zulip_scheme_opted_in = true;
    v
}

#[test]
fn methods_from_one_server_never_start_sign_in_on_another() {
    // The URL field now names server B, but the methods came from server A.
    let mut v = opted_in();
    v.login.realm_url = TextEdit::new("https://other.example.net");
    let mut rt = runtime(v.clone());
    assert!(
        rt.find("sso-method-0").is_none(),
        "stale methods are hidden"
    );
    crate::login::start_sso(&mut v, 0);
    assert!(v.pending_sso_start.is_none(), "{:?}", v.pending_sso_start);
    assert!(v.login.sso_in_progress.is_none());

    // A new check for server B drops server A's methods at once.
    rt.click("check-server");
    assert_eq!(
        rt.state.pending_sso_check,
        Some(PendingSsoCheck {
            realm_url: "https://other.example.net".to_owned()
        })
    );
    assert!(rt.state.login.sso_methods.is_empty());
    crate::login::start_sso(&mut rt.state, 0);
    assert!(rt.state.pending_sso_start.is_none());

    // The same server spelled with a trailing slash or capitals still matches.
    let mut v = opted_in();
    v.login.realm_url = TextEdit::new(" https://Chat.Example.org/ ");
    crate::login::start_sso(&mut v, 0);
    assert!(v.pending_sso_start.is_some());
}

#[test]
fn methods_wait_while_a_server_check_is_in_flight() {
    let mut v = opted_in();
    v.login.sso_checking = true;
    let rt = runtime(v.clone());
    assert!(disabled(&rt, "sso-method-0"));
    crate::login::start_sso(&mut v, 0);
    assert!(v.pending_sso_start.is_none());
}

#[test]
fn api_key_sign_in_waits_for_browser_sign_in_and_server_checks() {
    for busy in ["sso", "check"] {
        let mut v = opted_in();
        v.login.email = TextEdit::new(EMAIL);
        v.login.api_key.replace_text(API_KEY);
        match busy {
            "sso" => v.login.sso_in_progress = Some("GitHub".to_owned()),
            _ => v.login.sso_checking = true,
        }
        let mut rt = runtime(v.clone());
        assert!(disabled(&rt, "sign-in"), "{busy}");
        rt.click("sign-in");
        assert!(rt.state.pending_login.is_none(), "{busy}");
        crate::login::submit(&mut v);
        assert!(v.pending_login.is_none(), "{busy}");
        assert!(!v.login.submitting, "{busy}");
    }
}

/// The rich demo (which has Organizations, so the form can close) with the login form open
/// and a browser sign-in waiting for its callback.
fn login_over_orgs() -> PiluzViewState {
    let mut v = PiluzViewState::demo_rich();
    v.login = opted_in().login;
    v.login.sso_in_progress = Some("GitHub".to_owned());
    v.login.error = Some("old error".to_owned());
    v.login.sso_error = Some("old SSO error".to_owned());
    v
}

fn assert_closed_and_cancelled(v: &PiluzViewState, how: &str) {
    assert!(!v.login.open, "{how}");
    assert!(
        v.pending_sso_cancel,
        "{how}: the browser sign-in is cancelled"
    );
    assert!(v.login.sso_in_progress.is_none(), "{how}");
    assert!(
        v.login.error.is_none() && v.login.sso_error.is_none(),
        "{how}"
    );
}

#[test]
fn closing_the_login_form_cancels_browser_sign_in() {
    let mut rt = runtime(login_over_orgs());
    rt.click("cancel");
    assert_closed_and_cancelled(&rt.state, "Cancel");

    let mut rt = runtime(login_over_orgs());
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('o'),
        mods: rune::Mods {
            ctrl: true,
            shift: true,
            ..rune::Mods::default()
        },
    });
    frames(&mut rt, 2);
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.role == "menuitemradio")
        .and_then(|e| e.key)
        .unwrap_or_else(|| panic!("an Organization row"));
    rt.click(&row);
    assert_closed_and_cancelled(&rt.state, "Organization row");

    let mut rt = runtime(login_over_orgs());
    tap(&mut rt, "server-url/input-box/input");
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('1'),
        mods: rune::Mods {
            ctrl: true,
            ..rune::Mods::default()
        },
    });
    frames(&mut rt, 1);
    assert_closed_and_cancelled(&rt.state, "Ctrl+1");
}

#[test]
fn return_in_the_server_url_checks_the_server_until_credentials_are_typed() {
    let mut v = PiluzViewState::from_app_state(&zmodel::AppState::default());
    v.open_login_if_empty();
    v.login.realm_url = TextEdit::new("https://chat.example.org");
    let mut rt = runtime(v.clone());
    tap(&mut rt, "server-url/input-box/input");
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    frames(&mut rt, 1);
    assert_eq!(
        rt.state.pending_sso_check,
        Some(PendingSsoCheck {
            realm_url: "https://chat.example.org".to_owned()
        })
    );
    assert!(rt.state.pending_login.is_none());

    v.login.email = TextEdit::new(EMAIL);
    v.login.api_key.replace_text(API_KEY);
    let mut rt = runtime(v);
    tap(&mut rt, "server-url/input-box/input");
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    frames(&mut rt, 1);
    assert!(rt.state.pending_sso_check.is_none());
    assert!(
        rt.state.pending_login.is_some(),
        "with credentials, Return signs in"
    );
}
