//! What asks for a new sign-in: the banner and the status bar in every view, the login form they
//! lead to, and the server URL field.

use rune::{Key, Runtime, TextEdit};
use zmodel::{
    AccountId, ActiveView, AppState, ConnectionState, ConversationKey, MessageId, UserId,
};

use crate::i18n::translated_and_english_locales;
use crate::layout_tests::{
    SHORT, TILED, assert_audit_clean, element, press, settle, show, sized, type_text,
};
use crate::state::{display_realm_for_input, has_web_scheme};
use crate::{
    PendingSsoCheck, PiluzViewState, SignInPrompt, SignInReason, demo_dm_inbox_app_state,
    normalize_server_url,
};

type Window = Runtime<PiluzViewState>;

const WIDE: (f32, f32) = (1280.0, 800.0);
const URL_INPUT: &str = "server-url/input-box/input";
const PREFIX: &str = "server-url/input-box/https-prefix";
const REASONS: [(SignInReason, &str); 3] = [
    (
        SignInReason::AuthRejected,
        "The server no longer accepts this sign-in.",
    ),
    (
        SignInReason::MissingCredentials,
        "No saved sign-in was found for this Organization.",
    ),
    (
        SignInReason::KeychainError,
        "Could not read the saved sign-in from your keychain.",
    ),
];

fn has(rt: &Window, suffix: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.path.ends_with(suffix))
}

fn text_of(rt: &Window, suffix: &str) -> String {
    element(rt, suffix).text.unwrap_or_default()
}

fn prompt(realm_url: &str, reason: SignInReason) -> SignInPrompt {
    SignInPrompt {
        realm_url: realm_url.to_owned(),
        reason,
    }
}

/// The demo without a connection, as a start without a sign-in leaves it, with `view` open.
fn offline_app(view: ActiveView) -> AppState {
    let mut app = demo_dm_inbox_app_state();
    let acct = &mut app.accounts[0];
    acct.connection = ConnectionState::Offline;
    if view.conversation().is_none() {
        acct.messages.reset(None);
    }
    acct.set_active_view(Some(view));
    app
}

fn signed_out(view: ActiveView, reason: SignInReason) -> PiluzViewState {
    let app = offline_app(view);
    let mut v = PiluzViewState::from_app_state(&app);
    let acct = &app.accounts[0];
    v.shared
        .sign_in_required
        .insert(acct.id.clone(), prompt(&acct.realm_url, reason));
    v
}

/// Every view, and the Inbox with and without a Direct Message open.
fn views() -> Vec<(&'static str, ActiveView)> {
    let dm = ConversationKey::direct_message([UserId(8), UserId(10)]);
    let search = |query: &str| ActiveView::Search {
        query: query.to_owned(),
    };
    vec![
        (
            "Conversation",
            ActiveView::Conversation(ConversationKey::channel_topic(
                zmodel::ChannelId(3),
                "M1 demo",
            )),
        ),
        ("Unread", ActiveView::Unread),
        ("Combined Feed", ActiveView::CombinedFeed),
        ("Mentions", ActiveView::Mentions),
        ("Starred", ActiveView::Starred),
        ("Search", search("lisbon")),
        ("Inbox", ActiveView::Inbox { selected: None }),
        ("Inbox with a DM", ActiveView::for_conversation(dm)),
    ]
}

#[test]
fn every_view_asks_for_the_missing_sign_in_once_at_every_width() {
    for size in [WIDE, SHORT, TILED] {
        for (name, view) in views() {
            for (reason, message) in REASONS {
                let what = format!("{name} at {size:?}, {reason:?}");
                let mut rt = sized(signed_out(view.clone(), reason), size);
                let banners = rt
                    .elements()
                    .into_iter()
                    .filter(|e| !e.exiting && e.path.ends_with("/signed-out"))
                    .collect::<Vec<_>>();
                assert_eq!(banners.len(), 1, "{what}");
                assert_eq!(banners[0].role, "alert", "{what}");
                assert_eq!(text_of(&rt, "signed-out/text"), message, "{what}");
                assert!(!has(&rt, "offline-banner"), "{what}");
                let [x, y, w, h] = element(&rt, "signed-out/sign-in-again").rect;
                assert!(
                    x >= 0.0 && y >= 0.0 && x + w <= size.0 && y + h <= size.1,
                    "{what}: the button is off screen"
                );
                assert_audit_clean(&rt, &what);
                rt.click("signed-out/sign-in-again");
                assert!(rt.state.login.open, "{what}");
                assert_eq!(rt.state.login.realm_url.text, "chat.zune.test", "{what}");
            }
        }
    }
}

