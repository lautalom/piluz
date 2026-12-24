//! Layout at the smallest supported windows: the Conversation header at 941x508 and 1024x680,
//! and the login card at 941x508.

use rune::{A11yAuditOptions, ElementInfo, Env, Key, KeyEvent, Runtime, TextEdit};

use crate::tests::{frames, tap};
use crate::{PiluzViewState, SsoMethodItem, supported_locales};

const SHORT: (f32, f32) = (941.0, 508.0);
const NARROW: (f32, f32) = (1024.0, 680.0);

fn sized(state: PiluzViewState, size: (f32, f32)) -> Runtime<PiluzViewState> {
    let mut rt = Runtime::new(state, crate::view, size, Env::new(true, 1.0));
    for _ in 0..6 {
        rt.settle_all();
        frames(&mut rt, 1);
    }
    rt
}

fn element(rt: &Runtime<PiluzViewState>, suffix: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.ends_with(suffix))
        .unwrap_or_else(|| panic!("no element {suffix:?}"))
}

/// A Conversation with unread messages, and text in the search field.
fn busy_header(locale: &str) -> PiluzViewState {
    let mut v = PiluzViewState::demo_daily_driver();
    v.set_locale(locale);
    v.conversation.unread = 12;
    v.search = TextEdit::new("from:sam roadmap");
    v
}

#[test]
fn header_controls_fit_side_by_side_in_every_locale() {
    for size in [SHORT, NARROW] {
        for locale in supported_locales() {
            let rt = sized(busy_header(locale), size);
            let header = element(&rt, "conversation-header").rect;
            let mut parts: Vec<(&str, [f32; 4])> = [
                "conversation-header/heading",
                "conversation-header/mark-read",
                "auto-mark-read",
                "search/search-input",
                "search-clear",
            ]
            .map(|key| (key, element(&rt, key).rect))
            .to_vec();
            assert!(
                parts[0].1[2] >= 159.5,
                "{size:?} {locale}: heading {parts:?}"
            );
            parts.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
            let (left, right) = (header[0] + 20.0, header[0] + header[2] - 20.0);
            let mut edge = left;
            for (key, [x, _, w, _]) in &parts {
                assert!(
                    *x >= edge - 0.5,
                    "{size:?} {locale}: {key} overlaps: {parts:?}"
                );
                edge = x + w;
            }
            assert!(
                edge <= right + 0.5,
                "{size:?} {locale}: the header overflows: {parts:?}"
            );
        }
    }
}

fn type_text(rt: &mut Runtime<PiluzViewState>, s: &str) {
    for c in s.chars() {
        rt.key(KeyEvent::from(Key::Text(c.to_string())));
        frames(rt, 1);
    }
}

fn three_methods() -> PiluzViewState {
    let mut v = PiluzViewState::demo_login_sso();
    v.login.sso_methods = [
        ("google", "Google"),
        ("github", "GitHub"),
        ("gitlab", "GitLab"),
    ]
    .map(|(name, display_name)| SsoMethodItem {
        name: name.to_owned(),
        display_name: display_name.to_owned(),
        login_url: format!("https://chat.example.org/accounts/login/social/{name}"),
    })
    .to_vec();
    v.login.email = TextEdit::default();
    v
}

/// Whether all of `key` sits inside the scroll viewport.
fn in_view(rt: &Runtime<PiluzViewState>, key: &str) -> bool {
    let [_, top, _, height] = element(rt, "login-scroll").rect;
    let [_, y, _, h] = element(rt, key).rect;
    y >= top - 0.5 && y + h <= top + height + 0.5
}

#[test]
fn a_short_window_scrolls_the_login_card_to_the_sign_in_button() {
    let mut rt = sized(three_methods(), SHORT);
    assert!(
        !in_view(&rt, "sign-in"),
        "the card is taller than the window"
    );
    let issues = rt.a11y_audit_with(&A11yAuditOptions::all());
    assert!(issues.is_empty(), "{issues:?}");

    let Some((x, y)) = rt.find("login-scroll") else {
        panic!("no login-scroll");
    };
    rt.pointer_move(x, y);
    for _ in 0..20 {
        rt.wheel(x, y, -60.0);
        frames(&mut rt, 2);
    }
    for key in ["email", "api-key", "sign-in"] {
        assert!(in_view(&rt, key), "{key} is out of view after scrolling");
    }
    let issues = rt.a11y_audit_with(&A11yAuditOptions::all());
    assert!(issues.is_empty(), "{issues:?}");

    tap(&mut rt, "email");
    type_text(&mut rt, "owner@zune.test");
    frames(&mut rt, 1);
    assert_eq!(rt.state.login.email.text, "owner@zune.test");
    tap(&mut rt, "api-key");
    type_text(&mut rt, "abcdEFGH1234ijklMNOP5678qrstUVWX");
    frames(&mut rt, 1);
    assert_eq!(
        rt.state.login.api_key.text,
        "abcdEFGH1234ijklMNOP5678qrstUVWX"
    );
    tap(&mut rt, "sign-in");
    assert!(rt.state.pending_login.is_some(), "Sign in submits the form");
}
