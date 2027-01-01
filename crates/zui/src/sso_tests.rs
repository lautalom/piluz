//! The browser sign-in controls, the `zulip://` opt-in, the update notice, and redaction of
//! the new state in `Debug`.

use rune::{Runtime, TextEdit};

use crate::a11y_tests::{UPDATE_INSTALLS, focused, tab_to};
use crate::tests::{frames, runtime, settle, tap};
use crate::{
    LoginFormState, PendingSsoCheck, PendingSsoStart, PiluzViewState, SettingsChange,
    SsoMethodItem, UpdateCheck, UpdateFrequency, UpdateInstall, UpdateMode, UpdateNotice,
    UpdateProgress, UpdateStep, UrlSchemeAction,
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
    assert!(crate::intent::test_support::last_sso_check(&rt.state).is_none());
    assert!(
        rt.state.login.sso_error.is_some(),
        "a blank URL explains itself"
    );
    assert!(!rt.state.login.sso_checking);

    rt.state.login.realm_url = TextEdit::new("  https://chat.example.org ");
    rt.frame(0.0);
    rt.click("check-server");
    assert_eq!(
        crate::intent::test_support::last_sso_check(&rt.state),
        Some(PendingSsoCheck {
            realm_url: "https://chat.example.org".to_owned()
        })
    );
    assert!(rt.state.login.sso_checking);
    assert!(rt.state.login.sso_error.is_none());
    rt.frame(0.0);
    assert!(disabled(&rt, "check-server"), "disabled while checking");

    rt.state.drain_intents();
    rt.click("check-server");
    assert!(
        crate::intent::test_support::last_sso_check(&rt.state).is_none(),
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
    v.shared.zulip_scheme.opted_in = true;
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
    assert!(crate::intent::test_support::last_sso_start(&rt.state).is_none());
    assert!(rt.state.login.sso_in_progress.is_none());
    assert!(
        crate::intent::test_support::last_url_scheme_action(&rt.state).is_none(),
        "zulip:// is never claimed without asking"
    );

    rt.click("zulip-sso-opt-in");
    assert_eq!(
        crate::intent::test_support::last_url_scheme_action(&rt.state),
        Some(UrlSchemeAction::OptInZulipSso)
    );
}

#[test]
fn the_opt_in_stands_out_until_the_links_are_allowed() {
    let shown = |rt: &Runtime<PiluzViewState>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.ends_with(key))
            .unwrap_or_else(|| panic!("no element {key:?}"))
    };
    let accent = crate::theme::dark().accent;
    let mut v = PiluzViewState::demo_login_sso();
    let rt = runtime(v.clone());
    let opt_in = shown(&rt, "zulip-sso-opt-in");
    let method = shown(&rt, "sso-method-0");
    assert_eq!(opt_in.fill, accent);
    assert_ne!(shown(&rt, "sign-in").fill, accent, "one accented button");
    assert!(opt_in.rect[1] + opt_in.rect[3] <= method.rect[1]);
    assert_eq!((opt_in.opacity, method.opacity), (1.0, 0.5));

    v.shared.zulip_scheme.opted_in = true;
    let rt = runtime(v);
    assert_eq!(shown(&rt, "sso-method-0").opacity, 1.0);
    assert_eq!(shown(&rt, "sign-in").fill, accent);
}

fn element_of(rt: &Runtime<PiluzViewState>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(key))
}

#[test]
fn the_methods_read_as_a_locked_second_step_until_the_opt_in() {
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    let y = |rt: &Runtime<PiluzViewState>, key: &str| element_of(rt, key).map(|e| e.rect[1]);
    for key in ["zulip-scheme/step/badge", "sso/title", "sso-locked"] {
        assert!(y(&rt, key).is_some(), "{key}");
    }
    assert!(y(&rt, "zulip-scheme") < y(&rt, "sso/title"));
    assert!(y(&rt, "sso/title") < y(&rt, "sso-locked"));
    assert!(y(&rt, "sso-locked") < y(&rt, "sso-method-0"));

    rt.state.shared.zulip_scheme.opted_in = true;
    settle(&mut rt);
    assert!(element_of(&rt, "sso-locked").is_none());
    assert!(element_of(&rt, "zulip-sso-info").is_none());
    assert!(element_of(&rt, "zulip-scheme/step/badge").is_none());
    assert!(y(&rt, "sso/title") < y(&rt, "zulip-scheme-ready"));
}