#[test]
fn a_missing_sign_in_is_said_once_and_without_a_connection_status() {
    let view = || ActiveView::CombinedFeed;
    let mut rt = sized(signed_out(view(), SignInReason::MissingCredentials), WIDE);
    assert!(has(&rt, "signed-out"));
    assert!(!has(&rt, "status-bar/connection"), "the banner says it");
    let dot = |rt: &mut Window| {
        let paint = rt.frame_snapshot(1.0 / 60.0).snapshot.commands;
        let elements = rt.elements();
        let dot = elements
            .iter()
            .position(|e| e.path.ends_with("status-bar/connection/dot"));
        paint.iter().find_map(|command| match command {
            rune::PaintCommand::Fill {
                element_index,
                color,
                ..
            } if element_index.is_some() && *element_index == dot => Some(*color),
            _ => None,
        })
    };

    // Without a prompt the same window is offline, and grey.
    rt.state.shared.sign_in_required.clear();
    settle(&mut rt);
    assert_eq!(text_of(&rt, "status-bar/connection/label"), "Offline");
    assert!(
        element(&rt, "status-bar")
            .label
            .is_some_and(|label| label == "Offline")
    );
    assert_eq!(dot(&mut rt), Some(crate::theme::dark().offline));
    assert!(!has(&rt, "signed-out"));
}

#[test]
fn a_prompt_of_another_organization_shows_only_there() {
    let app = offline_app(ActiveView::CombinedFeed);
    let mut v = PiluzViewState::from_app_state(&app);
    v.shared.sign_in_required.insert(
        AccountId("labs".to_owned()),
        prompt("https://labs.zune.test/", SignInReason::MissingCredentials),
    );
    let mut rt = sized(v, WIDE);
    assert!(!has(&rt, "signed-out"));
    assert!(text_of(&rt, "status-bar/connection/label").starts_with("Offline"));

    let mut app = app;
    app.active_account = Some(AccountId("labs".to_owned()));
    rt.update(move |v, _| v.sync_from_app_state(&app));
    settle(&mut rt);
    rt.click("signed-out/sign-in-again");
    assert_eq!(rt.state.login.realm_url.text, "labs.zune.test");
}

#[test]
fn a_prompt_never_prints_more_of_the_url_than_its_origin() {
    let text = format!(
        "{:?}",
        prompt(
            "https://owner:pw@chat.zune.test/path?token=s3cr3t",
            SignInReason::KeychainError
        )
    );
    assert!(
        text.contains("chat.zune.test") && text.contains("KeychainError"),
        "{text}"
    );
    for leak in ["owner", "pw", "path", "token", "s3cr3t"] {
        assert!(!text.contains(leak), "{leak}: {text}");
    }
}

#[test]
fn the_status_and_the_banner_fit_in_every_locale() {
    let mut windows = [SHORT, TILED].map(|size| {
        let state = signed_out(ActiveView::CombinedFeed, REASONS[0].0);
        (size, sized(state, size))
    });
    let app = offline_app(ActiveView::CombinedFeed);
    let banners = REASONS.map(|(reason, _)| signed_out(ActiveView::CombinedFeed, reason));
    for locale in translated_and_english_locales() {
        for (size, rt) in &mut windows {
            for banner in &banners {
                let mut v = banner.clone();
                v.set_locale(locale);
                v.sync_from_app_state(&app);
                show(rt, v);
                assert!(
                    !element(rt, "signed-out/text").text_cut,
                    "{locale} {size:?}"
                );
                let [x, _, w, _] = element(rt, "signed-out/sign-in-again").rect;
                assert!(x >= 0.0 && x + w <= size.0, "{locale} {size:?}");
            }
        }
    }
}

