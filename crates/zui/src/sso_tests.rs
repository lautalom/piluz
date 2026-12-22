//! The browser sign-in controls, the `zulip://` opt-in, the update notice, and redaction of
//! the new state in `Debug`.

use rune::{Runtime, TextEdit};

use crate::tests::{runtime, tap};
use crate::{
    LoginFormState, PendingSsoCheck, PendingSsoStart, PiluzViewState, SsoMethodItem, UpdateNotice,
    UrlSchemeAction,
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
    for key in ["sso-method-0", "sso-method-1"] {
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
    assert!(!disabled(&rt, "sso-method-1"));
    tap(&mut rt, "sso-method-1");
    assert_eq!(
        rt.state.pending_sso_start,
        Some(PendingSsoStart {
            realm_url: "https://chat.example.org".to_owned(),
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