#[test]
fn the_info_button_toggles_the_explanation_and_escape_closes_it() {
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    assert!(element_of(&rt, "zulip-sso-info-panel").is_none());
    rt.click("zulip-sso-info");
    frames(&mut rt, 1);
    assert!(element_of(&rt, "zulip-sso-info-panel").is_some());
    assert!(
        crate::intent::test_support::last_url_scheme_action(&rt.state).is_none(),
        "reading about the links allows nothing"
    );
    rt.click("zulip-sso-info");
    frames(&mut rt, 1);
    assert!(element_of(&rt, "zulip-sso-info-panel").is_none());

    assert!(tab_to(&mut rt, "zulip-sso-info"), "{}", focused(&rt));
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    frames(&mut rt, 1);
    assert!(element_of(&rt, "zulip-sso-info-panel").is_some());
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    frames(&mut rt, 1);
    assert!(element_of(&rt, "zulip-sso-info-panel").is_none());
    assert!(focused(&rt).ends_with("zulip-sso-info"), "{}", focused(&rt));
    assert!(rt.state.login.open, "Escape closed only the explanation");
}

#[test]
fn focus_moves_to_the_methods_once_the_pressed_opt_in_succeeds() {
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    assert!(tab_to(&mut rt, "zulip-sso-opt-in"), "{}", focused(&rt));
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    frames(&mut rt, 1);
    rt.state.shared.zulip_scheme.opted_in = true;
    settle(&mut rt);
    assert!(focused(&rt).ends_with("sso-method-0"), "{}", focused(&rt));

    // Allowed somewhere else, such as in Settings, the form does not take focus.
    let mut rt = runtime(PiluzViewState::demo_login_sso());
    rt.state.shared.zulip_scheme.opted_in = true;
    settle(&mut rt);
    assert!(!focused(&rt).contains("sso-method"), "{}", focused(&rt));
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
    v.shared.zulip_scheme.opted_in = true;
    let mut rt = runtime(v);
    assert!(rt.find("zulip-sso-opt-in").is_none());
    rt.click("zulip-sso-restore");
    assert_eq!(
        crate::intent::test_support::last_url_scheme_action(&rt.state),
        Some(UrlSchemeAction::RestoreZulipSso)
    );
}

#[test]
fn an_enabled_method_starts_and_cancels_browser_sign_in() {
    let mut v = PiluzViewState::demo_login_sso();
    v.shared.zulip_scheme.opted_in = true;
    let mut rt = runtime(v);
    assert!(!disabled(&rt, "sso-method-3"));
    tap(&mut rt, "sso-method-3");
    assert_eq!(
        crate::intent::test_support::last_sso_start(&rt.state),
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
    assert!(crate::intent::test_support::has_sso_cancel(&rt.state));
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
    v.shared.available_update = Some(UpdateNotice {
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
    assert!(crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::OpenNotes
    ));
    assert!(
        crate::intent::test_support::open_urls(&rt.state).is_empty(),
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
    v.shared.available_update = Some(UpdateNotice {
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
        (UpdateInstall::RestartFailed, "Restart to update"),
    ] {
        let mut rt = with_update(install, true);
        assert_eq!(update_label(&rt), format!("{shown}, Update 0.2.0"));
        assert!(!disabled(&rt, "update-available"), "{install:?}");
        rt.click("update-available");
        assert!(
            crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::Install),
            "{install:?}"
        );
        assert!(
            !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::OpenNotes),
            "{install:?}"
        );

        // The release notes stay one click away.
        rt.state.drain_intents();
        rt.click("update-notes");
        assert!(
            crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::OpenNotes),
            "{install:?}"
        );
        assert!(
            !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::Install),
            "{install:?}"
        );
        assert!(
            crate::intent::test_support::open_urls(&rt.state).is_empty(),
            "{install:?}"
        );
    }
    let mut rt = with_update(UpdateInstall::Restarting, true);
    assert_eq!(update_label(&rt), "Restarting..., Update 0.2.0");
    assert!(disabled(&rt, "update-available"));
    rt.click("update-available");
    assert!(!crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::Install
    ));
    assert!(rt.find("update-notes").is_some());
    assert!(rt.find("update-cancel").is_none());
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
    assert!(crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::OpenNotes
    ));

    let mut rt = with_update(UpdateInstall::Manual, false);
    assert_eq!(update_label(&rt), "Update 0.2.0");
    assert_eq!(role_of(&rt, "update-available"), "note");
    rt.click("update-available");
    assert!(!crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::OpenNotes
    ));
    assert!(!crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::Install
    ));
    assert!(rt.find("update-notes").is_none());
}