/// The login form still holds what it found about another server.
#[test]
fn signing_in_again_drops_what_the_form_held_about_another_server() {
    let mut v = signed_out(ActiveView::CombinedFeed, SignInReason::MissingCredentials);
    v.login = PiluzViewState::demo_login_sso().login;
    v.login.open = false;
    v.shared.zulip_scheme.opted_in = true;
    v.login.error = Some("old error".to_owned());
    v.login.sso_error = Some("old SSO error".to_owned());
    v.login.sso_in_progress = Some("GitHub".to_owned());
    let mut rt = sized(v.clone(), WIDE);
    rt.click("signed-out/sign-in-again");
    settle(&mut rt);
    let login = &rt.state.login;
    assert!(login.error.is_none() && login.sso_error.is_none());
    assert!(login.sso_methods.is_empty() && login.sso_checked_url.is_none());
    assert!(login.sso_in_progress.is_none());
    assert!(crate::intent::test_support::has_sso_cancel(&rt.state));
    assert!(
        rt.state.shared.zulip_scheme.opted_in,
        "that is not about the server"
    );
    assert!(!has(&rt, "sso-method-0"));

    // The methods of the same server stay, however its URL was spelled.
    v.login.realm_url = TextEdit::new("Chat.Zune.test");
    v.login.sso_checked_url = Some("https://chat.zune.test".to_owned());
    v.login.sso_in_progress = None;
    let mut rt = sized(v, WIDE);
    rt.click("signed-out/sign-in-again");
    settle(&mut rt);
    let login = &rt.state.login;
    assert!(login.error.is_none() && login.sso_error.is_none());
    assert_eq!(login.sso_methods.len(), 4);
    assert!(!crate::intent::test_support::has_sso_cancel(&rt.state));
    assert!(has(&rt, "sso-method-0"));
}

/// The form keeps what was typed when it closes, but only for the server it was typed for.
#[test]
fn credentials_typed_for_another_server_are_never_offered_to_this_one() {
    let typed_for = |server: &str| {
        let view = signed_out(ActiveView::CombinedFeed, SignInReason::MissingCredentials);
        let mut rt = sized(view, WIDE);
        rt.update(|v, _| v.open_login());
        settle(&mut rt);
        for (input, text) in [
            (URL_INPUT, server),
            ("email/input", "me@other.zune.test"),
            ("api-key/input", "k3y"),
        ] {
            rt.click(input);
            type_text(&mut rt, text);
        }
        rt.click("cancel");
        settle(&mut rt);
        assert!(!rt.state.login.open);
        assert_eq!(rt.state.login.api_key.text, "k3y");
        rt.click("signed-out/sign-in-again");
        settle(&mut rt);
        assert_eq!(rt.state.login.realm_url.text, "chat.zune.test");
        assert!(rt.state.login.api_key.is_secure());
        rt
    };

    let mut rt = typed_for("other.zune.test");
    assert_eq!(rt.state.login.email.text, "");
    assert_eq!(rt.state.login.api_key.text, "");
    rt.click("sign-in");
    assert!(crate::intent::test_support::last_login(&rt.state).is_none());
    assert!(rt.state.login.error.is_some());
    // The new edit is the one the field shows.
    rt.click("api-key/input");
    type_text(&mut rt, "n3w");
    assert_eq!(rt.state.login.api_key.text, "n3w");
    assert!(rt.state.login.api_key.is_secure());

    // Drawing the field secures its edit, so this looks before that.
    let mut v = login_form();
    v.login.realm_url = TextEdit::new("other.zune.test");
    v.login.api_key.replace_text("k3y");
    v.open_login_for("https://chat.zune.test/");
    assert!(v.login.api_key.is_secure() && v.login.api_key.text.is_empty());

    let rt = typed_for("https://Chat.Zune.test/");
    assert_eq!(rt.state.login.email.text, "me@other.zune.test");
    assert_eq!(rt.state.login.api_key.text, "k3y");
}

#[test]
fn a_server_that_is_not_https_keeps_its_scheme_in_the_form() {
    let app = offline_app(ActiveView::CombinedFeed);
    let mut v = PiluzViewState::from_app_state(&app);
    v.shared.sign_in_required.insert(
        app.accounts[0].id.clone(),
        prompt("http://127.0.0.1:9991/", SignInReason::MissingCredentials),
    );
    let mut rt = sized(v, WIDE);
    rt.click("signed-out/sign-in-again");
    settle(&mut rt);
    assert_eq!(rt.state.login.realm_url.text, "http://127.0.0.1:9991");
    assert!(!has(&rt, PREFIX));
}

#[test]
fn server_urls_compare_and_show_without_their_spelling() {
    for (typed, normalized) in [
        ("chat.zune.test", "https://chat.zune.test"),
        (" Chat.Zune.Test/ ", "https://chat.zune.test"),
        ("https://chat.zune.test//", "https://chat.zune.test"),
        ("HTTPS://chat.zune.test", "https://chat.zune.test"),
        (
            "chat.zune.test:8443/zulip",
            "https://chat.zune.test:8443/zulip",
        ),
        ("http://127.0.0.1:9991/", "http://127.0.0.1:9991"),
        ("  ", ""),
        ("", ""),
    ] {
        assert_eq!(normalize_server_url(typed), normalized, "{typed:?}");
    }
    for (url, shown) in [
        ("https://chat.zune.test/", "chat.zune.test"),
        ("HTTPS://chat.zune.test", "chat.zune.test"),
        (
            "https://chat.zune.test:8443/zulip/",
            "chat.zune.test:8443/zulip",
        ),
        ("http://127.0.0.1:9991/", "http://127.0.0.1:9991"),
        ("chat.zune.test", "chat.zune.test"),
        ("", ""),
    ] {
        assert_eq!(display_realm_for_input(url), shown, "{url:?}");
        assert_eq!(
            normalize_server_url(shown),
            normalize_server_url(url),
            "{url:?} names the same server either way"
        );
    }
    for (typed, brings) in [
        ("https://chat.zune.test", true),
        (" HTTP://127.0.0.1", true),
        ("https://", true),
        ("https:/", false),
        ("https.zune.test", false),
        ("chat.zune.test", false),
        ("ñandú.zune.test", false),
        ("", false),
    ] {
        assert_eq!(has_web_scheme(typed), brings, "{typed:?}");
    }
}

fn login_form() -> PiluzViewState {
    let mut v = PiluzViewState::from_app_state(&AppState::default());
    v.open_login_if_empty();
    v
}

#[test]
fn the_grey_prefix_stands_in_for_a_scheme_and_goes_when_one_is_typed() {
    let mut rt = sized(login_form(), WIDE);
    assert_eq!(text_of(&rt, "https-prefix/text"), "https://");
    let [box_x, box_y, box_w, box_h] = element(&rt, "server-url/input-box").rect;
    let [prefix_x, _, prefix_w, _] = element(&rt, PREFIX).rect;
    let [input_x, _, input_w, _] = element(&rt, URL_INPUT).rect;
    assert!(prefix_x >= box_x && prefix_x + prefix_w <= input_x + 0.5);
    assert!((input_x + input_w) <= box_x + box_w + 0.5);
    // As tall as the fields under it.
    assert!((box_h - element(&rt, "email/input").rect[3]).abs() < 0.5);
    assert_audit_clean(&rt, "the empty form");

    rt.click(URL_INPUT);
    type_text(&mut rt, "https:/");
    assert!(has(&rt, PREFIX));
    type_text(&mut rt, "/");
    assert!(!has(&rt, PREFIX));
    type_text(&mut rt, "chat.zune.test");
    assert_eq!(rt.state.login.realm_url.text, "https://chat.zune.test");
    assert!(element(&rt, URL_INPUT).focused, "the caret stays");
    let [input_x, input_y, input_w, _] = element(&rt, URL_INPUT).rect;
    assert!((input_x - box_x).abs() < 1.5 && (input_w - box_w).abs() < 3.0);
    assert!((input_y - box_y).abs() < 1.5);

    // Deleting back into the scheme brings the prefix back, and typing goes on.
    for _ in 0.."/chat.zune.test".len() {
        press(&mut rt, Key::Backspace);
    }
    assert_eq!(rt.state.login.realm_url.text, "https:/");
    assert!(has(&rt, PREFIX));
    assert!(element(&rt, URL_INPUT).focused);
}