#[test]
fn a_rolled_back_update_is_explained_and_not_offered() {
    let mut rt = with_update(UpdateInstall::RolledBack, false);
    assert!(rt.find("update-notes").is_none());
    rt.click("update-available");
    assert!(
        !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::Install)
            && !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::OpenNotes)
    );

    let mut rt = with_update(UpdateInstall::RolledBack, true);
    assert_eq!(update_label(&rt), "Update 0.2.0 skipped");
    assert_eq!(role_of(&rt, "update-available"), "note");
    rt.click("update-available");
    assert!(
        !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::Install)
            && !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::OpenNotes)
    );
    rt.click("update-notes");
    assert!(crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::OpenNotes
    ));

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
    let notice = rt.state.shared.available_update.clone();
    assert_eq!(
        notice.as_ref().map(|u| u.install),
        Some(UpdateInstall::RolledBack)
    );
    rt.update(|v, _| v.shared.available_update = None);
    frames(&mut rt, 30);
    assert!(rt.find("update-available").is_none());
    rt.update(|v, _| v.shared.available_update = notice);
    frames(&mut rt, 2);
    assert_eq!(update_label(&rt), "Update 0.2.0 skipped");
    assert_eq!(message(&rt), None);

    // Another release that fails gets its own banner.
    rt.update(|v, _| {
        if let Some(update) = &mut v.shared.available_update {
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
        UpdateInstall::Downloading(UpdateProgress::default()),
        UpdateInstall::Ready,
        UpdateInstall::Restarting,
    ] {
        assert!(with_update(install, true).find("update-error").is_none());
    }
    for (failed, dismissed) in [
        (UpdateInstall::Failed, UpdateInstall::Available),
        // Downloaded already, so there is nothing to download again.
        (UpdateInstall::RestartFailed, UpdateInstall::Ready),
    ] {
        let mut rt = with_update(failed, true);
        assert!(rt.find("update-error/text").is_some());
        rt.click("update-error/dismiss");
        let install = rt.state.shared.available_update.as_ref().map(|u| u.install);
        assert_eq!(install, Some(dismissed));
        assert!(!crate::intent::test_support::has_update(
            &rt.state,
            crate::UpdateIntent::Install
        ));
        frames(&mut rt, 30);
        assert!(rt.find("update-error/text").is_none());
    }
}

fn progress(rt: &Runtime<PiluzViewState>) -> (Option<String>, bool) {
    let elements = rt.elements();
    let has = |key: &str| elements.iter().any(|e| !e.exiting && e.path.ends_with(key));
    let text = elements
        .iter()
        .find(|e| !e.exiting && e.path.ends_with("update-available/text"))
        .and_then(|e| e.text.clone());
    assert_ne!(has("update-available/bar/pulse"), has("bar/done"));
    (text, has("update-available/bar/pulse"))
}

#[test]
fn a_download_shows_its_progress_and_can_be_cancelled() {
    let at = |step, percent| UpdateInstall::Downloading(UpdateProgress { step, percent });
    let mut rt = with_update(at(UpdateStep::Downloading, Some(25)), true);
    assert_eq!(role_of(&rt, "update-available"), "progressbar");
    assert_eq!(update_label(&rt), "Downloading update, 25%, Update 0.2.0");
    assert_eq!(
        progress(&rt),
        (Some("Downloading update, 25%".into()), false)
    );
    let widths = |rt: &Runtime<PiluzViewState>| {
        let width = |key: &str| {
            let elements = rt.elements();
            let found = elements.iter().find(|e| e.path.ends_with(key));
            found.map_or(0.0, |e| e.rect[2])
        };
        width("bar/done") / width("update-available/bar")
    };
    assert!((widths(&rt) - 0.25).abs() < 0.01, "{}", widths(&rt));
    rt.update(|v, _| {
        if let Some(update) = &mut v.shared.available_update {
            update.install = at(UpdateStep::Downloading, Some(80));
        }
    });
    rt.settle_all();
    frames(&mut rt, 30);
    assert!((widths(&rt) - 0.8).abs() < 0.01, "{}", widths(&rt));

    // Without a size, something still moves.
    for (step, text) in [
        (UpdateStep::Downloading, "Downloading update..."),
        (UpdateStep::Preparing, "Preparing update..."),
    ] {
        let rt = with_update(at(step, None), true);
        assert_eq!(progress(&rt), (Some(text.to_owned()), true));
    }

    rt.click("update-available");
    assert!(
        !crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::Install)
            && !crate::intent::test_support::has_update(
                &rt.state,
                crate::UpdateIntent::CancelDownload
            )
    );
    rt.click("update-cancel");
    assert!(crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::CancelDownload
    ));
    assert!(!crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::Install
    ));
}