#[test]
fn a_click_on_the_prefix_goes_to_the_url() {
    let focused = |rt: &Window, suffix: &str| element(rt, suffix).focused;
    let mut rt = sized(login_form(), WIDE);
    for from in ["email/input", URL_INPUT] {
        rt.click(from);
        assert!(focused(&rt, from));
        rt.click(PREFIX);
        settle(&mut rt);
        assert!(focused(&rt, URL_INPUT), "from {from}");
    }
    type_text(&mut rt, "chat.zune.test");
    assert_eq!(rt.state.login.realm_url.text, "chat.zune.test");
    assert_audit_clean(&rt, "the prefix");

    // Tab never stops on it.
    for _ in 0..12 {
        press(&mut rt, Key::Tab);
        assert!(!focused(&rt, PREFIX));
    }
}

#[test]
fn the_prefix_is_left_of_the_url() {
    for locale in ["en", "es"] {
        let mut v = login_form();
        v.set_locale(locale);
        let rt = sized(v, TILED);
        assert!(
            element(&rt, PREFIX).rect[0] < element(&rt, URL_INPUT).rect[0],
            "{locale}"
        );
        assert_audit_clean(&rt, locale);
    }
}

#[test]
fn a_bare_host_is_checked_and_signed_in_to() {
    let mut rt = sized(login_form(), WIDE);
    rt.click(URL_INPUT);
    type_text(&mut rt, "chat.zune.test:8443/zulip");
    press(&mut rt, Key::Enter);
    assert_eq!(
        crate::intent::test_support::last_sso_check(&rt.state),
        Some(PendingSsoCheck {
            realm_url: "chat.zune.test:8443/zulip".to_owned()
        })
    );
    rt.state.drain_intents();
    rt.state.login.sso_checking = false;
    settle(&mut rt);
    rt.click("email/input");
    type_text(&mut rt, "ada@zune.test");
    rt.click("api-key/input");
    type_text(&mut rt, "k3y");
    press(&mut rt, Key::Enter);
    let sent = crate::intent::test_support::last_login(&rt.state);
    assert_eq!(
        sent.as_ref().map(|login| login.realm_url.as_str()),
        Some("chat.zune.test:8443/zulip")
    );
}

#[test]
fn methods_found_for_a_bare_host_belong_to_the_https_server() {
    let mut v = PiluzViewState::demo_login_sso();
    v.shared.zulip_scheme.opted_in = true;
    for (typed, same) in [
        ("chat.example.org", true),
        ("https://chat.example.org/", true),
        ("HTTPS://Chat.Example.org", true),
        ("http://chat.example.org", false),
        ("chat.example.org:8443", false),
        ("chat.example.org/zulip", false),
    ] {
        v.login.realm_url = TextEdit::new(typed);
        assert_eq!(
            has(&sized(v.clone(), WIDE), "sso-method-0"),
            same,
            "{typed}"
        );
    }
}

#[test]
fn saved_messages_stay_readable_under_the_prompt() {
    let dm = ConversationKey::direct_message([UserId(8), UserId(10)]);
    let v = signed_out(
        ActiveView::for_conversation(dm),
        SignInReason::MissingCredentials,
    );
    let rt = sized(v, WIDE);
    let messages = &rt.state.conversation.messages;
    assert!(messages.iter().any(|m| m.id == MessageId(133)));
    assert!(has(&rt, "message-rows"));
}