#[test]
fn no_update_is_announced_before_the_sign_in() {
    for install in UPDATE_INSTALLS {
        let signed_in = with_update(install, true);
        assert!(signed_in.find("status-bar").is_some(), "{install:?}");
        assert!(signed_in.find("update-available").is_some(), "{install:?}");
        let failed = signed_in.find("update-error").is_some();

        let mut form_open = signed_in.state.clone();
        form_open.login.open = true;
        let mut signed_out = PiluzViewState::from_app_state(&zmodel::AppState::default());
        signed_out.shared.available_update = signed_in.state.shared.available_update.clone();
        let mut signed_out_form = signed_out.clone();
        signed_out_form.login.open = true;
        for v in [form_open.clone(), signed_out, signed_out_form] {
            let rt = runtime(v);
            for key in [
                "update-available",
                "update-notes",
                "update-cancel",
                "update-error",
            ] {
                assert!(rt.find(key).is_none(), "{install:?} {key}");
            }
            assert!(rt.find("status-bar").is_none(), "{install:?}");
        }
        // It comes back with the form closed, a failure included.
        form_open.login.open = false;
        let rt = runtime(form_open);
        assert!(rt.find("update-available").is_some(), "{install:?}");
        assert_eq!(rt.find("update-error").is_some(), failed, "{install:?}");
    }
}

fn settings_window(change: impl FnOnce(&mut PiluzViewState)) -> Runtime<PiluzViewState> {
    let mut v = PiluzViewState::demo_rich();
    v.open_settings();
    v.open_settings_at(crate::settings::SettingsSection::About);
    change(&mut v);
    runtime(v)
}

fn text_at(rt: &Runtime<PiluzViewState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(key))
        .and_then(|e| e.text)
}

#[test]
fn settings_choose_when_to_check_for_updates() {
    let mut rt = settings_window(|_| {});
    assert!(
        rt.find("update-frequency").is_some(),
        "automatic by default"
    );
    assert_eq!(
        rt.state.shared.prefs.update_frequency,
        UpdateFrequency::OneDay
    );
    rt.click("update-frequency");
    frames(&mut rt, 3);
    rt.click("updates-seven-days");
    frames(&mut rt, 3);
    assert_eq!(
        rt.state.shared.prefs.update_frequency,
        UpdateFrequency::SevenDays
    );
    rt.click("settings-automatic-updates");
    assert!(!rt.state.shared.prefs.automatic_updates());
    frames(&mut rt, 30);
    assert!(rt.find("update-frequency").is_none(), "nothing to repeat");
    rt.click("settings-automatic-updates");
    frames(&mut rt, 30);
    assert!(rt.find("update-frequency").is_some());
    assert_eq!(
        crate::intent::test_support::settings_changes(&rt.state),
        [
            SettingsChange::UpdateFrequency(UpdateFrequency::SevenDays),
            SettingsChange::AutomaticUpdates(false),
            SettingsChange::AutomaticUpdates(true),
        ]
    );
}

#[test]
fn settings_check_for_updates_now_and_say_what_came_of_it() {
    for (check, status) in [
        (UpdateCheck::Idle, None),
        (UpdateCheck::Checking, Some("Checking for updates...")),
        (UpdateCheck::UpToDate, Some("Up to date")),
        (UpdateCheck::Failed, Some("Could not check for updates.")),
        (
            UpdateCheck::Unavailable,
            Some("This copy of Piluz cannot check for updates."),
        ),
    ] {
        for automatic in [true, false] {
            let mut rt = settings_window(|v| {
                v.shared.update_check = check;
                v.shared.prefs.update_mode = if automatic {
                    UpdateMode::Automatic
                } else {
                    UpdateMode::Manual
                };
            });
            let said = text_at(&rt, "settings-updates/check/status");
            assert_eq!(said.as_deref(), status, "{check:?}");
            let checking = check == UpdateCheck::Checking;
            assert_eq!(disabled(&rt, "settings-check-updates"), checking);
            rt.click("settings-check-updates");
            assert_eq!(
                crate::intent::test_support::has_update(&rt.state, crate::UpdateIntent::CheckNow),
                !checking,
                "{check:?}"
            );
            assert!(rt.find("settings-updates/update").is_none());
        }
    }

    // What to do with a release that was found is offered here as well.
    let found = |install| {
        settings_window(move |v| {
            v.shared.available_update = Some(UpdateNotice {
                version: "0.2.0".to_owned(),
                notes_url: None,
                install,
            });
        })
    };
    let mut rt = found(UpdateInstall::Available);
    rt.click("settings-updates/update/update-available");
    assert!(crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::Install
    ));
    let mut rt = found(UpdateInstall::Downloading(UpdateProgress::default()));
    rt.click("settings-updates/update/update-cancel");
    assert!(crate::intent::test_support::has_update(
        &rt.state,
        crate::UpdateIntent::CancelDownload
    ));
    let rt = found(UpdateInstall::RestartFailed);
    assert!(text_at(&rt, "settings-updates/error").is_some());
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
        ..LoginFormState::default()
    };
    login.api_key.replace_text(API_KEY);
    let mut view = PiluzViewState::demo_rich();
    view.login = login.clone();
    view.shared.zulip_scheme.status = Some(format!("failed for {EMAIL}"));
    view.push_intent(crate::HostIntent::Sso(crate::SsoIntent::Check(
        check.clone(),
    )));
    view.push_intent(crate::HostIntent::Sso(crate::SsoIntent::Start(
        start.clone(),
    )));
    view.shared.available_update = Some(notice.clone());
    view.push_intent(crate::HostIntent::UrlScheme(UrlSchemeAction::OptInZulipSso));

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
    v.shared.zulip_scheme.opted_in = true;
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
    assert!(
        crate::intent::test_support::last_sso_start(&v).is_none(),
        "{:?}",
        crate::intent::test_support::last_sso_start(&v)
    );
    assert!(v.login.sso_in_progress.is_none());

    // A new check for server B drops server A's methods at once.
    rt.click("check-server");
    assert_eq!(
        crate::intent::test_support::last_sso_check(&rt.state),
        Some(PendingSsoCheck {
            realm_url: "https://other.example.net".to_owned()
        })
    );
    assert!(rt.state.login.sso_methods.is_empty());
    crate::login::start_sso(&mut rt.state, 0);
    assert!(crate::intent::test_support::last_sso_start(&rt.state).is_none());

    // The same server spelled with a trailing slash or capitals still matches.
    let mut v = opted_in();
    v.login.realm_url = TextEdit::new(" https://Chat.Example.org/ ");
    crate::login::start_sso(&mut v, 0);
    assert!(crate::intent::test_support::last_sso_start(&v).is_some());
}

#[test]
fn methods_wait_while_a_server_check_is_in_flight() {
    let mut v = opted_in();
    v.login.sso_checking = true;
    let rt = runtime(v.clone());
    assert!(disabled(&rt, "sso-method-0"));
    crate::login::start_sso(&mut v, 0);
    assert!(crate::intent::test_support::last_sso_start(&v).is_none());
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
        assert!(
            crate::intent::test_support::last_login(&rt.state).is_none(),
            "{busy}"
        );
        crate::login::submit(&mut v);
        assert!(
            crate::intent::test_support::last_login(&v).is_none(),
            "{busy}"
        );
        assert!(!v.login.submitting, "{busy}");
    }
}

/// The rich demo (which has Organizations, so the form can close) with the login form open
/// and a browser sign-in waiting for its callback.
fn login_over_orgs() -> PiluzViewState {
    let mut v = PiluzViewState::demo_rich();
    let opted = opted_in();
    v.login = opted.login;
    v.shared.zulip_scheme = opted.shared.zulip_scheme;
    v.login.sso_in_progress = Some("GitHub".to_owned());
    v.login.error = Some("old error".to_owned());
    v.login.sso_error = Some("old SSO error".to_owned());
    v
}

fn assert_closed_and_cancelled(v: &PiluzViewState, how: &str) {
    assert!(!v.login.open, "{how}");
    assert!(
        crate::intent::test_support::has_sso_cancel(v),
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
        crate::intent::test_support::last_sso_check(&rt.state),
        Some(PendingSsoCheck {
            realm_url: "https://chat.example.org".to_owned()
        })
    );
    assert!(crate::intent::test_support::last_login(&rt.state).is_none());

    v.login.email = TextEdit::new(EMAIL);
    v.login.api_key.replace_text(API_KEY);
    let mut rt = runtime(v);
    tap(&mut rt, "server-url/input-box/input");
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    frames(&mut rt, 1);
    assert!(crate::intent::test_support::last_sso_check(&rt.state).is_none());
    assert!(
        crate::intent::test_support::last_login(&rt.state).is_some(),
        "with credentials, Return signs in"
    );
}
